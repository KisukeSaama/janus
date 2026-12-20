# Janus backend (Rust)

This is one binary, `janus`. It serves the whole of Janus: the administration API, the gateway, OAuth and MCP, and the built console from `frontend/dist`, embedded at compile time. It runs on an existing Janus database with no manual step.

It replaced a Spring Boot monolith (`io.janus.*`), and serves that service's HTTP contract unchanged: the same paths, JSON field names, status codes, problem documents, cookies and headers. The Java code was the specification while it was ported and is gone now; it is in the Git history before the commit "Remove the Java implementation". Many comments and the tables below still name the Java class a piece of behaviour came from (`ErrorCode.java`, `RemoteIpValve`, `SecurityConfig`): that is where to look in the history when a behaviour's reason is not written down here.

## Layout

```
backend/
  Cargo.toml            workspace, pinned shared versions, build profiles
  crates/
    core/      janus-core       all shared infrastructure (below)
    accounts/  janus-accounts   accounts (CRUD, transfer), settings, the agent file download
    registry/  janus-registry   applications, credentials, grants
    providers/ janus-providers  the API catalogue and destination validation
    audit/     janus-audit      audit read side (list, CSV, retention), notifications
    oauth/     janus-oauth      token exchange, account connections, enrolment, MCP (tools.json)
    gateway/   janus-gateway    the gateway, its stores and GraphQL
    server/    janus-server     bin `janus`: wires modules, jobs, embedded console
  migrations/  V1__... to V31__...: the schema, embedded by core
  scripts/     cargo.sh, test-db.sh, clean.sh
  Dockerfile   the image (build context: the repository root)
```

A module crate depends on `janus-core` and on nothing else in the workspace, so modules can be changed in parallel and none can reach into another's state. Anything two modules need lives in core. Today that covers application API-key authentication, the bearer hook, the event bus, audit writing, the OpenBao client and the agent file (`agent_file::render`, `AgentFileService`, shared by the console download and the MCP tool). The one exception is `janus-oauth`: its MCP tools call the console's own services, as Java's `McpTools` did, so it depends on `janus-registry` and `janus-providers` (`applications`, `credentials`, `grants`, `providers::service`), which never depend on it. A provider lookup that the gateway, registry and oauth crates all need belongs in core as well, as a small read-only function.

Each module exposes exactly two items:

```rust
pub fn routes() -> axum::Router<janus_core::state::AppState>;
pub fn init(ctx: &mut janus_core::module::ModuleContext) -> anyhow::Result<()>;
```

- **`routes()`** uses the Spring controllers' absolute paths, such as `/api/admin/applications/{id}`. Modules must not call `.fallback`, `.layer` for security, or `.with_state`. Chains are applied by path for everyone (see "Request pipeline").
- **`init()`** runs once after migrations and the bootstrap account, before serving. Use it to:
  - put module state in `ctx.state.extensions`
  - subscribe to `ctx.state.events`
  - register jobs on `ctx.scheduler`
  - install the MCP bearer authenticator (oauth crate only)

`janus-server` merges every router. A path declared twice panics at startup, which `crates/server/tests/console.rs` catches.

## Shared API (`janus-core`)

`use janus_core::prelude::*;` brings in the items most handlers need.

### State

```rust
pub struct AppState(Arc<Inner>);          // Clone; Deref<Target = Inner>
pub struct Inner {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub http: reqwest::Client,             // shared outbound client (rustls)
    pub audit: AuditService,
    pub openbao: OpenBaoClient,
    pub secret_deletions: Arc<SecretDeletionQueue>,
    pub sessions: SessionStore,
    pub passwords: Passwords,
    pub throttle: AuthenticationThrottle,  // console sign-in, key "admin:<ip>"
    pub client_limits: RateLimiter,        // per-address ceiling, used by the middleware
    pub api_keys: ApiKeyCache,
    pub events: EventBus,
    pub extensions: Extensions,
    pub shutdown: CancellationToken,
    /* bearer: OnceLock<Arc<dyn BearerAuthenticator>> */
}
impl AppState {
    pub fn new(config: Config, db: PgPool) -> anyhow::Result<Self>;
    pub fn with_passwords(config: Config, db: PgPool, passwords: Passwords) -> anyhow::Result<Self>;
    pub fn ext<T: Send + Sync + 'static>(&self) -> Arc<T>;            // panics if init() did not insert it
    pub fn set_bearer_authenticator(&self, a: Arc<dyn BearerAuthenticator>);
    pub fn bearer_authenticator(&self) -> Arc<dyn BearerAuthenticator>;
}
impl Extensions {
    pub fn insert<T: Send + Sync + 'static>(&self, value: T) -> Arc<T>;
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>>;
}
pub struct ModuleContext<'a> { pub state: AppState, pub scheduler: &'a mut Scheduler }
```

