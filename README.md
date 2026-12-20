# Janus

Janus is a self-hosted credential boundary and controlled API proxy. Client applications authenticate to Janus, but only Janus can retrieve the external credential from OpenBao and inject it into an authorized upstream request.

```text
Application ──API key──> Janus gateway ──────grant──────> OpenBao
                               │                                  │
                               └──── fixed registered provider <──┘
```

The project is one Rust binary, `janus` (axum on tokio, sqlx for PostgreSQL), with a React administration console that is built into the binary and served by it. It is a modular monolith: each module is a crate under `backend/crates/` that depends only on the shared core, and inside one the HTTP handler decides nothing, the service owns the transaction and the audit record, and the records enforce their own invariants. PostgreSQL contains identity, provider, grant, and audit metadata. It never contains plaintext external secrets.

Requests are tasks on an asynchronous runtime. A proxied call spends nearly all of its life waiting on someone else's API, and that wait costs a few kilobytes of task state rather than a thread, so concurrency is bounded by the database pool and the deployment's own ceilings rather than by a worker pool. `backend/ARCHITECTURE.md` describes the crates, the request pipeline and how to build them.

Janus was first written in Java with Spring Boot. The Rust service replaced it with the same HTTP contract — paths, JSON, status codes, problem documents, cookies and headers — on the same database, so a deployment moves from one to the other without a manual step; the Java code is in the Git history before the commit that removed it. Why it was replaced is in [Footprint](#footprint).

## Security boundaries

- `/api/admin/**` authenticates a console account, by session cookie for a browser or HTTP Basic for a script, and is independent from gateway authentication. Everything not explicitly permitted is denied. CSRF protection is on, and skipped only for requests carrying an `Authorization` header — a browser never attaches one on its own, so there is nothing there to forge.
- `/gateway/{providerSlug}/**` requires `X-Janus-Application-Id` and `X-Janus-Api-Key`, or a bearer token obtained from the exchange below.
- `/oauth/token` exchanges an application's own identifier and key for a short-lived opaque bearer token, and `/oauth/revoke` drops one. Tokens are held per instance and keyed by digest, so revocation — disabling a service, rotating its key, handing it to another account — takes effect at once rather than when a signed token would have expired. Refresh tokens rotate, and a value presented twice revokes its whole family. The surface is unauthenticated by construction (no token exists yet when it is called), so it authenticates the client itself, throttles failures, and is capped on volume like the console.
- Application keys are generated with 256 bits of randomness, displayed once, and persisted only as BCrypt hashes. Verified keys are cached in memory for five minutes so a proxied request does not pay a BCrypt verification each time; administrative changes and key rotation invalidate that cache immediately.
- An unknown application identifier still costs a hash comparison, so response timing does not disclose which identifiers exist.
- The administrator password is cached the same way and for the same reason. HTTP Basic is stateless, so every console request would otherwise repeat a comparison the hash was tuned to make expensive — roughly a tenth of a second each, several per screen, and a multiplier on anything sent in bulk. Only verified passwords are remembered, keyed on a digest of the value together with the hash it was checked against — which is what makes a changed password invalidate its own entries, since accounts live in the database and the new hash simply does not match a key built from the old one. Changing your own password requires the current one, and ends every other console session that account holds: a session left open must not be enough to replace the password that opened it, and somebody changing theirs because they believe it was learned is asking for exactly that. An administrator resetting somebody else's cannot supply the old one and is not asked to, and none of the target's sessions are spared.
- Repeated authentication failures from one client are throttled on both surfaces, and every rejection is audited.
- Every client is also capped on volume, whatever the outcome: 1200 console requests a minute per address, 6000 gateway requests, and the token exchange on the console's tighter allowance, refused with 429 and a `Retry-After` before authentication is attempted. Both ceilings sit far above what legitimate use costs, because an address is shared — an office behind one NAT, a cluster behind one egress — and a false 429 is felt by everybody there at once; they exist to stop a runaway loop or a scripted flood, not to shape traffic, which is what the per-grant policy is for. In the self-hosted Compose file nginx enforces a rate and a connection ceiling in front of that, and the two are deliberately redundant — any route that reaches the backend without passing the reverse proxy still meets a limit. Behind Traefik, the pipeline's deployment, the backend's own ceilings are the only ones. Refusals here are never audited and never logged per request (a `janus.ratelimit.rejected` trace line at most): a row per rejected call would turn a flood into a second flood against the database.
- Who a client *is*, for all of the above, is decided the way Tomcat's `RemoteIpValve` decided it for the Java service: only when the connecting peer is a hop listed in `JANUS_TRUSTED_PROXIES`, `X-Forwarded-For` is walked from the near end and the first address that is not such a hop is kept. A caller cannot pick its own throttling identity by sending the header itself, which would otherwise buy it unlimited password and API-key guesses. Two things follow. **A reverse proxy on a public address must be named in `JANUS_TRUSTED_PROXIES`** — the default lists loopback and the private ranges, where a containerised nginx or Traefik lives. And **the backend's own port must not be reachable except through that proxy**, because a caller connecting from a trusted range is believed when it names its predecessor. Neither deployment publishes the port. `compose.prod.yml` keeps Janus on an `internal` network that only nginx shares; the pipeline's `deploy/compose.yml` cannot, because Traefik reaches it over the shared `traefik` network, so every other container on that network sits in a trusted range too — narrow `JANUS_TRUSTED_PROXIES` to Traefik's address where that matters (the file says how). The development file deliberately publishes it, alongside its exposed database and OpenBao.
- **Delegated access** lets one account act in another's workspace, the way a streamer lets an editor into their dashboard. The owner names a person and a level under **Settings → Delegated access**: `VIEWER` reads, `EDITOR` also creates and changes services, credentials (their values included, which nobody reads back) and grants and approves enrolments, `MANAGER` also deletes. The delegate switches to that workspace from the menu at the top of the sidebar; from then on every record they read or write is the owner's, and the owner's activity names them for each change. Nothing is copied and ownership never moves. While acting, the delegate's own role does not travel — an administrator acting for a colleague manages no accounts and no catalogue from there — and accounts, delegations, settings and assistants' connections are out of reach whatever the level. What a level allows is one table in `janus_core::auth::delegation`, by method and path, applied before any handler and denying any route it does not name. The level is read on every request, so revoking or leaving takes effect at once: the next request in that workspace is refused with `delegation_ended`, never carried out in the delegate's own instead. A script signed in with HTTP Basic names the workspace on each request with `X-Janus-Act-As: <login or id>`.
- Credential values are accepted only on credential create/update and written to a server-derived OpenBao KV v2 path. API responses expose only an `openbao://` reference.
- A client id is not a secret, and an API that wants one on the request itself says so on the destination rather than on every caller. Twitch refuses a Helix call without `Client-Id` whatever token it carries, so the catalogue entry names that header and Janus fills it with the left half of the stored `client_id:client_secret`, read from OpenBao at call time. A calling service that had to send it would be holding a piece of the authentication contract, and rotating the OAuth client would mean chasing every service that hard-coded half of it. Free-form constant headers were considered and left out: the first thing one would carry is an API key, in plaintext, in Postgres.
- One deployment holds one environment. Janus runs as a separate instance per environment, each with its own database and OpenBao, so no record carries an environment discriminator and no request can be pointed at the wrong side by getting a field wrong.
- Upstream URLs come only from enabled Providers. URLs with user info, queries, fragments, non-HTTPS schemes, or private/local DNS results are rejected. The address a request is actually about to connect to is checked again at connection time, which closes the DNS rebinding window that a registration-time check leaves open. Upstream redirects are never followed.
- A destination on the local network is the one exception to that, and reaching it takes two separate decisions: the deployment must offer the setting at all with `JANUS_PRIVATE_DESTINATIONS_ENABLED`, and the destination itself must be registered as being on one. It is a property of a single catalogue entry, so admitting a media server leaves every other provider refusing exactly what it refused before, and the console hides the setting entirely where the deployment does not offer it. Loopback, link-local, and the unspecified address stay refused whatever a row says — from inside a container the first is Janus and the OpenBao it reads credentials from, and the second is where a cloud host answers with instance credentials. Such a destination may be plain HTTP, because no certificate authority issues for an address only one network resolves. This is not `JANUS_ALLOW_PRIVATE_DESTINATIONS`, which lifts the whole check for the whole deployment and is meant for development.
- A grant admits one application to one provider, and by default to the whole of it: every path and method under that slug is forwarded. What the API itself permits for the credential Janus presents is the limit, and an allowlist here would only be a second, staler copy of that answer. A grant may still name a path prefix and a set of methods, for the keys that answer cannot be had from: a media server's token is its administrator, a home automation hub issues one key for the whole house, and there no upstream can say "this service may only read". Empty on both counts is the default and means everything, the ceiling is applied before OpenBao is read, and a call outside it is refused with `path_not_granted` or `method_not_granted` rather than reaching the API. A grant also decides whether this application may speak for a connected account at all: admitted by default, since that is what every grant has always meant, and refused with `identity_not_granted` where an operator has said the service reaches the API's own data and not a person's. Authorization is decided before OpenBao is read, and the request is forwarded with its original encoding. Encoded path separators are rejected, and any request URI containing an empty or dot segment is refused before routing, so no two layers can disagree about which path was requested.
- Client authorization, cookies, hop-by-hop headers, inbound-hop headers, and Janus authentication headers are not forwarded. Authentication response headers and cookies are not returned. Textual responses — JSON, XML, form-encoded, plain text — are scrubbed if they echo the credential.
- Request and response bodies are size-bounded, and outbound calls have connect and response timeouts.
- Stored responses are addressed by the credential they were fetched with, never by the calling application, and authorization is decided before the store is consulted. An application whose grant was revoked cannot be served from an entry it once caused. Nothing marked `private`, nothing carrying a cookie, and nothing with `Vary: *` is stored at all.
- Gateway decisions and administrative mutations produce audit events with correlation IDs and no credential material. Every response carries `X-Janus-Correlation-Id`, and the same identifier appears in the application logs.

## Repository layout

```text
backend/
  crates/
    core/         configuration, the request pipeline (correlation, client address, security headers,
                  URI guard, per-client rate limit, the admin and gateway chains), console sign-in,
                  API-key authentication, audit writer, OpenBao KV v2 client, migration runner, jobs
    accounts/     console accounts, delegated access, settings, the agent file download
    registry/     applications and their one-time API keys, credentials, grants
    providers/    fixed destinations and SSRF validation
    audit/        the journal's read side and retention, expiry notifications
    oauth/        the token exchange, account connections, device enrolment, MCP and its tool
                  catalogue (tools.json)
    gateway/      authorization, path handling, the outbound proxy, the response store, JSON
                  normalisation, and GraphQL (reading operations, streaming subscriptions, the
                  WebSocket relay)
    server/       the `janus` binary: wires the modules and jobs, embeds the console
  migrations/     Flyway-compatible SQL migrations, applied at startup
  scripts/        cargo.sh (cargo in a container), test-db.sh, clean.sh
  Dockerfile      the one image
frontend/         React, TypeScript, Vite, TailwindCSS admin console
deploy/           Traefik-facing Compose file, OpenBao production configuration, and the nginx used
                  by compose.prod.yml
```

## Development

Requirements: Docker with Compose. Copy `.env.example` to `.env` and replace every placeholder with a long random value. The `.env` file is ignored by Git.

```powershell
Copy-Item .env.example .env
docker compose -f compose.dev.yml up --build
```

Development ports are intentionally exposed for debugging:

- Admin UI: `http://localhost:5173`
- Backend: `http://localhost:8080`
- PostgreSQL: `localhost:5432`
- OpenBao: `http://localhost:8200`

The OpenBao container runs only in dev mode in `compose.dev.yml`. Its data is ephemeral. PostgreSQL uses a named development volume.

The `janus` service there is the release image, so `up --build` takes a few minutes the first time. For a faster loop, build and run the binary with `backend/scripts/cargo.sh`, which runs cargo inside `rust:1.99-bookworm` so no toolchain is needed on the host, and point the Vite server (`cd frontend && npm ci && npm run dev`) at it. `backend/ARCHITECTURE.md` has the exact commands, including a throwaway database (`backend/scripts/test-db.sh`).

```bash
backend/scripts/cargo.sh check
backend/scripts/cargo.sh run     # needs JANUS_DATABASE_URL and JANUS_ADMIN_PASSWORD, see ARCHITECTURE.md
```

Always build through `cargo.sh`: it caps the build at four jobs, shares one registry and compiler cache across every checkout, and keeps `target/` in `backend/target`. The machine this runs on also hosts GitLab, and RAM is what it is short of.

## Configuration

Everything below has a working default for development; the ones without a safe default are marked.

**Running it at home?** `JANUS_PROFILES=lab` sets the handful of these that a self-hosted deployment changes anyway: destinations on the local network may be registered, the response store is sized for a household, both nightly schedules run in the host's own `TZ`, the connection pool is sized for one instance, and shutdown is graceful. It relaxes no address rule, no throttle and no ceiling, and every value it sets can still be overridden by the variable named in the table. Combine it with `prod` (`JANUS_PROFILES=prod,lab`) when the deployment reads its secrets from files: `prod` reads `postgres_password`, `admin_password` and `openbao_token` from `/run/secrets` (`JANUS_SECRETS_DIR` moves it) and refuses a weak bootstrap password. `SPRING_PROFILES_ACTIVE` is still read when `JANUS_PROFILES` is unset, so a deployment configured for the Java service keeps its profiles.

A few names still carry `SPRING_` for the same reason — the mail relay and the shutdown grace period — and durations accept the forms the Java service did (`30s`, `PT30S`, or a bare number in the setting's unit). `JANUS_DATABASE_URL` may be a `postgres://` URL or the JDBC form the Compose files use.

| Variable | Default | Purpose |
|---|---|---|
| `JANUS_DATABASE_URL` / `_USERNAME` / `_PASSWORD` | local PostgreSQL | datastore connection |
| `JANUS_DATABASE_POOL_SIZE` | 10 (5 with `lab`) | connections held to PostgreSQL. Each one is a backend process on the database side, which is the memory that matters there. |
| `SERVER_PORT` / `SERVER_ADDRESS` | 8080 / `0.0.0.0` | where the binary listens |
| `JANUS_LOG_FORMAT` / `JANUS_LOG_LEVEL` | text / `info` | `json` writes one object per line, each request's lines carrying its `correlationId`. `RUST_LOG`, when set, replaces the level with a full filter. |
| `JANUS_ADMIN_PASSWORD` | placeholder | password for the `kisuke` bootstrap super-administrator. **A production profile refuses to start on a placeholder, a value under 8 characters, one missing an upper-case letter, a lower-case letter or a digit, or a password equal to the username.** Read once, on the first start; afterwards the account is managed from the console. |
| `JANUS_ADMIN_EMAIL` | `admin@localhost` | where the bootstrap account's own expiry notices go. Applied while that account still carries the address the migration wrote; once a real one is set, here or from the console, that one stands. |
| `JANUS_CORS_ORIGINS` | `http://localhost:5173` | comma-separated console origins. `*` is refused. |
| `OPENBAO_ADDR` / `OPENBAO_TOKEN` / `OPENBAO_KV_MOUNT` | local dev server | KV v2 integration |
| `JANUS_SECRET_CACHE_TTL_SECONDS` | 60 | how long the gateway keeps a secret it read from OpenBao in memory (at most 4096, wiped on eviction). Changes made through Janus apply at once; one made directly in OpenBao is seen within this delay. `0` reads OpenBao on every call. |
| `JANUS_ALLOW_PRIVATE_DESTINATIONS` | `false` | **Disables SSRF address filtering,** loopback included. Only for pointing a development provider at a private host. |
| `JANUS_PRIVATE_DESTINATIONS_ENABLED` | `false` | Lets an API be registered as living on your local network, for a self-hosted service that exists nowhere else. Decided per API, never admits loopback or link-local, and hidden from the console while off. |
| `JANUS_MAX_REQUEST_BYTES` / `JANUS_MAX_RESPONSE_BYTES` | 10 MiB | proxied body limits |
| `JANUS_CONNECT_TIMEOUT_MILLIS` / `JANUS_RESPONSE_TIMEOUT_SECONDS` | 5000 / 30 | outbound timeouts |
| `JANUS_PING_TIMEOUT_SECONDS` | 5 | deadline for a destination probed from the console, where somebody is waiting for the answer |
| `JANUS_MAX_AUTH_FAILURES` / `JANUS_AUTH_FAILURE_WINDOW_SECONDS` / `JANUS_AUTH_BLOCK_SECONDS` | 10 / 300 / 900 | authentication throttling |
| `JANUS_TRUSTED_PROXIES` | loopback, RFC 1918, link-local and unique-local | comma-separated CIDR blocks for the hops Janus sits behind (a regular expression, the form the Java service took, is still accepted). **Everything throttled or rate-limited is keyed on the address this decides.** Too narrow and the proxy becomes the throttled client, so one caller locks everybody out; too wide and a caller's own `X-Forwarded-For` is believed. |
| `JANUS_RATE_LIMIT_ADMIN_PER_MINUTE` / `_ADMIN_BURST` | 1200 / 240 | per-address ceiling on `/api/**`, before authentication. Set well above normal console use: the address is shared by everybody behind the same NAT, so only a flood should meet it. Zero disables it. |
| `JANUS_RATE_LIMIT_GATEWAY_PER_MINUTE` / `_GATEWAY_BURST` | 6000 / 1200 | per-address ceiling on `/gateway/**`, before authentication. 100 calls a second sustained, sized to stop a runaway loop rather than to shape traffic — use the per-grant policy for that. Zero disables it. |
| `JANUS_CACHE_ENABLED` | `true` | master switch for response reuse; `false` overrides every provider |
| `JANUS_CACHE_MAX_ENTRIES` / `JANUS_CACHE_MAX_ENTRY_BYTES` / `JANUS_CACHE_MAX_TOTAL_BYTES` | 1000 / 1 MiB / 64 MiB | store bounds, evicted least recently used first |
| `JANUS_CACHE_STALE_IF_ERROR_SECONDS` | 300 | how long a stale response may answer while an upstream is failing |
| `JANUS_TRANSFORM_ENABLED` | `true` | master switch for restating responses as JSON; `false` overrides every provider |
| `JANUS_MAX_TRANSFORM_BYTES` | 2 MiB | largest body a conversion is attempted on. Far below the response limit on purpose: that one bounds what arrives, this one what a conversion has to build, and a conversion expands. Past it the original is returned unchanged. |
| `JANUS_GRAPHQL_STREAM_IDLE_TIMEOUT_SECONDS` / `JANUS_GRAPHQL_MAX_STREAM_SECONDS` | 300 / 0 | how long a subscription may hear nothing from its upstream, and how long it may stay open at all (0: no limit). A reverse proxy in front must allow at least the first; `deploy/nginx/prod.conf` allows 330 s. |
| `JANUS_GRAPHQL_MAX_STREAMS_PER_APPLICATION` / `JANUS_GRAPHQL_MAX_OPERATIONS_PER_SOCKET` | 20 / 100 | open subscriptions one application may hold, over HTTP and WebSocket together (0: no limit), and operations one WebSocket may carry at once |
| `JANUS_GRAPHQL_PERSISTED_QUERIES` / `JANUS_GRAPHQL_MAX_BATCH` | 5000 / 25 | persisted-query documents remembered across all destinations, and operations one batched request may carry |
| `JANUS_THROTTLE_MAX_WAIT_MILLIS` | 2000 | how long a request may wait for a provider allowance before 429 |
| `JANUS_THROTTLE_MAX_COOLDOWN_SECONDS` | 300 | ceiling on a pause taken from an upstream `Retry-After` |
| `JANUS_RETRY_MAX_ATTEMPTS` / `JANUS_RETRY_INITIAL_BACKOFF_MILLIS` / `JANUS_RETRY_MAX_BACKOFF_MILLIS` | 2 / 200 / 2000 | retries after the first attempt, for idempotent methods only |
| `JANUS_EXPIRY_CHECK_CRON` / `JANUS_EXPIRY_CHECK_ZONE` | `0 15 7 * * *` / `UTC` | when the daily expiry sweep runs, and the zone that schedule is read in |
| `JANUS_EXPIRY_NOTICE_DAYS` / `JANUS_EXPIRY_WARNING_DAYS` | 30 / 7 | how far ahead each of the two announcements is made |
| `JANUS_EXPIRY_EMAIL_ENABLED` / `_RECIPIENTS` / `_FROM` / `_SUBJECT_PREFIX` | `false` / empty / `janus@localhost` / `[Janus]` | outbound notice. Needs `SPRING_MAIL_HOST` (with `_PORT`, `_USERNAME`, `_PASSWORD`, `SPRING_MAIL_PROPERTIES_MAIL_SMTP_STARTTLS_ENABLE`); without a relay no sender is built and nothing is sent. |
| `JANUS_AUDIT_TRAFFIC_RETENTION_DAYS` | 30 | how long a call, or a refusal to admit one, is kept. The volume setting: written per request, by whoever is knocking. `0` keeps them forever. |
| `JANUS_AUDIT_RETENTION_DAYS` | 365 | how long everything else in the journal is kept — credentials, grants, consents, successful sign-ins. Rare, and what somebody comes back to months later. `0` keeps them forever. |
| `JANUS_CREDENTIAL_REQUEST_TTL` | `7d` | how long a credential requested by an assistant waits for its owner to type it or connect the account. Past it the request is removed with any grant pointing at it, and the owner is told. |
| `JANUS_ENROLLMENT_TTL` | `15m` | how long a service's enrolment (its user code) can be approved and redeemed. Short, because the user code is short. |
| `JANUS_MCP_ENROLLMENT_WINDOW` | `24h` | how long after an assistant registers a service it may still approve that service's first key itself. After that, or for any later key, a person approves in the console. |
| `JANUS_MCP_MAX_GRANTS_PER_DAY` | 10 | grants one MCP connection may create in any 24 hours. A breadth ceiling for an assistant that has been misled, not a quota: past it the console still creates them. |
| `JANUS_AUDIT_SWEEP_CRON` / `JANUS_AUDIT_SWEEP_ZONE` / `JANUS_AUDIT_SWEEP_BATCH_SIZE` | `0 45 3 * * *` / `UTC` / 5000 | when the trim runs, and how many rows one statement removes |

## Key expiry

A key issued by someone else announces its own end nowhere. Storing a secret in Janus therefore records the date it stops working, and Janus is what remembers it.

Once a day it sweeps the recorded deadlines and says what has become true since yesterday, in three stages: a quiet **notice** thirty days ahead, an insistent **warning** seven days ahead, then **expired**. Each stage is announced once, not every morning until someone acts — the stage is claimed in the credential's own row before the announcement is written, so a restart, a second run, or a second instance on the same schedule finds nothing left to claim.

A deadline moved further out is a different promise: it rearms every stage, and withdraws the announcement it has made false. A key carries exactly one line at a time, the stage it is at now.

Announcements are read in the console at `GET /api/admin/notifications`, which carries the stage and the deadline rather than a countdown, so a page left open overnight cannot claim seven days when there are six.

**An announcement belongs to somebody.** A secret has an owner, and the owner is who has to go and rotate the key, so that is who the feed shows it to and who the mail reaches — one message per person, about their own secrets and nobody else's. Telling everybody about everybody's deadlines is how a notice becomes something people filter. `janus.notifications.email.recipients` is kept as a copy for whoever watches the deployment as a whole; they are the only ones who see more than their own. Each message is sent separately, so a relay that refuses one address does not cost the others theirs — and mail is only attempted once the announcements are durably recorded: a refused relay costs the mail, never the record.

## Minimal API flow

Create all records through the console or the administration API. The create-application response is the only response that contains its API key.

The console shows two objects, **Services** (what calls) and **APIs** (what is called), and says the rest in their terms: an API holds its *secret*, a service holds its *key* and the list of APIs it may call (an *access*, the grant of the schema). Its screens are Overview (what needs somebody), Services, APIs, Activity (calls and the administration journal), Settings (Accounts, Delegated access, Assistants, Deployment) and Documentation; "Connect a service" (`/setup`) creates an API, a service and the access between them in one pass. The map is at the end of [DESIGN.md](DESIGN.md).

The console carries the caller's side of this at `/docs`: what a client service sends, what it may call, what each refusal means, and the same request in cURL, PHP, JavaScript, Python, and Java. Its examples are built from the services and APIs this deployment actually holds, so hand a developer that address rather than a copy of these snippets.

```bash
# Register an application
curl -u admin:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' \
  -d '{"name":"orders","description":"Orders service","enabled":true}' \
  http://localhost:8080/api/admin/applications

# Call any path on that API, once a provider, credential and grant exist.
curl -H 'X-Janus-Application-Id: <application-uuid>' \
  -H 'X-Janus-Api-Key: <one-time-key>' \
  http://localhost:8080/gateway/<provider-slug>/<any-path>
```

## Authenticating a client

There are two ways in, and they are the same credential. An application's identifier is its
`client_id` and its API key is its `client_secret`; nothing extra is created or stored.

**The static key**, above: two headers on every request. One line of `curl`, nothing to implement,
and the right choice for a cron job or a script.

**The token exchange**, for everything else — a browser page, a mobile app, anything using an SDK.
It is ordinary OAuth 2.0 `client_credentials` (RFC 6749), so a client library needs to be told the
URL and nothing more.

```bash
# Exchange the key for a short-lived bearer token
curl -X POST http://localhost:8080/oauth/token \
  -d grant_type=client_credentials \
  -d client_id=<application-uuid> \
  -d client_secret=<one-time-key>
# → {"access_token":"jnt_…","token_type":"Bearer","expires_in":900,"refresh_token":"jnr_…"}

# Call the gateway with it
curl -H 'Authorization: Bearer jnt_…' \
  http://localhost:8080/gateway/<provider-slug>/<allowed-path>

# Come back without the secret when it expires
curl -X POST http://localhost:8080/oauth/token \
  -d grant_type=refresh_token -d refresh_token=jnr_…

# Hand a token back (RFC 7009); answers 200 whether or not it existed
curl -X POST http://localhost:8080/oauth/revoke -d token=jnt_…
```

Client credentials may also be presented as HTTP Basic, per RFC 6749 §2.3.1.

Access tokens are opaque, held in memory, and honoured for `JANUS_ACCESS_TOKEN_TTL` (15 minutes). Opaque
rather than signed so that revocation is immediate: disabling an application, rotating its key or
handing it to somebody else stops its tokens on the next call rather than whenever they expire.

Refresh tokens are stored as a SHA-256, live for `JANUS_REFRESH_TOKEN_TTL` (30 days), and **rotate**:
using one retires it and issues a successor. A value presented twice is evidence that it leaked, so
the second attempt is refused and the whole chain is dropped.

**Calling from a browser.** The gateway and the token endpoint answer CORS preflights from any
origin, with credentials off — so a page on another origin cannot make a browser attach the console
session cookie to a gateway call, and the gateway chain reads no session at all. A service may
narrow this by declaring its origins, after which a token presented from anywhere else is refused.
Declaring none is the default and means any: the bearer token is what authorises the call.

Credential strategies, for what Janus presents to the upstream API:

- `NONE`: nothing is stored and nothing is presented — the open APIs. The record still exists,
  because the grant, the allowances, the cache and the journal all hang off it
- `BEARER`: stored value becomes `Authorization: Bearer …`
- `API_KEY_HEADER`: stored value is put in the configured header
- `API_KEY_QUERY`: stored value is appended as the configured query parameter
- `BASIC`: stored value must be `username:password` and is Base64 encoded at request time
- `OAUTH2_CLIENT_CREDENTIALS`: stored value must be `client_id:client_secret`, and is **exchanged**
  rather than sent
- `OAUTH2_AUTHORIZATION_CODE`: the same exchange, for data belonging to a person rather than to the
  application. Stores `client_id:client_secret` and, once somebody has agreed, the refresh token
  their consent produced
- `HMAC_SIGNATURE`: stored value must be `key:secret`, and the secret **signs** each request instead
  of travelling with it

The two exchanged strategies are why a client service does not implement a token clock. Janus posts
to the recorded token endpoint, holds the bearer token it gets back, and renews it a minute before
the provider says it expires. The token is held in memory, per credential, and shared by every
application that credential authorises. A refused exchange is remembered for thirty seconds, so a
wrong client secret does not call the provider once per proxied request. If no token can be obtained
the request is **not** sent: the caller gets `502` and the journal names the token endpoint, never
its response body.

Considered and deliberately absent: an assertion signed with a private key (RFC 7523) and a key split
across two headers. Both belong to enterprise service accounts rather than to public APIs, and each
strategy in the list is one more thing between a reader and the one they need.

```bash
# Spotify, end to end
curl -u admin:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' \
  -d '{"name":"Spotify","slug":"spotify","baseUrl":"https://api.spotify.com","enabled":true}' \
  http://localhost:8080/api/admin/providers

curl -u admin:$JANUS_ADMIN_PASSWORD -H 'Content-Type: application/json' -d '{
    "name":"spotify-app", "providerId":"<provider-uuid>",
    "authType":"OAUTH2_CLIENT_CREDENTIALS",
    "tokenUrl":"https://accounts.spotify.com/api/token",
    "secret":"<client-id>:<client-secret>",
    "expiresAt":null
  }' http://localhost:8080/api/admin/credentials

# then, from the client service, with a grant on this provider
curl -H 'Authorization: Bearer jnt_…' \
  'http://localhost:8080/gateway/spotify/v1/search?q=miles+davis&type=artist'
```

`expiresAt` on such a credential dates the **client secret**, not the tokens it produces. Access
tokens last minutes, are never persisted, and are renewed without anyone being told; the expiry
announcements are about the thing a human has to go and rotate.

### Connecting somebody's account

`OAUTH2_CLIENT_CREDENTIALS` reads what an API publishes to everyone — the Spotify catalogue. Reading
somebody's playlists is a different grant, and no configuration substitutes for it: the provider only
issues those tokens once a person has agreed, at the provider's own site, in their own browser.

Janus holds that exchange. Two settings are needed beyond the client pair — the authorisation page
alongside the token endpoint — and one prerequisite lives outside Janus:

```
JANUS_PUBLIC_URL=https://janus.example.com     # where a browser reaches this deployment
JANUS_CONSOLE_URL=https://janus.example.com    # where to send people back afterwards
```

Both Compose files derive these from the host the deployment already declares, so a Compose
deployment sets nothing here. They are for a deployment that runs the image some other way.

**Register `{JANUS_PUBLIC_URL}/oauth/callback` with every provider** as the redirect URL, or the
authorisation is refused for a redirect nobody declared. The console shows the exact address on the
page of the API, beside its sign-in, and warns when it is still the localhost default; the server logs the same warning
at startup.

What happens then: the console sends the operator to the provider with a single-use `state` and a
PKCE challenge (RFC 7636); the provider returns to `/oauth/callback`, which is the one admin path
answering unauthenticated — a cross-site navigation carries no session cookie, so the `state` is what
it is trusted on. Janus swaps the code, writes the refresh token to OpenBao **beside** the client
secret, and renews access from it thereafter, storing a rotated refresh token whenever one is
returned. A provider that returns no refresh token is reported rather than recorded as working.

Until somebody agrees, the credential says so — `awaitingAuthorization` — and the gateway refuses the
call rather than sending an anonymous one. Withdrawing consent deletes the refresh token; revoking it
at the provider stays with the person who granted it.

### Signed requests

`HMAC_SIGNATURE` covers the exchanges — Binance, Coinbase, Kraken. There is no agreed
canonicalisation, so the string to sign is recorded per API as a template, and everything outside its
placeholders is copied through literally:

| Placeholder | What it becomes |
| --- | --- |
| `{method}` | the HTTP method, uppercase |
| `{path}` | the target path, no host and no query |
| `{query}` | the final query string, timestamp included |
| `{body}` | the request body as it will be sent |
| `{timestamp}` / `{timestamp_ms}` | seconds, or milliseconds — the unit follows from which one is used |

The signature is computed last, once the address and body are settled, and travels in either a header
or a query parameter — exactly one, which the console enforces. Coinbase signs
`{timestamp}{method}{path}{body}` into a header; Binance signs `{query}` and appends the result to
the address. Both are preset in the console. The key half of `key:secret` identifies the signer in
its own header; the secret half never leaves the process.

## Configuring Janus from an AI assistant (MCP)

Janus serves a [Model Context Protocol](https://modelcontextprotocol.io) endpoint at
`$JANUS_PUBLIC_URL/mcp` (Streamable HTTP, stateless). An assistant connected to it can list, create,
change and delete APIs, apps and grants, list credentials as metadata, ping an API, and fetch the
`JANUS.md` for an app so it can write it into that app's repository (`get_janus_md`).

The two are not alternatives. `JANUS.md` is for the agent working **in a repository**: how its code
calls APIs through the gateway, and which ones it may call. MCP is for the assistant working **in the
console**: registering those APIs and granting them. The file is written by the server, so the one
downloaded from the console and the one fetched over MCP are the same file. It is dated, and tells an
agent that a listed API refused with 403 `grant_missing` means the file is stale — fetch it again,
do not work around it; and that an API it lacks may be registered over MCP with the operator's
agreement, or asked for otherwise. Both are documented in the console under **Documentation → AI coding** (`/docs/ai`).

```sh
claude mcp add --transport http janus https://janus.example.com/mcp
```

The assistant authenticates with OAuth 2.1, as the MCP specification prescribes: it registers
itself (RFC 7591), sends a browser to the console, and a signed-in person approves it on a consent
screen that shows where the code will be sent. From then on it acts **as that person, with that
person's role** — an ordinary account cannot change the API catalogue through MCP any more than it
can in the console — and its changes are journalled under their name, marked `via MCP: <client>`.
Tokens are opaque, stored hashed, bound to the `/mcp` resource, and stop working when the account
is disabled or its password changes. **Reference → AI coding** lists and revokes them.

An assistant acts in its person's own workspace until told otherwise. `list_delegations` lists the
accounts that delegated access to that person, and `act_as` switches the connection to one of them
(or back with `self`); the choice is stored on the connection and checked against the delegation on
every call. Each tool then needs the level its catalogue entry implies — a reading tool `VIEWER`, a
destructive one `MANAGER`, any other `EDITOR` — the switch is journalled in the owner's activity, and
console links it hands out carry `?as=<owner>` so the console opens the right workspace. A delegation
that ends while an assistant acts under it makes every tool refuse, saying so, until it calls
`act_as` again.

Two things never pass through an assistant: secrets and API keys. No tool returns either, and a test
drives every tool and every refusal against a vault full of sentinel values to prove it
(`backend/crates/oauth/tests/sentinel.rs`). The assistant can still onboard a service end to end,
because it only ever handles references:

1. **A credential is requested, not created.** `request_credential` makes the record without its
   value (`status: awaiting_secret`, or `awaiting_connection` for an API that connects a person's
   account) and answers a console link, `/credentials/<id>/provide`. The link is not a token: it works
   only for the owner, signed in. `await_credential` says where it stands; a client that declared URL
   elicitation at `initialize` is asked to open the page itself (JSON-RPC error `-32042`), others get
   the link to relay. Grants may point at it meanwhile, and the gateway refuses them with
   `credential_not_provided` until it is answered. A request nobody answers within
   `JANUS_CREDENTIAL_REQUEST_TTL` is removed, with its grants, and its owner told.
2. **A service fetches its own key** (OAuth 2.0 device authorization, RFC 8628). `create_app`
   returns no key and says so; the service is configured with `JANUS_URL` and
   `JANUS_APPLICATION_ID`, neither secret, and at first boot follows the *Bootstrap* section of its
   `JANUS.md`: it asks `/oauth/device_authorization`, logs a user code, and polls `/oauth/token`.
   Somebody approves the code at `/enroll` in the console, which shows the service, the address and
   the client that asked; the service then receives a freshly issued key exactly once, as a rotation
   would issue it. The same device code presented again is refused and the owner alerted.
3. **An assistant may approve only a first key, for a service it just registered.**
   `approve_enrollment` needs the *enroll* capability, which the person ticks on the consent screen
   (unticked by default), and a service created by this same connection within
   `JANUS_MCP_ENROLLMENT_WINDOW`, never enrolled, with exactly one enrolment waiting and none
   approved. Everything else is refused with the console link where a person approves it. An
   approved enrolment that its service has not collected yet still counts as waiting, for a person
   too: two keys going out for one service would cut off whichever collected first.

The other guardrails assume the assistant may be talked into anything by what it reads. Over MCP,
an API that holds credentials cannot be pointed elsewhere (address, slug, authentication strategy and
where the secret goes, token and connection endpoints and their scopes, GraphQL path), nor deleted;
only a URL's scheme and host are compared case-blind, since `/V1` and `/v1` are two resources. One
connection creates at most `JANUS_MCP_MAX_GRANTS_PER_DAY` grants a day, its owner told when it reaches that, and cannot move an
existing grant to another app, API or credential instead (`update_grant` changes what a grant allows,
never what it binds); and asking for
credentials and approving enrolments are rate-limited per connection. Every refusal is a tool error
carrying `{"code", "message", "consoleUrl"}`: what an assistant may not do alone, a person still can.

Behind a reverse proxy, `/mcp` (exact) and `/.well-known/` must reach Janus. Both deployments
forward everything to the one binary, which serves the console too; `/mcp/authorize` is the
console's consent screen. `JANUS_PUBLIC_URL` is the
OAuth issuer, so it must be the address clients use. Token lifetimes: `JANUS_MCP_ACCESS_TOKEN_TTL`
(1h) and `JANUS_MCP_REFRESH_TOKEN_TTL` (30d).

## Traffic handling

A client application sends an ordinary HTTP request. Everything that usually surrounds calling a third-party API — caching, respecting the provider's rate limit, backing off, surviving a blip — is done by Janus and configured per provider, so no client has to implement it and no two clients implement it differently.

Every request is answered with headers stating what was done, so the behaviour is observable rather than magical.

| Header | Meaning |
|---|---|
| `X-Janus-Cache` | `HIT`, `MISS`, `REVALIDATED`, `STALE`, `COALESCED`, or `BYPASS` |
| `X-Janus-Identity` | `app` or `account`: whom the call spoke for |
| `Age` | seconds since the served response was fetched |
| `X-Janus-RateLimit-Limit` / `-Remaining` / `-Reset` | the calling application's own allowance, when one is set |
| `X-Janus-Upstream-Attempts` | present when Janus retried |
| `X-Janus-Transform` | what a response was restated from, or why it was not |
| `X-Janus-GraphQL-Errors` | how many errors a GraphQL answer carried, which its `200` does not say |
| `Retry-After` | always present on a 429 |

**Reuse.** Enabled per provider, on by default. Janus obeys the upstream's `Cache-Control`, `Expires`, `ETag`, and `Vary`; a provider that states nothing is only cached if you give it a default freshness. `GET` and `HEAD` only. A stale entry with a validator is revalidated conditionally, so an unchanged resource costs a 304 rather than a body. A successful write invalidates that resource and everything under it. A caller can opt out per request with `Cache-Control: no-cache` or `no-store`. A served hit reads no credential: the secret never leaves OpenBao.

**Two identities, one API.** A provider publishes one API and issues one client id, and that one client obtains two different tokens: one speaking for the application, one speaking for a person who agreed at the provider's own site. Spotify calls them the catalogue and somebody's playlists. Both live under a single registered destination — its auth type says how the application presents itself, and an optional account connection says where a person goes to agree.

Nothing in a URL says which of the two an endpoint wants. **So say it: `X-Janus-Identity: app` or `account`, on every call to a destination that has both.** The header never reaches the upstream, the response repeats what was used, and the call behaves the same the first time as the thousandth. Asking for `account` when nobody has connected one is refused with `connection_not_authorised` rather than being quietly downgraded, which is the answer a caller can act on. Asking for it where the grant does not admit that identity is refused with `identity_not_granted`, which is the opposite repair: an account is connected, and what has to change is what this application may do with it.

Leaving it off works, and is a recovery rather than the way in. Janus presents the application first, because its answers are the ones that can be shared between every caller. When an endpoint answers `401` or `403`, the held token is dropped and the same identity asks once more, because a token that merely expired is refused exactly like the wrong identity is, and only then is the connected account replayed. If that succeeds, the endpoint is remembered and every later call goes out right the first time. Two refusals mean the credential is refused, so the caller receives the first answer and nothing is learned.

That recovery costs a round trip against the provider's own quota, and it does not always happen. A request that could already have taken effect is never sent twice: a `401` refuses a request before it is acted on, whatever the method, but a `403` means understood and refused, which an API may say after acting on part of a write. So a `403` is only replayed for the methods HTTP already calls idempotent. A `POST` or `PATCH` that meets one is handed back as it came, with the reason in the journal, and pinning the header is what fixes it.

What is remembered is the endpoint's shape, not the path: `/playlists/3cEYpjA9oz9GiPac` is learned once for every playlist. It lives in memory, per instance, so a restart costs one replay per endpoint. Stored responses are addressed by identity, so an answer fetched for one person is never served to a call made as the application.

**Rate limiting**, in three independent layers:

- *Per client address*, protecting Janus itself. Applied before authentication, so it also covers callers with no valid key at all, and in force whether or not any policy has been configured. This is the only one an unauthenticated flood ever reaches.
- *Per provider*, all callers combined, protecting the upstream's quota. A call that would exceed it waits briefly (up to `JANUS_THROTTLE_MAX_WAIT_MILLIS`) rather than failing, and is answered 429 with `Retry-After` only if the allowance is still unavailable.
- *Per grant*, protecting one application's share. This one is never waited out: exceeding it is answered 429 immediately, because a quota that cannot be felt is not a quota.

All three are continuously refilled token buckets, so an allowance cannot be spent twice across a window boundary. A burst of 0 allows a tenth of the per-minute allowance at once. The per-address buckets are kept apart from the policy buckets, so a flood from many sources cannot evict the ceilings that protect the upstreams.

**Failure absorption.** Idempotent requests (`GET`, `HEAD`, `PUT`, `DELETE`) are retried on 429, 502, 503, 504, and transport failures, with jittered exponential backoff. `POST` and `PATCH` are never retried. If a provider answers 429 or 503 with a `Retry-After` longer than a retry could absorb, Janus stops calling it entirely for that period rather than letting every caller discover the ban in turn. While a provider is failing or paused, a stale stored response answers instead of an error, within its `stale-if-error` window. Identical concurrent reads are collapsed into a single upstream call.

**One format.** Enabled per provider, off by default. With it set, a response that arrives as XML, form-encoded, or newline-delimited JSON reaches the caller as JSON — which is what makes a self-hosted deployment's most useful APIs callable the same way as everything else. Plex answers in XML, so do Newznab indexers, podcast feeds, and every SOAP endpoint still running; without this each client service carries a parser for a format it never chose, and two clients of the same API carry two that disagree.

The setting says only *whether*, never *from what*: the converter is chosen from the response's own `Content-Type`, because an API answering XML on one route and JSON on another is ordinary rather than exceptional. JSON passes through untouched, and so does anything no converter claims.

**A conversion is never a way for a request to fail.** A body that is not what its `Content-Type` announced, one over `JANUS_MAX_TRANSFORM_BYTES`, or one that arrived compressed is returned exactly as the upstream sent it, with the reason in `X-Janus-Transform`. A caller that receives XML where it expected JSON has a header saying why; a 502 would be a failure Janus invented and the upstream never had.

Two things follow from the mapping. XML carries no types, so every value stays a string — inferring them would turn the identifier `"0123"` into `123`. And XML cannot say "this is a list", so an element seen once is indistinguishable from a list of one: a library holding one section would return an object where the same library holding two returns an array, and the client breaks on the day a section is added. Declare those elements on the provider — `Directory` applies wherever it appears, `MediaContainer.Directory` at that one place — and they are arrays whatever the data does. A caller can have the original for one request with `Accept: application/xml`, which is also why a normalised response carries `Vary: Accept`. It carries no `ETag`: the upstream issued that for the document it sent, and Janus goes on using it against the upstream rather than handing a caller a validator for a representation it never received.

**GraphQL.** A GraphQL API is one address and one method, so everything above that is decided from the method would read a query that lists repositories and a mutation that deletes one as the same `POST`. Declare the endpoint on the provider (`graphqlPath`, usually `/graphql`) and Janus reads every operation sent there before deciding anything: the kind of operation, the root fields it selects, how deeply it nests and how many fields it aliases. It never executes the document and never needs the schema; the parser is Janus's own, keeps only operations, fragments and selections, and is bounded the way graphql-java's was — 1 MiB of document, 15,000 tokens, a rule depth of 500 — so a hostile document costs less to refuse than to read.

What that buys, with no change to the calling service:

- A **query** is treated as the read it is, however it travels. It is stored and reused (the body is part of the address, since every query shares the path), identical concurrent queries collapse into one upstream call, and a momentary failure is retried. A **mutation** is none of those, and a successful one drops every stored query at that endpoint for its credential, because what it changed cannot be told from the path.
- An answer that carries `errors` is relayed as it came, counted in `X-Janus-GraphQL-Errors`, and never stored: a GraphQL server answers `200` to what it could not run, and storing that would share one caller's failure with everybody.
- A query answered with no data and nothing but `UNAUTHENTICATED` or `FORBIDDEN` errors is read as the `401` or `403` it means, so the identity recovery below applies to it. What is remembered about an endpoint's identity is remembered per operation shape (kind and root fields), not for the whole endpoint.
- **Batches** (a JSON array) are read operation by operation: they only read if every operation reads, and they write if any one does.
- **Persisted queries** (APQ) are verified: a hash sent with its document is checked against it and remembered; a hash alone that Janus does not know is answered `PersistedQueryNotFound`, which makes every APQ client send the document. Where nothing depends on reading the document (no GraphQL ceiling on the grant, no limit on the destination) an unknown hash, or a trusted document sent by its id, is forwarded unread and treated as a write.
- **Limits** are set per destination: maximum depth and maximum aliases, refused with `graphql_too_complex` before the credential is read. A batch is capped by `JANUS_GRAPHQL_MAX_BATCH`.
- **Subscriptions** are relayed as they happen. Over HTTP, a subscription, or any operation sent with `Accept: text/event-stream` or `multipart/mixed`, is streamed line by line (each line scrubbed of the credential) rather than buffered. Over WebSocket, both `graphql-transport-ws` and the older `graphql-ws` are spoken on the same path: the handshake is authorised like a request, each `subscribe` is then read and checked against the grant like one, and a refused operation is answered with the protocol's own `error` message carrying the same `code`, while the socket stays open for the others. A browser, which cannot set a header on a WebSocket, passes its bearer token as the subprotocol `janus.bearer.<token>`; only a token may travel that way, never the API key. Every open stream is counted against `JANUS_GRAPHQL_MAX_STREAMS_PER_APPLICATION`, and closed the moment the grant, application or credential that admitted it changes.

A **grant** on a GraphQL API can say which kinds of operation and which root fields it admits. At the endpoint, the operation types replace the methods, so a read-only grant is simply one that admits queries. A grant that narrows GraphQL also refuses a GraphQL document sent to any other path (`graphql_outside_endpoint`), since the upstream would execute it there without Janus having read it. The endpoint is matched without regard to case or a trailing slash, as the servers GraphQL runs on match it.

Policy is set on the provider (reuse, default TTL, JSON normalisation, rate limit, burst) and on the grant (the application's own limit and burst, and optionally the path prefix and methods it may use). `GET /api/admin/gateway/traffic` reports what is held, how often it spared a call, and which providers are paused; `DELETE /api/admin/providers/{id}/cache` and `DELETE /api/admin/gateway/cache` drop stored responses when data changed upstream without Janus having changed it.

Revoking access does not require deleting a record. Clearing **Active** on an application, credential, or grant stops gateway calls immediately while preserving the audit trail, and rotating an application key invalidates the previous one at once.

## Errors

Everything Janus refuses is `application/problem+json`, in one shape, whichever layer refused it:

```json
{
  "type": "about:blank",
  "title": "Forbidden",
  "status": 403,
  "code": "grant_missing",
  "detail": "No active grant for this provider",
  "correlationId": "0f3c…",
  "timestamp": "2026-08-14T09:12:44Z"
}
```

**Read `code`, not `detail`.** `detail` is prose written for whoever is looking at it and may be reworded at any time; `code` is stable, and no two refusals a caller must handle differently share one. Validation failures add an `errors` member naming each field. `correlationId` is also returned as `X-Janus-Correlation-Id` on every response, and is the identifier the audit record was written under — quote it and the call can be found.

**`X-Janus-Error` repeats `code` as a header, and is how you tell a refusal from Janus apart from one the upstream API made.** An upstream's own `401` or `403` is relayed byte for byte and carries no such header; a `401` from Janus always does.

| `code` | Status | What it means |
|---|---|---|
| `authentication_required` | 401 | No usable application credential was presented |
| `authentication_throttled` | 429 | Too many failed attempts from this client; obey `Retry-After` |
| `delegation_ended` | 403 | Console only. The request acted for another account whose delegation no longer stands (revoked, left, owner disabled); a session is returned to its own workspace |
| `delegation_insufficient` | 403 | Console only. The delegation this request acts under does not reach this far: a viewer writing, an editor deleting |
| `provider_unavailable` | 404 | No enabled provider under that slug — unknown and disabled are deliberately the same answer |
| `grant_missing` | 403 | This application has no active grant for that provider |
| `credential_disabled` | 403 | The grant exists; the credential behind it was switched off |
| `credential_not_provided` | 403 | The credential was requested (by an assistant, over MCP) and its owner has not typed its value or connected their account yet. Decided before OpenBao is read; nothing is sent upstream |
| `path_not_granted` / `method_not_granted` | 403 | The grant admits only part of this API, and this path or method is outside it |
| `identity_not_granted` | 403 | The call asked to speak for the connected account, and the grant does not admit that identity |
| `graphql_invalid` | 400 | A GraphQL endpoint received a document Janus cannot read: a syntax error, several operations and no `operationName`, or a mutation sent as `GET` (answered `405`) |
| `graphql_too_complex` | 400 | Deeper, more aliased, or a larger batch than the destination or the deployment accepts |
| `graphql_operation_not_granted` / `graphql_field_not_granted` | 403 | The grant admits only some operation types or root fields, and this operation is outside them |
| `graphql_outside_endpoint` | 403 | A grant that narrows GraphQL was used to send a GraphQL document to another path |
| `rate_limit_client` / `rate_limit_grant` / `rate_limit_provider` | 429 | Which of the three allowances was hit — your own, or one shared with every other caller |
| `provider_cooldown` | 429 | The provider asked for a pause and Janus is honouring it for everyone |
| `stream_limit` | 429 | This application already holds as many open subscriptions as the deployment allows; close one |
| `path_ambiguous` / `path_invalid` | 400 | The request path is not one that can be routed unambiguously |
| `payload_too_large` | 413 | Over `JANUS_MAX_REQUEST_BYTES` |
| `provider_misconfigured` | 502 | The registered base URL no longer satisfies this deployment's address rules; `detail` says which one |
| `destination_blocked` | 502 | The hostname resolved to an address the gateway may not reach |
| `token_exchange_failed` | 502 | Janus could not obtain the token this credential needs, so nothing was sent |
| `upstream_unreachable` | 502 | DNS, connection, or TLS failed; `detail` says which |
| `upstream_timeout` | 504 | The provider accepted the connection and did not answer in time |
| `internal_error` | 500 | A fault inside Janus. Never the provider's, and always logged with its stack under the same `correlationId` |

The distinction between the last three is the point: a timeout is worth retrying, an unreachable host usually is not, and a 500 is ours. All three used to be one 502 saying `Upstream request failed`.

The token endpoint is the one exception to the shape. `POST /oauth/token` answers RFC 6749 `{"error", "error_description"}`, because that is what every OAuth client already parses; it carries `Retry-After` when it is throttled.

## Observability

Four surfaces, for four different questions.

- `GET /actuator/health` is open, for orchestrator probes, and says nothing beyond up or down.
- `POST /api/admin/providers/{id}/ping` asks one registered API whether it is still there. A `HEAD` of its base URL, no credential presented and no path appended, sent through the gateway's own client so the same address rules apply, with its own short deadline. Whatever comes back — including `401` or `404` — counts as reachable: what this separates is a destination that cannot be talked to at all (a name that stopped resolving, an expired certificate, a host that stopped listening) from one that is answering and refusing, which is diagnosed on the credential instead. Administrators only, since the catalogue entry is theirs and the probe leaves the deployment.
- `GET /actuator/metrics/janus.gateway.requests` requires a super administrator and answers in the Actuator format the Java service used: a timer tagged by provider slug, outcome, cache result, status and GraphQL operation kind, narrowed with `?tag=name:value`. The request path is deliberately never a tag: one time series per URL is how a metrics backend is brought down, and per-path detail is what the audit log is for. The slug is only tagged once a provider was actually resolved, so an unknown destination cannot mint series either.
- The audit stream answers what happened to one request. Every response carries `X-Janus-Correlation-Id`, the same identifier appears in the application logs, and the console can filter the log by outcome, by kind (proxied calls or changes), by service, by API and by text. A proxied call is journalled with how long it took.

Gateway audit events are written off the request path by a bounded single writer that inserts them in batches (up to 256 rows per statement, or whatever arrived within 20 ms). When the queue is full the call waits for room rather than dropping the event, and shutdown drains the queue, so a proxied call does not pay for an insert before it can answer and no event is lost to a normal stop.

### How long any of it is kept

Everything Janus accumulates on its own expires on its own, so a deployment left running does not become a disk problem.

The journal is the only one of them large enough to matter, and it ages in two halves.

**Traffic** is everything written once per attempt at the door: a proxied call, and any request refused before it got in — a bad API key, bad console credentials, a bad client secret at the token endpoint. Its volume is decided by whoever is knocking rather than by anything you configure, which is why the refusals age here rather than with the security records: thirty days of rejected attempts is a forensic window, a year of them is a scripted flood choosing your disk budget. Kept **30 days**, a little wider than the month the console offers without asking for exact dates.

**Everything else** — a credential created, a grant changed, a consent given or withdrawn, a sign-in that succeeded, a refresh token replayed — arrives a handful of times a day and is what somebody comes back to much later. Kept **a year**, for a fraction of the space.

A nightly pass removes what has aged out, in bounded batches so it never holds locks on the table the gateway is still writing to, and it removes by age and by nothing else: a trim that could choose which events disappear would not be housekeeping. Set either age to `0` to keep that half forever, for a deployment that ships the journal to a SIEM instead.

The rest looks after itself already: abandoned consent screens are swept every fifteen minutes, expired refresh tokens hourly, queued vault deletions every minute, and expiry announcements are withdrawn as soon as the dates stop supporting them. Container output is capped by the compose files at 10 MB across 3 files per service — Docker's `json-file` driver otherwise keeps every line ever written, which on a long-lived host fills a disk before the database does.

## CI/CD deployment

GitLab runs the backend and frontend test suites and a dependency scan, then builds one image, `janus`, in its registry: the binary with the console inside it. It is scanned before it is pushed. A push to `develop` builds the `develop` images and exposes a manual DEV deployment; a `v*` tag builds immutable release images and automatically deploys PROD. Traefik is the only public reverse proxy and terminates HTTPS.

- DEV: `https://janus-d.kisukesaama.com`
- PROD: `https://janus.kisukesaama.com`
- Manual DEV deployment/shutdown: `deploy_dev`, `stop_dev`
- Manual PROD shutdown: `stop_prod` (available only in a release-tag pipeline)

Configure these GitLab CI/CD variables (names only; never commit their values):

- `JANUS_POSTGRES_PASSWORD`
- `JANUS_ADMIN_PASSWORD` (at least 8 characters with an upper-case letter, a lower-case letter and a digit, and not a placeholder; the deployment job rejects anything weaker before it reaches the server)
- `JANUS_OPENBAO_TOKEN`
- `JANUS_OPENBAO_SEAL_KEY` (environment-scoped; 32 random bytes in base64, from `openssl rand -base64 32`)
- `JANUS_ADMIN_EMAIL` (optional, defaults to `admin@localhost`; set it, or the first account's expiry notices go nowhere)

Use environment-scoped values for `dev` and `production`, protect the production values, and protect the `v*` tag pattern so those values are available to release pipelines. The runner must have the `devops` tag and Docker socket access; the server must already provide the external `traefik` network. Deployment files live in `/home/kisuke/deploy-janus/{dev,prod}` and persistent data in `/home/kisuke/janus/{dev,prod}`. Because the runner exposes the host Docker socket but does not mount `/home/kisuke`, the pipeline stages those files onto the host through a short-lived container. Secret files are written under a `077` umask, then land on the host as `600` inside a root-owned `700` directory, owned by uid 10001, which the image runs as. Compose uses file bind mounts for these secrets and the daemon resolves them as root, so the directory bounds other host users and the file's own owner and mode decide which container can read it. The OpenBao seal key is the exception, `644`, because the vault reads it as a user its image chooses.

DEV and PROD both keep OpenBao file storage persistent and need no manual step: `deploy/openbao/bootstrap.sh` runs as part of every deployment and reconciles the vault with the environment-scoped variables. On a first pipeline it initializes OpenBao, enables the `secret` KV v2 mount, writes the `janus` policy, and creates the application token with the id held in `JANUS_OPENBAO_TOKEN`. On later runs it verifies and renews. The policy it writes is:

   ```hcl
   path "secret/data/janus/*" {
     capabilities = ["create", "read", "update"]
   }
   path "secret/metadata/janus/*" {
     capabilities = ["read", "delete"]
   }
   ```

File storage starts sealed on every restart, and a sealed OpenBao answers 503 to everything while its health check still passes — a deployment that looks green until the first credential write fails. Both environments therefore auto-unseal through OpenBao's `static` seal, using their own environment-scoped `JANUS_OPENBAO_SEAL_KEY`. That key decrypts the vault and lives on the same host as the data it opens, so anyone with the server has both; it is a CI variable so a stolen data directory is useless on its own and a rebuilt server can be handed it again. Treat it like the storage itself: losing it means losing every stored secret. `bao operator rekey` is not enough to recover from that — only the recovery share written to `${DATA_DIR}/{dev,prod}/openbao-bootstrap/init.json` is, alongside the root token, which is why those directories are `700` and worth backing up.

Rotating the seal key means setting `previous_key` alongside `current_key` in `deploy/openbao/openbao.hcl`, deploying once so the storage is re-encrypted, then dropping the old pair. A vault that was already initialized under the default Shamir seal before this change will refuse to start against a `static` seal; migrating it needs `bao operator unseal -migrate`, and an OpenBao that has never held a secret is faster to wipe and let the pipeline rebuild.

Static seal auto-unseal requires OpenBao 2.4.0 or newer; the images are pinned to 2.6.

Create a production release with:

```bash
git tag v1.2.3
git push origin v1.2.3
```

### Self-hosted alternative

`compose.prod.yml` is a second, independent path for deployments without Traefik: nginx terminates TLS itself from `deploy/certs/tls.crt` and `deploy/certs/tls.key`, and images are built locally rather than pulled. That nginx runs as an unprivileged user, listening on 8080 and 8443 with Compose publishing 80 and 443 in front of them, so **the key must be readable by uid 101** — `chown 101 deploy/certs/tls.key && chmod 640 deploy/certs/tls.key`. A key only root can read makes the container exit at startup with a permission error naming the file. Secrets are read from `./.secrets/{postgres_password,openbao_token,admin_password}`. Both files must be provided before it will start; neither is in source control. The GitLab pipeline does not use this file.

## Verification

```bash
backend/scripts/test-db.sh start            # throwaway PostgreSQL, data in tmpfs
backend/scripts/cargo.sh fmt --all -- --check
backend/scripts/cargo.sh clippy --workspace --all-targets -- -D warnings
backend/scripts/cargo.sh test --workspace   # picks the test database up automatically
backend/scripts/test-db.sh stop
cd frontend && npm ci && npm run lint && npm run test && npm run build
docker build -f backend/Dockerfile .        # the image, from the repository root
```

Tests that need a database create and drop their own inside the throwaway server, so they run in parallel; without it they skip, which is why CI sets `JANUS_TEST_DATABASE_URL` rather than leaving it to chance. `backend/scripts/clean.sh` gives the disk back when you are done.

The schema is changed only by the SQL files in `backend/migrations`, which the binary embeds and applies at startup under an advisory lock, recording each in Flyway's own `flyway_schema_history` with Flyway's checksum — a database the Java service migrated is picked up as it is, and one migrated here could be handed back to Flyway. Nothing else issues DDL. Add a new `V<n>__<words>.sql`; never edit one that was applied, which a unit test pinning their checksums enforces.

## Footprint

The reason for the rewrite. Janus runs on a small host that also runs GitLab, where memory is the resource that runs out, and the Java service held about a third of a gigabyte doing nothing.

Measured on that host, with each build limited to 2 CPUs and 1 GB, PostgreSQL and OpenBao alongside, a local mock as the upstream, and `wrk` on separate cores; each figure is a 60-second run after a 30-second warm-up:

| | Java (Spring Boot) | Rust |
|---|---|---|
| Start to `/actuator/health` UP | ~16 s (15–20) | 0.4–0.9 s |
| Resident memory, idle after start | ~325 MB | ~18 MB |
| Gateway, API key, 64 connections | ~1.3k req/s, p99 ~225 ms | ~12.3k req/s, p99 8.7 ms |
| Gateway, API key, 256 connections | ~1.9k req/s, p99 ~500 ms | ~10.2k req/s, p99 44 ms |
| Gateway, bearer token, 64 connections | ~2.4k req/s | ~11.7k req/s |
| Gateway, stored response, 64 connections | ~2.2–2.8k req/s | ~25.5k req/s |
| Resident memory under that load | 0.5–0.9 GB | 26–55 MB |

Read them as orders of magnitude, not as capacity. The host was not idle (GitLab ran throughout, at a load average around 10), the upstream answered instantly from the same machine, so the figures measure Janus's own cost per call and nothing a real API adds, and each case ran once or twice. A real deployment is bounded long before this by its upstreams' rate limits, which Janus enforces. What carries over is the shape: the binary starts in under a second, so a restart is not an outage, and idles at a size that leaves the host's memory to GitLab.

## MVP limitations and next production steps

This milestone intentionally remains a modular monolith. Before broad production use, add organization-specific identity (OIDC/SAML) for administrators, OpenBao AppRole or workload identity with automatic token renewal, and structured log export with SIEM retention.

Eight mechanisms are deliberately per-instance and must move to a shared store before running more than one replica: the verified-key cache, the administrator password cache, the authorisation cache, the authentication throttle, the response store, the policy rate-limit buckets, the per-client rate-limit buckets, and the register of open console sessions that a password change ends.

The property that makes them safe on one instance is that every administrative change drops what it invalidated as part of the same request: rotating a secret, withdrawing a grant, disabling an API or purging the cache all take effect on the next call rather than at the end of a timeout. **That guarantee is what a second replica breaks.** An administrative call is received by one instance and invalidates only that one; the others go on serving what they hold until their own entry expires — within ten seconds for an authorisation, five seconds for an API slug that named nothing (so an API created on one instance is unknown to the others for that long), five minutes for a verified key, and for as long as its freshness lasts for a stored response. Revocation is the operation that suffers: an API key rotated, or a service disabled, on instance A is still accepted by instance B for up to five minutes, because a verified key is answered from memory without reading the service again. Add a shared store, or a bus these caches listen on, before running more than one.

Two more consequences of the same shape. A response store warms per replica, which costs latency and nothing else. A rate limit, on the other hand, is effectively multiplied by the number of replicas: divide the configured allowances accordingly, or move the buckets to Redis, before scaling out.

Also still open: outbound DNS/IP pinning appropriate to your network, and integration tests against a real OpenBao (the database tests use a disposable PostgreSQL; OpenBao is stood in for).
