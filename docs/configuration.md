# Configuration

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