### Errors (`error.rs`)

`ApiError` is the problem document. Spring's fields are `type: about:blank`, `title` (the reason phrase), `status`, `detail` and `instance` (the request path, present only for errors raised by handlers). Janus adds `code`, `correlationId`, `timestamp` (in `Instant.toString` format), `errors` and any extra members. The response carries `Content-Type: application/problem+json` and `X-Janus-Error: <code>`. `ErrorCode` has all 39 codes of `ErrorCode.java`, serialised in snake_case.

```rust
pub type ApiResult<T> = Result<T, ApiError>;
ApiError::new(status, ErrorCode, detail)        // general
ApiError::bare(status, detail)                  // SessionController only: no code/correlationId/X-Janus-Error
ApiError::bad_request(detail)                   // IllegalArgumentException
ApiError::not_found(detail)                     // NotFoundException
ApiError::conflict()                            // DataIntegrityViolationException
ApiError::forbidden()                           // 403 "These credentials are not permitted to make this request"
ApiError::validation(BTreeMap<field, message>)  // 400 validation_failed + errors
ApiError::parameter(detail)                     // 400 validation_failed, one parameter
ApiError::payload_too_large()
ApiError::secret_store_unavailable(cause)       // 503, cause logged
ApiError::internal(cause)                       // 500 "The request could not be completed", cause logged with correlation id
    .with_header(name, value) .retry_after(secs) .with_member(name, value)
    .with_errors(map) .without_instance() .with_cause(err)
```

- **`From<sqlx::Error>`:** an SQLSTATE in class 23 (integrity) becomes `conflict`; anything else becomes `internal`. Helpers: `is_integrity_violation(&err)` and `constraint_violation(&err) -> Option<&str>`. Use these to map a specific constraint to a specific message, as the Java services did.
- **`From<anyhow::Error>`:** an `OpenBaoError` becomes 503 `secret_store_unavailable`; anything else becomes `internal`. A handler can therefore use `?` on most things.

### Extractors (`extract.rs`)

These follow Jackson's and Spring's rules:

- **`ApiJson<T>`**: request and response body.
  - A content type other than JSON gives 415 `unsupported_media_type`.
  - Bad syntax gives 400 `malformed_body`.
  - A missing or null required field gives 400 `validation_failed` with `errors.<field> = "is required"`.
  - A wrong type gives `"has an unusable value"` (dotted path).
  - Unknown fields are ignored.
  - Above `JANUS_MAX_JSON_BYTES` gives 413.
- **`ApiQuery<T>`**, **`ApiForm<T>`**, **`ApiPath<T>`**: a failure gives 400 `validation_failed` "Parameter 'x' is required / has an unusable value".
- **`parse_json`** and **`parse_params`**: for bodies read by hand.

DTO conventions: `#[serde(rename_all = "camelCase")]`, `#[serde(skip_serializing_if = "Option::is_none")]` (Jackson `NON_NULL`), and enums as `SCREAMING_SNAKE_CASE`. For instants, use `janus_core::json::instant` / `instant_opt` (`with = ...`) so they print like `Instant.toString`. Key order is kept (`serde_json/preserve_order`).

`Validator` covers Bean Validation:

- `not_blank`, `not_null`, `size` (counted in UTF-16 units like Java), `count`, `min`, `max`, `positive`, `positive_or_zero`, `pattern`, `email`, `check`, `add`
- `finish()?` returns 400 `validation_failed` with Hibernate's messages. The first message recorded for a field wins.

### Console identity (`auth`)

```rust
pub struct ConsoleUser { pub id: Uuid, pub username: String, pub display_name: String,
                         pub role: AccountRole, pub assistant: Option<ActingAssistant>, pub session_id: Option<String> }
// Extractor: `user: ConsoleUser` -> 401 not_signed_in when absent; `Option<ConsoleUser>` never fails.
user.require_role(&[AccountRole::SuperAdmin])?;  user.require_administrator()?;  user.require_super_admin()?;
user.owner_filter() -> Uuid            // whose records: the caller's own id, or the owner they act for
user.effective_role()                  // User while acting for somebody; administers()/require_role use it
user.require_level(DelegationLevel::Editor)?   // for code the delegated route table does not cover (MCP tools)
user.administers() -> bool
user.audit_detail(stated) -> Option<String>   // appends "(via MCP: <client>)" when an assistant acts
pub enum AccountRole { SuperAdmin, Admin, User }   // "SUPER_ADMIN" ... in JSON and in the DB
```

