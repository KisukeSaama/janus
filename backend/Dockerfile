# One image for all of Janus: the administration API, the gateway, OAuth/MCP and the console. The
# console is built here and embedded in the binary, which serves it the way frontend/nginx.conf did,
# so there is no nginx container any more.
#
# Build context is the repository root:  docker build -f backend/Dockerfile .
# The binary embeds three things from outside backend/ at compile time: the console
# (frontend/dist), the Flyway migrations (src/main/resources/db/migration) and the MCP tool
# catalogue (src/main/resources/mcp). The Java tree stays the single source of the last two.

FROM node:24-alpine AS console
WORKDIR /app
COPY frontend/package*.json ./
RUN --mount=type=cache,id=janus-npm,target=/root/.npm \
    npm ci --no-audit --no-fund
COPY frontend/ .
RUN npm run build

FROM rust:1.99-bookworm AS server
# The host also runs GitLab and RAM is what it is short of: the same ceiling as scripts/cargo.sh.
ARG CARGO_BUILD_JOBS=4
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} CARGO_TERM_COLOR=never
WORKDIR /work/backend
COPY src/main/resources/db/migration /work/src/main/resources/db/migration
COPY src/main/resources/mcp /work/src/main/resources/mcp
COPY backend/ /work/backend/
COPY --from=console /app/dist /work/frontend/dist
# Dependencies are cached by the target directory living in a BuildKit cache mount rather than by
# a cargo-chef or stub-crate layer. Builds share the host's daemon (CI included), so the mount
# survives from one pipeline to the next, and only what changed is recompiled; a dependency layer
# on top would only store the same gigabyte a second time. BuildKit's GC (20 GB on this host)
# bounds the mounts like every other cache entry.
#
# Every workspace source is touched first. Cargo decides what to rebuild from mtimes, and the
# console and migration embeds do not notice a new file on their own (ARCHITECTURE.md): without
# this, a cached target could ship yesterday's console. Only the workspace crates pay for it.
#
# The binary is copied out in the same step, because the mount is gone once it ends.
RUN --mount=type=cache,id=janus-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=janus-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=janus-release-target,target=/work/backend/target,sharing=locked \
    find crates -name '*.rs' -exec touch {} + \
 && cargo build --release --locked -p janus-server --bin janus \
 && install -D -m 0755 target/release/janus /out/janus

# glibc, libgcc and CA certificates, and nothing else: no shell, no package manager. Debian 12
# matches the bookworm toolchain the binary was linked against.
FROM gcr.io/distroless/cc-debian12
COPY --from=server /out/janus /usr/local/bin/janus
# The same uid as the Java image, so the secret files the deploy job hands to 10001 stay readable.
# Nothing is written outside /tmp, so a read-only root filesystem works as it is.
USER 10001:10001
EXPOSE 8080
# No shell to run a probe in: the binary checks itself (`janus healthcheck` asks
# /actuator/health, which also checks the database).
HEALTHCHECK --interval=15s --timeout=5s --start-period=30s --retries=4 \
  CMD ["/usr/local/bin/janus", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/janus"]
