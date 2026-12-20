# Janus documentation

Janus is one Rust binary, `janus` (axum on tokio, sqlx for PostgreSQL), with a React console built
into it and served by it. PostgreSQL holds identities, APIs, grants and the audit log; it never holds
a plaintext external secret, which lives only in OpenBao.

It is a modular monolith: each module is a crate under `backend/crates/` that depends only on the
shared core. Inside a module the HTTP handler decides nothing, the service owns the transaction and
the audit record, and the records enforce their own invariants. Requests are tasks on an
asynchronous runtime: a proxied call spends most of its life waiting on someone else's API, and that
wait costs a few kilobytes of task state rather than a thread.

## Guides

| Guide | Read it to |
|---|---|
| [clients.md](clients.md) | register a service, call the gateway, choose how Janus authenticates to the upstream (OAuth, HMAC, account connections) |
| [mcp.md](mcp.md) | connect an AI assistant over MCP, and give coding agents a `JANUS.md` |
| [gateway.md](gateway.md) | understand caching, rate limits, retries, JSON conversion, GraphQL, error codes, metrics and audit |
| [configuration.md](configuration.md) | look up an environment variable, or set up key expiry notices |
| [deployment.md](deployment.md) | deploy with the GitLab pipeline or standalone, and know the current limitations |
| [security-boundaries.md](security-boundaries.md) | see what Janus enforces on each request |
| [performance.md](performance.md) | see the benchmark against the former Java version |
| [development.md](development.md) | run Janus locally, find your way in the repository, run the checks |

Elsewhere in the repository:

- [SECURITY.md](../SECURITY.md): threat model and review findings
- [backend/ARCHITECTURE.md](../backend/ARCHITECTURE.md): crates, request pipeline, build commands
- [DESIGN.md](../DESIGN.md) and [frontend/REDESIGN.md](../frontend/REDESIGN.md): the console's
  design system and the rules every screen follows
- [PRODUCT.md](../PRODUCT.md): who the console is for and its design principles