The route authorization table in `http/admin.rs` already enforces what `SecurityConfig` enforced. Inside a handler, check only what the table cannot express, such as ownership through `owner_filter()`.

Hooks that other modules need:

- **`state.sessions.end_others(account_id, keep_session_id)`** and **`state.sessions.end_all(account_id)`**: call these on a password change, disable, delete or role change (`ConsoleSessionRegistry`).
- **`state.passwords.clear_console_cache()`**: call this after any password change. This is the verified-password cache in `AdminPasswordEncoder`.
- **`state.passwords.hash(raw).await`** and **`verify(raw, hash).await`**: BCrypt cost 12, written as `$2a$`. A `{bcrypt}` prefix is tolerated on read.
- **`janus_core::auth::policy::require_acceptable(username, password)?`**: the `PasswordPolicy` check.
- **`state.api_keys.invalidate(application_id)`** and **`clear()`**: these are also reached through `RegistryEvent`.
- **`janus_core::auth::applications::authenticate_application(db, passwords, cache, application_id, presented_key) -> Result<Option<GatewayPrincipal>, sqlx::Error>`**: the gateway's API-key check, with a decoy hash for unknown or disabled applications. A key verified in the last five minutes is answered from `ApiKeyCache` without reading the application row, so any change to an application's name, enabled flag, key, owner or origins must call `state.api_keys.invalidate(id)` and publish `ApplicationChanged` (account and transfer events clear the cache).
- **`issue_api_key(&passwords) -> IssuedKey { value, hash }`**: issues a new key.
- **MCP bearer**: the oauth crate implements this trait and installs it in `init` with `state.set_bearer_authenticator(Arc::new(...))`. The `/mcp` chain then calls it; a `ConsoleUser` with `assistant` set becomes the request principal.

  ```rust
  pub trait BearerAuthenticator: Send + Sync + 'static {
      fn authenticate<'a>(&'a self, state: &'a AppState, token: &'a str) -> BearerFuture<'a>; // Result<Option<ConsoleUser>>
  }
  ```

  Until it is installed, `NoBearer` refuses every token.

### Events (`events.rs`)

These replace the Spring cache-invalidation calls between packages.

```rust
state.events.publish(RegistryEvent::ProviderChanged { provider_id });
state.events.subscribe("gateway-routes", move |event| { ... });   // synchronous, panics caught
```

The variants are:

- `ApplicationChanged`
- `ProviderChanged`, `ProviderCachePurged`
- `GatewayCachePurged`
- `CredentialChanged`
- `GrantChanged`
- `AccountChanged`
- `RecordsTransferred`
- `SettingsChanged`

The enum is `non_exhaustive`, so add a variant when you need one. Core subscribes to the application, account and transfer events to drop API-key cache entries.

### Audit (`audit.rs`)

```rust
state.audit.record_admin(Some(&user), AuditAction::ProviderCreated, Some(provider_id), Some(&stated)).await?;
state.audit.record_system(AuditAction::CredentialExpired, provider_id, Some(detail)).await?;
state.audit.record_authentication_denied(actor, action, method, path, status, detail).await?;
state.audit.record_gateway(GatewayEvent { .. }).await;   // bounded queue (2048), batched writer; waits for room when full
state.audit.write(&AuditRecord::new(..)).await?;         // anything else
```

Admin, system and sign-in records are written synchronously, as the Java code did. Gateway records go through a bounded queue (2048). One writer takes up to 256 records, or what arrived within 20 ms of the first, and writes them with one `INSERT ... SELECT * FROM UNNEST(...)`; a failed batch is written again row by row, and a row that still fails is logged. A full queue makes the request wait for room, so no record is dropped. Once the shutdown token is cancelled the writer stops waiting for batches to fill, and the queue is drained on shutdown. Text columns are truncated to the Java limits, counted in UTF-16 units. The correlation id comes from the request context.

A proxied call carries its duration (`GatewayEvent::duration`, stored as `audit_events.duration_ms`): the gateway reads the clock when the request arrives and again when it journals the outcome, on the request task, and the value rides in the record through the queue. Nothing else is journalled with a duration.

### OpenBao (`openbao.rs`)

