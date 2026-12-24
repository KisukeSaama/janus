# Development

Requirements: Docker with Compose, which is all the Compose stack below needs. Running the console's checks or its Vite server outside a container also needs [Bun](https://bun.sh) 1.5 (`frontend/bunfig.toml` makes every script and tool run on it, even where Node is installed). Copy `.env.example` to `.env` and replace every placeholder with a long random value. The `.env` file is ignored by Git.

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

The `janus` service there is the release image, so `up --build` takes a few minutes the first time. For a faster loop, build and run the binary with `backend/scripts/cargo.sh`, which runs cargo inside `rust:1.99-bookworm` so no toolchain is needed on the host, and point the Vite server (`cd frontend && bun install && bun run dev`) at it. `backend/ARCHITECTURE.md` has the exact commands, including a throwaway database (`backend/scripts/test-db.sh`).

```bash
backend/scripts/cargo.sh check
backend/scripts/cargo.sh run     # needs JANUS_DATABASE_URL and JANUS_ADMIN_PASSWORD, see ARCHITECTURE.md
```

Always build through `cargo.sh`: it caps the build at four jobs, shares one registry and compiler cache across every checkout, and keeps `target/` in `backend/target`. The machine this runs on also hosts GitLab, and RAM is what it is short of.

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

## Running the checks

```bash
backend/scripts/test-db.sh start            # throwaway PostgreSQL, data in tmpfs
backend/scripts/cargo.sh fmt --all -- --check
backend/scripts/cargo.sh clippy --workspace --all-targets -- -D warnings
backend/scripts/cargo.sh test --workspace   # picks the test database up automatically
backend/scripts/test-db.sh stop
cd frontend && bun install --frozen-lockfile && bun run lint && bun run test && bun run build
docker build -f backend/Dockerfile .        # the image, from the repository root
```

Tests that need a database create and drop their own inside the throwaway server, so they run in parallel; without it they skip, which is why CI sets `JANUS_TEST_DATABASE_URL` rather than leaving it to chance. `backend/scripts/clean.sh` gives the disk back when you are done.

The schema is changed only by the SQL files in `backend/migrations`, which the binary embeds and applies at startup under an advisory lock, recording each in Flyway's own `flyway_schema_history` with Flyway's checksum — a database the Java service migrated is picked up as it is, and one migrated here could be handed back to Flyway. Nothing else issues DDL. Add a new `V<n>__<words>.sql`; never edit one that was applied, which a unit test pinning their checksums enforces.
