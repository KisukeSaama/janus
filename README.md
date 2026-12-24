<div align="center">

# Janus

**Your services call third-party APIs. They never hold the keys.**

A self-hosted credential gateway: Janus stores your API secrets in OpenBao, authenticates every
calling service, and injects the right credential into the upstream request, only for the APIs
that service is allowed to reach.

[Quick start](#quick-start) · [How it works](#how-it-works) · [Features](#features) ·
[FAQ](#faq) · [Docs](docs/README.md) · [Security](SECURITY.md)

![Rust](https://img.shields.io/badge/backend-Rust%20%C2%B7%20axum-orange)
![React](https://img.shields.io/badge/console-React%20%C2%B7%20TypeScript-blue)
![PostgreSQL](https://img.shields.io/badge/storage-PostgreSQL%20%2B%20OpenBao-336791)
![Self-hosted](https://img.shields.io/badge/deploy-self--hosted-success)

</div>

---

## Why Janus?

Every service that calls Stripe, Spotify, OpenAI or your home automation hub usually carries the
API key itself: in a `.env` file, a CI variable, a Kubernetes secret, a developer's laptop. Every
copy is one more place where the key can leak, and when it does you have to find, rotate and
redeploy every one of them.

Janus removes the copies. The real credential lives in one vault. Your services get a Janus key
instead, which is useless anywhere but at your gateway, and only for the APIs you granted.

| Without Janus | With Janus |
|---|---|
| The secret is copied into every service that needs it | The secret is stored once, in OpenBao, and never leaves Janus |
| A leaked service key exposes the upstream account | A leaked Janus key reaches only its granted APIs, and is revoked in one click |
| Rotating a key means redeploying every consumer | Rotate it once in the console; the next call uses it |
| Each service reimplements OAuth refresh, retries, rate limits, caching | Janus does it once, per API, for everyone |
| "Who called this API, and when?" has no answer | Every call is audited, with a correlation ID |
| Nobody remembers when the key expires | Janus warns the key's owner 30 days and 7 days before |

## How it works

```text
                  X-Janus-Api-Key                    real credential
 ┌────────────┐   or Bearer token   ┌────────────┐   injected here    ┌──────────────┐
 │  your app  │ ──────────────────▶ │   Janus    │ ─────────────────▶ │ upstream API │
 └────────────┘                     │  gateway   │                    └──────────────┘
                                    └─────┬──────┘
                       grant checked      │  secret read only after
                       before anything    │  authorization passed
                                    ┌─────▼──────┐
                                    │  OpenBao   │
                                    └────────────┘
```

You set up four things, from the console or the API:

1. **An API**: where calls go (`https://api.spotify.com`) and how it authenticates.
2. **A credential**: the secret for that API, written straight to OpenBao.
3. **A service**: the application that calls it. It gets its own Janus key, shown once.
4. **A grant**: "this service may call this API with this credential", optionally narrowed to
   some paths and methods.

Your service then calls `https://janus.example.com/gateway/spotify/v1/search?...` exactly as it
would call Spotify, minus the secret.

## Features

**Credential handling**
- Bearer tokens, API key in a header or query string, HTTP Basic, OAuth 2.0 client credentials,
  OAuth 2.0 authorization code (a user connects their own account, with PKCE), and HMAC-signed
  requests (Binance and Coinbase presets).
- Janus runs the OAuth token dance for you: fetches, caches and renews tokens before they expire.
- Secrets live only in OpenBao. PostgreSQL holds metadata, never plaintext secrets, and no API
  response ever returns one.
- Expiry tracking: a notice 30 days ahead, a warning 7 days ahead, sent to the key's owner by
  console notification and optional email.

**Traffic handling**
- HTTP caching that follows `Cache-Control`, `ETag` and `Vary`, plus request coalescing and
  stale-if-error.
- Per-API rate limits, `Retry-After` handling, retries with backoff for idempotent calls.
- XML, form and text responses converted to JSON when asked, and GraphQL support (persisted
  queries, batching, subscriptions over SSE and WebSocket).
- Response headers (`X-Janus-Cache`, `X-Janus-Upstream-Attempts`, ...) report what Janus did.

**Security by default**
- SSRF protection: private, loopback and link-local addresses are refused, and the address is
  checked again at connect time, which closes the DNS-rebinding window. Redirects are never
  followed.
- Credential echoes scrubbed from responses; auth headers and cookies stripped both ways.
- Brute-force throttling, per-client rate limits, timing-safe key checks, BCrypt-hashed keys.
- A full audit log, with retention that cleans up after itself.
- Written threat model in [SECURITY.md](SECURITY.md).

**For teams, and for AI assistants**
- A web console embedded in the binary, with copy-paste client docs (cURL, PHP, JS, Python, Java)
  generated from your own deployment.
- Delegated access: let a colleague view, edit or manage your workspace at a level you choose.
- A built-in **MCP server**: Claude or any MCP client can register APIs, services and grants for
  you. It never sees a secret. A credential is *requested*, and you type its value in the console;
  a service fetches its own key with the OAuth device flow.
- `JANUS.md`: a generated file you drop into a repository so coding agents know how to call
  your APIs through the gateway.

**Small and fast**
- One Rust binary, about **18 MB of RAM idle**, starting in **under a second**.
- About **12k proxied req/s** with a p99 under 10 ms on 2 CPUs, against ~1.3k for the former
  Java version ([methodology](docs/performance.md)).

## Quick start

You need Docker with Compose.

```bash
git clone https://github.com/KisukeSaama/janus.git
cd janus
cp .env.example .env        # then replace every "replace-with..." value
docker compose -f compose.dev.yml up --build
```

The first build takes a few minutes. Then open **http://localhost:5173** and sign in as `kisuke`
with the `JANUS_ADMIN_PASSWORD` from your `.env`.

In the console, **Connect a service** creates an API, its credential, a service and the grant
in one pass. Then call it:

```bash
curl -H 'X-Janus-Application-Id: <service-id>' \
     -H 'X-Janus-Api-Key: <key shown once>' \
     http://localhost:8080/gateway/<api-slug>/<any-path>
```

For browsers, mobile apps or SDKs, exchange the key for a short-lived token with standard OAuth 2.0
`client_credentials`:

```bash
curl -X POST http://localhost:8080/oauth/token \
  -d grant_type=client_credentials -d client_id=<service-id> -d client_secret=<key>
# {"access_token":"jnt_…","token_type":"Bearer","expires_in":900,"refresh_token":"jnr_…"}

curl -H 'Authorization: Bearer jnt_…' http://localhost:8080/gateway/<api-slug>/<any-path>
```

### Connect an AI assistant

```bash
claude mcp add --transport http janus https://janus.example.com/mcp
```

The assistant signs in through OAuth 2.1 and acts as you, with your role. Your changes and its
changes appear in the audit log as `via MCP`.
[What it can and cannot do](docs/mcp.md).

## Deploying to production

Two supported paths:

- **Behind your own reverse proxy (Traefik, Caddy, ...)**: see `deploy/compose.yml` and the
  [deployment guide](docs/deployment.md#gitlab-cicd-traefik). OpenBao is initialized and auto-unsealed by
  `deploy/openbao/bootstrap.sh`, so it needs no manual step.
- **Standalone**: `compose.prod.yml` ships nginx terminating TLS, with secrets read from files.
  See [Standalone deployment](docs/deployment.md#standalone-with-nginx-composeprodyml).

Running it at home? `JANUS_PROFILES=lab` sets sensible household defaults, such as letting you
register APIs on your LAN (Jellyfin, Home Assistant, ...). Every setting is documented in
[configuration.md](docs/configuration.md).

## FAQ

<details>
<summary><b>Why not just put the keys in environment variables or a secrets manager?</b></summary>

A secrets manager stores the key safely, then hands it to the service, and from there the key sits
in that process's memory, its logs and its crash dumps. Janus keeps it one step further away: the
service never receives it at all. It also lets you limit *what* a service does with the key
(which API, which paths, which methods), which a secrets manager cannot.
</details>

<details>
<summary><b>How is this different from Kong, Tyk or another API gateway?</b></summary>

Those gateways protect **your** APIs from incoming traffic. Janus sits on the other side: it
protects **your credentials** on outgoing calls to other people's APIs. It is closer to an egress
proxy with a vault built in. The two kinds can run side by side.
</details>

<details>
<summary><b>Does it add latency?</b></summary>

Very little. Key checks are cached in memory, secrets are cached briefly (60 s by default, wiped on
eviction), and audit records are written in batches off the request path. A cache hit is often
faster than calling the upstream directly.
</details>

<details>
<summary><b>What happens if a service key leaks?</b></summary>

The attacker can call only the APIs granted to that service, within its path and method limits,
and every call is audited. Rotate or disable the service in the console: the old key stops
working on the next request, and so do its bearer tokens.
</details>

<details>
<summary><b>Can I run several replicas?</b></summary>

Not yet. Caches, throttles and token stores are per instance, which is what makes revocation
instant. Running several replicas needs a shared store first; the
[limitations](docs/deployment.md#known-limitations) list exactly which parts.
One instance handles well over 10k req/s, which in practice is limited by your upstreams' rate
limits long before.
</details>

<details>
<summary><b>Does it support SSO for the console?</b></summary>

Not yet. Console accounts are local, with roles and delegated access. OIDC/SAML is on the roadmap.
</details>

<details>
<summary><b>I'm coming from the Java version. Do I need to migrate anything?</b></summary>

No. The Rust service keeps the same HTTP contract and reads the same database; the schema history
stays Flyway-compatible. Deploy the new image and you are done.
</details>

## Documentation

| Document | What's in it |
|---|---|
| [docs/](docs/README.md) | Guides: calling APIs, MCP, gateway behaviour, configuration, deployment, development |
| [SECURITY.md](SECURITY.md) | Threat model, what is defended and what is not, review findings |
| [backend/ARCHITECTURE.md](backend/ARCHITECTURE.md) | Crates, request pipeline, building and testing the backend |
| [DESIGN.md](DESIGN.md) | Console design system and screen map |
| `/docs` in the console | Caller-side docs generated from your own deployment |

## Roadmap

- [ ] OIDC/SAML sign-in for the console
- [ ] OpenBao AppRole or workload identity, with automatic token renewal
- [ ] Shared state (Redis or a bus), for running several replicas
- [ ] Structured log export to a SIEM
- [ ] Integration tests against a real OpenBao

## Contributing

Issues and merge requests are welcome. Before you open one:

```bash
backend/scripts/test-db.sh start
backend/scripts/cargo.sh fmt --all -- --check
backend/scripts/cargo.sh clippy --workspace --all-targets -- -D warnings
backend/scripts/cargo.sh test --workspace
backend/scripts/test-db.sh stop
cd frontend && bun install --frozen-lockfile && bun run lint && bun run test && bun run build
```

`cargo.sh` runs the Rust toolchain in a container, so the backend needs nothing installed but
Docker. The console's line needs [Bun](https://bun.sh) 1.5, or run it in a container:
`docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$PWD/frontend":/w -w /w oven/bun:1.5.0-alpine sh -c '…'`.
Schema changes go in a new `backend/migrations/V<n>__<name>.sql`; never edit one that has been
applied. Details are in [development.md](docs/development.md).

**Found a vulnerability?** Please do not open a public issue. Report it privately to the
maintainers; [SECURITY.md](SECURITY.md) describes the threat model.

## License

No license has been chosen yet. Until one is, all rights are reserved by the authors.