- **KV v2 calls:** `state.openbao.write(path, value)`, `read(path) -> String`, `delete(path)`. A failure is `OpenBaoError::Unavailable`, which answers 503 `secret_store_unavailable`.
- **Secret cache:** `read_cached(path)` is the gateway's read. It keeps a successful read for `JANUS_SECRET_CACHE_TTL_SECONDS` (60, `0` off), at most 4096 paths, in a zeroize-on-drop buffer. `write` and `delete` forget the path, `destroy_after_commit` forgets the queued paths before reaching the vault, and core forgets everything on `CredentialChanged` and `ProviderChanged`. A new path that stores a secret must go through `write`, never around the client.
- **Deleting secrets with a DB change**, as `PendingSecretDeletions` did:
  1. Inside the transaction: `let pending = state.secret_deletions.enqueue(&mut tx, &paths).await?;`
  2. Commit.
  3. Call `state.secret_deletions.destroy_after_commit(pending)`.

  The retry job removes whatever fails.

### Other core pieces

- **`config.rs`:** every `janus.*`, `spring.*` and `server.*` property read from the same environment variables as `application*.yml`, with the same defaults. `prod` reads secrets from `/run/secrets`, and `lab` applies its overrides. Profiles come from `JANUS_PROFILES`, falling back to `SPRING_PROFILES_ACTIVE`. Durations accept Spring's forms (`30s`, `PT30S`, a bare number in the property's unit).
- **`scheduler.rs`:** `fixed_delay(name, initial, delay, f)` and `cron(name, CronSchedule, f)`. These are Spring's six-field cron expressions in the configured zone. A failing run is logged and the next one still runs.
- **`context.rs`:** the task-local request context. `context::correlation_id()` returns the request's id, or a fresh one outside a request. Use `context::spawn(fut)` to keep the id in a spawned task.
- **`db`:**
  - `connect`; the session time zone is UTC.
  - `migrate::run`: the Flyway-compatible runner, described below.
  - `pg_text_enum!(Type)`: stores an enum as its text through `as_str()`/`FromStr`.
  - Queries are runtime `sqlx::query*` / `query_as` with `#[derive(FromRow)]`. Never use `query!`, so no database is needed to build.
- **`http::rate_limit::RateLimiter`:** the `RateLimiter.java` token bucket, reusable by the gateway for grant and provider policies. Use your own instance there.
- **`testing`:**
  - `TestDb::create().await` returns `Option`: a migrated database of the test's own, or `None` (skip) without `JANUS_TEST_DATABASE_URL`.
  - `testing::state(pool)` uses cost-4 BCrypt.
  - `testing::config(&[(k, v)])`.
  - `lazy_pool()` is for tests that never query.

## Request pipeline

Outermost first (`http::app`):

1. **Correlation**: takes `X-Correlation-Id` when it is safe (`[A-Za-z0-9._-]{1,80}`), otherwise generates a UUID. It sets the task-local context and the tracing span `request{correlationId}`, and writes `X-Janus-Correlation-Id`.
2. **Client address**:
   - Tomcat `RemoteIpValve` over `JANUS_TRUSTED_PROXIES` (default: loopback and private ranges).
   - `X-Forwarded-For` is read right to left. `X-Forwarded-Proto` sets `RequestSecure`, which decides whether cookies are `Secure`.
   - Extractors: `ClientIp(String)` and `RequestSecure(bool)`.
3. **Security headers**:
   - On every response, the headers the Java deployment's nginx added (`security-headers.conf`) are added when absent, including the console CSP.
   - Backend paths also get Spring's no-cache headers and `X-XSS-Protection: 0`.
   - The admin chain sets `default-src 'none'; frame-ancestors 'none'`.
4. **Header size**: above 16 KB, 400 `bad_request`.
5. **URI guard**: `//`, `.`/`..` segments, encoded separators and the like are refused with 400 `path_ambiguous` (StrictHttpFirewall).
6. **Per-address ceiling** (`ClientRateLimitFilter`):
   - Surfaces are gateway, oauth, mcp and admin. Health and the console are not counted.
   - A refusal is 429 `rate_limit_client` with `Retry-After`.
7. **Chain by path** (`http::chains`):
   - **`/gateway/**`**: stateless, with gateway CORS (any origin echoed, no credentials).
     - A bare `OPTIONS` gets 401 `authentication_required`.
     - A `Content-Length` above `JANUS_MAX_REQUEST_BYTES` gets 413, and the body is wrapped in a `Limited`. The gateway crate turns a `LengthLimitError` into 413 with `chains::is_body_too_large`.
     - Application authentication (`X-Janus-Application-Id` + key) belongs to the gateway crate, through `authenticate_application`. Its entry point is `chains::gateway_challenge()`.
   - **`/oauth/**` and `/.well-known/**`**: open to anyone, gateway CORS, no session.
   - **`/mcp`** (exact path):
     - Origin must be in `JANUS_CORS_ORIGINS` or be the issuer origin, otherwise 403.
     - The bearer token goes through the authenticator.
     - Otherwise 401 with `WWW-Authenticate: Bearer resource_metadata=".../.well-known/oauth-protected-resource/mcp", scope="janus"[, error="invalid_token"]`.
   - **`/api/**` and `/actuator/**`** (admin chain, `http::admin`), in this order:
     1. Session cookie `JANUS_SESSION`.
     2. Console CORS on `/api/admin/**`.
     3. CSRF (`XSRF-TOKEN` cookie, readable by scripts, checked against the `X-XSRF-TOKEN` header). Requests with `Authorization` are exempt. A failure is 403 when signed in, 401 otherwise.
     4. Sign-in throttle: 429 `authentication_throttled`.
     5. HTTP Basic, using the verified-password cache.
     6. Delegation: the workspace the session chose (`PUT /api/admin/session/acting-as`) or the
        `X-Janus-Act-As` header of a Basic request, resolved against `delegations` and held to
        `delegation::permits` (403 `delegation_ended` / `delegation_insufficient`).
     7. Route table, on the effective role.
     8. Handler.
     9. When an `Authorization` header was present, the throttle and audit are updated after the handler.

     A refusal is 401 `not_signed_in`, with `WWW-Authenticate: Basic` only when there is no `Sec-Fetch-Mode` header, or 403 `forbidden`. The route table is `SecurityConfig`'s, first match wins, and denies by default:

     | Rule | Access |
     |---|---|
     | `/actuator/health/**` | open |
     | `GET` or `POST /api/admin/session` | open |
     | `/actuator/metrics/**` | SUPER_ADMIN |
     | `DELETE /api/admin/gateway/cache` | SUPER_ADMIN |
     | `/api/admin/accounts/**` | administrators |
     | `POST`, `PUT` or `DELETE /api/admin/providers/**` | administrators |
     | `PUT /api/admin/settings` | administrators |
     | `/api/admin/**` | signed in |
     | anything else | denied |
   - **Everything else**: the console.
8. **Router**: the modules' routes plus core's.
   - Core's routes are `/actuator/health{,/liveness,/readiness}`, `/actuator/metrics` (a stub) and `/api/admin/session`.
   - An unknown backend path gets 404 `not_found` "The requested resource does not exist". A wrong method gets 405 `method_not_supported` "This endpoint does not support PUT".
   - Any other path goes to the console:
     - `/assets/*` is immutable for a year, and a missing asset is 404.
     - Other paths get the file, or `index.html` as the SPA fallback, with `no-store`.
     - `/robots.txt` disallows everything.
   - A backend path never falls back to `index.html`.

## Database and migrations

`crates/core` embeds `backend/migrations` (`V1__...` to `V31__...`) at compile time. The files were moved there from the Java tree byte for byte: deployed databases recorded Flyway's checksum of each one, and `applied_migrations_keep_their_checksums` (in `db/migrate.rs`) pins those values, so an accidental edit or a change of line endings fails a unit test instead of logging a mismatch on every start.

`db::migrate::run` behaves as Flyway did:

- **Locking:** a PostgreSQL advisory lock serialises concurrent starts.
- **History table:** `flyway_schema_history` is used as Flyway created it. On a fresh database it is created with Flyway's own DDL.
- **Which versions run:** versions above the highest recorded one, each in its own transaction, as Flyway does for PostgreSQL. Each successful version is recorded with Flyway's CRC32 checksum, so a later Flyway would validate.
- **Checksum mismatch:** logged as a warning, never fatal. This lets a migration be reformatted without blocking startup.
- **What stops startup:**
  - a failed history row (`success = false`)
  - a non-empty schema with no history table (Flyway's `baselineOnMigrate=false` behaviour)
- Covered by `crates/core/tests/migrations.rs`: fresh database, a history from real Flyway, a partly migrated database, a failed row and a schema without history.

A new migration means adding `V32__....sql` next to the others, and its checksum to `applied_migrations_keep_their_checksums`. Never edit an applied one.

## Startup and shutdown

`janus_server::run` follows these steps:

1. Read the config.
2. Start logging: plain text, or JSON with `JANUS_LOG_FORMAT=json`. The filter comes from `RUST_LOG`, falling back to `JANUS_LOG_LEVEL`. Each request's lines carry `correlationId`.
3. Connect the pool.
4. Migrate.
5. Run the bootstrap account initializer (`BootstrapAccountInitializer`):
   - sets the password from `JANUS_ADMIN_PASSWORD` once
   - adopts `JANUS_ADMIN_EMAIL`
   - renames the account to `kisuke`
6. Build `AppState`.
7. Register core jobs: session sweep (1 min), OpenBao token renewal, retry of pending secret deletions.
8. Run each module's `init`.
9. Start the scheduler.
10. Serve with `ConnectInfo`.

On SIGTERM or Ctrl-C:

1. The shutdown token is cancelled, so readiness reports `DOWN`.
2. In `prod` and `lab`, in-flight requests get up to `SPRING_LIFECYCLE_TIMEOUT_PER_SHUTDOWN_PHASE` (30 s).
3. Jobs stop.
4. The audit queue is drained.
5. The pool closes.

## Decisions

Made during the port, where the Java service's behaviour was accidental or could not be carried over. Each is the option closest to what it did.

1. **Chains by path in one middleware.** This mirrors Spring's `securityMatcher`. Module routers carry no security, so a module cannot forget it.
2. **`/api/**` and `/actuator/**` are the admin chain; every other unmatched path is the console.** In Java the admin chain caught `/**`, and nginx kept non-API paths away from it.
3. **Unknown backend paths answer 404 `not_found`.** Java answered 500 `internal_error`, because `NoResourceFoundException` fell into the generic handler.
4. **Security headers are added to every response, including refusals made before the chain** (rate limit, URI guard). Behind nginx every response already had them.
5. **An oversized request head gets a problem document (400 `bad_request`)** instead of Tomcat's bare 400.
6. **Admin JSON bodies are limited to `JANUS_MAX_JSON_BYTES` (10 MiB, 413).** Tomcat applied no limit there.
7. **The gateway's 413 on `Content-Length` is checked before application authentication.** Java checked it after. The refusal is the same; only the order changed.
8. **An MCP request from a foreign Origin gets a 403 problem document**, not Spring Boot's error JSON.
9. **A database failure during HTTP Basic answers 401 and logs an error**, which is closest to Spring's `AuthenticationServiceException` going to the entry point.
10. **A Flyway checksum mismatch is a warning; a failed row or a schema without history stops startup.**
11. **Sessions are in-memory snapshots, as in Java** (no Spring Session store). A role change applies at the next sign-in, unless the module ends the sessions, as `AccountService` does.
12. **`JANUS_TRUSTED_PROXIES` accepts a CIDR list.** It accepts a regular expression (Tomcat's `internalProxies` form) as a fallback, so old values keep working.
13. **Spring cron weekdays (`0`/`7` = Sunday, `1` = Monday) are translated to names**, because the `cron` crate counts them differently.
14. **Audit truncation counts UTF-16 units**, so column limits behave like `String.length()`.
15. **Module state lives in `Extensions`, and cross-module invalidation goes through `EventBus`.** This replaces Spring beans calling each other and keeps module crates independent.
16. **`init(ctx)` replaces a separate `jobs()` function**, because a module often needs state, subscriptions and jobs together.
17. **`/actuator/metrics` lists no names (`{"names": []}`); `janus.gateway.requests` is served at its own path by the gateway crate.** `/actuator/prometheus` is not served.
18. **When `frontend/dist` is missing at build time, the console is a placeholder page**, so `cargo check` and CI never depend on the frontend build.

### Secret-less onboarding (V29)

These have no Java counterpart; they let an assistant onboard a service over MCP without a secret reaching it.

19. **A credential can exist before its value** (`credentials.awaiting_provision`). Requested over MCP, typed by its owner at `POST /api/admin/credentials/{id}/secret`, or answered by the account-connection callback. The gateway reads the flag with the grant and refuses `credential_not_provided` before OpenBao, so a request costs no vault round trip. A lapsed request is deleted with its grants by a job (`credential-request-sweep`), not left as a record that looks usable.
20. **An application's key reaches its service by device authorization (RFC 8628)**, in `oauth::enrollment`, rather than OpenBao response wrapping. Delivery reuses `registry::applications::reissue_key`, the same code as a rotation, so a delivered key retires the old one and its refresh tokens in the same transaction. The enrolment row is locked for each poll, which is what makes "delivered once" hold with several pollers.
21. **Alerts share the expiry notifications table** (`notifications.kind`), through `core::alerts`. The feed, the unread count and mark-as-read needed nothing new; the expiry sweep only touches `CREDENTIAL_EXPIRY` rows.
22. **What an MCP client declares at `initialize` is stored on its connection** (`mcp_connections.url_elicitation`). The server keeps no session, and the next request may reach another instance; the bearer names the connection, so the connection carries it.
23. **Guardrails live in `oauth::tools::onboarding`, not in the registry.** The console's services stay what a person may do; MCP adds only what an assistant may not do alone. Each refusal is `ToolFailure::Refused { code, message, console_url }`, answered as a tool error, and a link to open is `ToolFailure::Elicit`, answered as JSON-RPC `-32042`. The daily grant ceiling is counted in `mcp_actions` under a lock on the connection row, so it holds across instances; the per-connection rate limits are an in-memory `RateLimiter` of the module's own.
24. **A guardrail that depends on what is stored is decided under the lock the change itself takes.** The console's services offer a checked variant for that (`providers::service::update_checked` / `delete_checked`, which show the caller the API as stored and as it would be stored and whether it holds credentials; `grants::update_scope`, which refuses a different binding), so a check made before the transaction cannot be overtaken by a write in between. Enrolments lock the enrolment and then its application, in that order everywhere, which is what makes "one key per decision" hold with several pollers and approvers.

### What the console reads from the journal (V30)

25. **`audit_events` has two full indexes for the console and no more, because every proxied call pays for each.** `(owner_id, actor_id, provider_id, occurred_at)` answers a service's events, a service's events on one API, and the latest call of a grant with one probe. `(owner_id, provider_id, occurred_at)` answers an API's events. The latest call of a service (`lastCallAt` on `GET /api/admin/applications`) has no index of its own: `registry::applications::LAST_CALLS` steps through the first index one API at a time. Its `ORDER BY` names the API before the time on purpose; ordered by time alone, PostgreSQL may walk the whole journal backwards looking for a service that never called.
26. **Two partial indexes hold the small halves of the journal** (what is not a proxied call; the calls that failed), so `kind=admin` never reads through the traffic and `GET /api/admin/audit-events/summary` counts from indexes only: the calls of a span are everything in it minus what is not a call.
27. **The journal's filters are written into the statement only when named, and those statements are not kept prepared** (`journal::from_where`), so each is planned for the service or API actually named. `q` is a substring match over the owner's span and is not indexed: its cost grows with the span, which is why it is bounded to 100 characters and why the console should send it with `from`.
28. **`lastCallAt` is added by the console's list routes, not by `applications::list` / `grants::list`**, which the MCP tools answer from: what an assistant reads did not change.
29. **`GET /api/admin/enrollments` lists what waits without anything that could approve it**: no code, no hash, not even the enrolment's identifier. The person still types the code their service printed.

### Delegated access (V31)

30. **A delegate acts in the owner's workspace by changing whose id `owner_filter()` returns**, not by a new scope threaded through every query. Every module already scoped by it, so the one change makes reads and writes land in the owner's records, and a record created there is the owner's (`Credential::new(user.owner_filter(), …)`; the few writes that used `user.id` as an owner now say `owner_filter()`). `user.id` stays the actor: audit records name the delegate in the owner's journal, an MCP connection and an OAuth consent stay the person's own.
31. **What a level allows is one deny-by-default table by method and path** (`core::auth::delegation::permits`), applied by the admin chain before the route table. Workspace records (applications, credentials, grants, enrolments, notifications): `GET` for a viewer, `POST`/`PUT` for an editor, `DELETE` for a manager; a few reads (catalogue, journal, settings, agent file) for anyone; nothing else, so a route added later is unreachable while acting until it is named there. MCP tools take their level from their catalogue flags (`readOnly` → viewer, `destructive` → manager, otherwise editor; `"delegated": "always"` for `whoami`, `list_delegations`, `act_as`).
32. **Only the choice of workspace is remembered** (in the session, or `mcp_connections.acting_for`); the level is read on every request. A delegation that no longer stands comes back as `Acting { level: None }` rather than nothing, so a request can never fall back to the delegate's own workspace by accident: the console session is reset and the request refused, an assistant's tools refuse until it switches.

## Fast iteration (read this before building)

Several checkouts may build this workspace at the same time on a machine that also runs GitLab. RAM and disk are scarce.

- **Always go through `scripts/cargo.sh`**, never a host cargo. It runs `rust:1.99-bookworm` with `--rm`, as your user. It mounts the repository at `/work` and keeps `target/` in `backend/target`.
  - Builds use at most `CARGO_BUILD_JOBS=4`.
  - **Build slots:** host-wide `flock` slots in `/tmp/claude-1000/janus-build-slot-{1,2,3}.lock`. A fourth concurrent build prints `all 3 build slots are busy, waiting...` and waits. Do not kill it.
  - **Caching:** one named volume, `janus-cargo-registry`, holds the crates registry, `sccache` (official static musl build, 6 GB cap, shared by every worktree) and the clippy/rustfmt components for the toolchain.
  - **Turning sccache off:** `JANUS_SCCACHE=0`. It is skipped automatically when it cannot be fetched.
- **Inner loop:** `scripts/cargo.sh check -p janus-<your crate>`. Use `--tests` once your tests compile.
- **Before you finish:**
  - `scripts/cargo.sh clippy -p janus-<crate> --all-targets -- -D warnings`
  - `scripts/test-db.sh start && scripts/cargo.sh test -p janus-<crate>` (tests without the DB just skip)
  - `scripts/test-db.sh stop`
- **Never:** `cargo clean`, `--release`, `cargo update`, or a second target dir.
  - These throw away or duplicate gigabytes and invalidate everyone's cache.
  - `Cargo.lock` is shared. Adding a dependency is the only change it should see.
- **Add dependencies only to your own crate's `Cargo.toml`.** When a crate is already in `[workspace.dependencies]`, use `name.workspace = true`.
  - Versions shared by every crate are pinned there: axum, tokio, sqlx, serde, serde_json, reqwest, tracing, uuid, chrono, thiserror. Do not override them.
  - Prefer what is already in the lockfile.
- **Change `janus-core` deliberately.** Its API is shared by every module, so an addition there is a change to all of them.
- **Linking:** the default linker for x86_64 Linux is `rust-lld` (the binary's `.comment` shows `Linker: LLD 23.1.1`), so no linker is configured.
- **Profiles:**
  - `dev` uses `debug = "line-tables-only"`, no debug info for dependencies, incremental, `opt-level = 0`. `bcrypt`/`blowfish` are built at `opt-level = 3`, so password tests stay fast.
  - `release` uses thin LTO and is built only by the image build.
- **Formatting:** `scripts/cargo.sh fmt --all` (settings in `rustfmt.toml`); CI runs `fmt --all -- --check`.
- **Measured** (this host, 4 jobs):

  | Build | Time |
  |---|---|
  | cold `check -p janus-core` (empty target), without sccache | ~52 s |
  | cold `check -p janus-core`, sccache warm | ~45 s |
  | warm `check -p janus-gateway` after an edit | ~1.8 s wall (0.8 s cargo) |

  sccache helps less for `check` than for full builds, because proc-macro and build-script crates are not cached.
- **Running the binary:**

  ```
  scripts/test-db.sh start
  docker exec janus-test-db psql -U janus -c "CREATE DATABASE janus_run"
  JANUS_CARGO_DOCKER_ARGS="--name janus-run -p 127.0.0.1:18080:8080 \
    -e JANUS_DATABASE_URL=jdbc:postgresql://janus-test-db:5432/janus_run \
    -e JANUS_ADMIN_PASSWORD=Sturdy-Passw0rd" scripts/cargo.sh run
  # ... curl 127.0.0.1:18080 ...; docker stop janus-run; scripts/test-db.sh stop
  ```

- **After building the console** (`frontend/dist`), touch `crates/server/src/console.rs` so the embed is rebuilt.

### Scripts

| Script | What it does |
|---|---|
| `scripts/cargo.sh <args>` | cargo in the container (above). Extra docker arguments go in `JANUS_CARGO_DOCKER_ARGS`. `JANUS_TEST_DATABASE_URL` is set automatically when the test DB runs. |
| `scripts/test-db.sh start` | `postgres:17-alpine` named `janus-test-db` on network `janus-test-net`, data in tmpfs. Each test creates and drops its own database in it. |
| `scripts/test-db.sh stop` | removes the container and the network |
| `scripts/clean.sh` | stops the test DB and deletes `backend/target`. Only when all work is finished: it costs everyone a full rebuild. |
| `scripts/clean.sh --all` | also removes the `janus-cargo-registry` volume (registry, sccache, clippy). Nothing Janus-related is left on the host. |
