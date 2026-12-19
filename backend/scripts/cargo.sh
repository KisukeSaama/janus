#!/usr/bin/env bash
# Runs cargo inside rust:1.99-bookworm, so no toolchain is needed on the host.
#
#   backend/scripts/cargo.sh check
#   backend/scripts/cargo.sh clippy --all-targets -- -D warnings
#   backend/scripts/cargo.sh test
#
# The repository is mounted at /work (the crate embeds ../src/main/resources/db/migration and
# ../frontend/dist), the registry lives in the named volume janus-cargo-registry, and target/ stays
# in backend/target. When the throwaway database from test-db.sh is running, the container joins its
# network and JANUS_TEST_DATABASE_URL is set automatically (an explicit value wins).
#
# Extra docker arguments (published ports, -e for the binary): JANUS_CARGO_DOCKER_ARGS="-p 18080:8080".
# Never more than 4 build jobs: the host also runs GitLab and is short on RAM.
#
# Builds from several worktrees share the machine through three host-wide slots (flock on
# $JANUS_BUILD_SLOTS_DIR/janus-build-slot-{1,2,3}.lock, default /tmp/claude-1000): a fourth build waits.
# Dependency crates are cached by sccache in the registry volume, so every worktree reuses what any
# worktree compiled. JANUS_SCCACHE=0 turns it off.
set -euo pipefail

IMAGE="rust:1.99-bookworm"
VOLUME="janus-cargo-registry"
NETWORK="janus-test-net"
DB_CONTAINER="janus-test-db"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
UID_GID="$(id -u):$(id -g)"

# The volume is created root-owned; hand it to the calling user once so cargo can write to it.
docker volume inspect "$VOLUME" >/dev/null 2>&1 || docker volume create "$VOLUME" >/dev/null
owner="$(docker run --rm -v "$VOLUME":/r "$IMAGE" stat -c '%u:%g' /r)"
if [ "$owner" != "$UID_GID" ]; then
  docker run --rm -v "$VOLUME":/r "$IMAGE" chown -R "$UID_GID" /r
fi

# One of three host-wide build slots, held until the container exits (exec keeps the descriptor).
SLOTS_DIR="${JANUS_BUILD_SLOTS_DIR:-/tmp/claude-1000}"
mkdir -p "$SLOTS_DIR"
waited=0
while :; do
  for i in 1 2 3; do
    exec {slot_fd}>"$SLOTS_DIR/janus-build-slot-$i.lock"
    if flock -n "$slot_fd"; then break 2; fi
    exec {slot_fd}>&-
  done
  if [ "$waited" -eq 0 ]; then echo "cargo.sh: all 3 build slots are busy, waiting..." >&2; waited=1; fi
  sleep 2
done
[ "$waited" -eq 1 ] && echo "cargo.sh: got a build slot" >&2

TOOLS=/usr/local/cargo/registry/.janus
SCCACHE_VERSION="0.21.0"
args=(--rm -i
  --user "$UID_GID"
  -v "$REPO":/work
  -v "$VOLUME":/usr/local/cargo/registry
  -w /work/backend
  -e HOME=/tmp
  -e CARGO_HOME=/tmp/cargo-home
  -e CARGO_TARGET_DIR=/work/backend/target
  -e CARGO_BUILD_JOBS=4
  -e "JANUS_TOOLS=$TOOLS"
  -e CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-auto}"
  -e RUST_BACKTRACE="${RUST_BACKTRACE:-0}")
[ -t 0 ] && args+=(-t)

if docker ps --format '{{.Names}}' | grep -qx "$DB_CONTAINER"; then
  args+=(--network "$NETWORK")
  args+=(-e "JANUS_TEST_DATABASE_URL=${JANUS_TEST_DATABASE_URL:-postgres://janus:janus@$DB_CONTAINER:5432/janus}")
elif [ -n "${JANUS_TEST_DATABASE_URL:-}" ]; then
  args+=(-e "JANUS_TEST_DATABASE_URL=$JANUS_TEST_DATABASE_URL")
fi

if [ "${JANUS_SCCACHE:-1}" != "0" ]; then
  args+=(-e "JANUS_SCCACHE_BIN=$TOOLS/bin/sccache" -e "SCCACHE_DIR=$TOOLS/sccache" -e SCCACHE_CACHE_SIZE=6G
    -e SCCACHE_IDLE_TIMEOUT=0 -e "SCCACHE_VERSION=$SCCACHE_VERSION")
fi

# shellcheck disable=SC2206
[ -n "${JANUS_CARGO_DOCKER_ARGS:-}" ] && args+=(${JANUS_CARGO_DOCKER_ARGS})

# CARGO_HOME must be writable by the calling user, while the registry stays the shared volume.
# sccache (official static musl build) is fetched once into the volume; if that fails the build runs
# without it rather than not at all.
exec docker run "${args[@]}" "$IMAGE" sh -c '
  mkdir -p "$CARGO_HOME" && ln -sfn /usr/local/cargo/registry "$CARGO_HOME/registry"
  if [ -n "${JANUS_SCCACHE_BIN:-}" ]; then
    if [ ! -x "$JANUS_SCCACHE_BIN" ]; then
      dir=$(dirname "$JANUS_SCCACHE_BIN"); mkdir -p "$dir"
      name="sccache-v$SCCACHE_VERSION-x86_64-unknown-linux-musl"
      curl -fsSL "https://github.com/mozilla/sccache/releases/download/v$SCCACHE_VERSION/$name.tar.gz" \
        | tar -xz -C "$dir" --strip-components=1 "$name/sccache" 2>/dev/null || rm -f "$JANUS_SCCACHE_BIN"
    fi
    if [ -x "$JANUS_SCCACHE_BIN" ]; then export RUSTC_WRAPPER="$JANUS_SCCACHE_BIN"
    else echo "cargo.sh: sccache unavailable, building without it" >&2; fi
  fi
  # The image has no clippy or rustfmt. Their official components for this exact toolchain are
  # fetched once into the volume; cargo finds them in $CARGO_HOME/bin before the rustup proxies.
  case "${1:-}" in clippy|fmt)
    ver=$(rustc -V | cut -d" " -f2); host=x86_64-unknown-linux-gnu
    comp=$([ "$1" = clippy ] && echo clippy || echo rustfmt)
    dir="$JANUS_TOOLS/rust-$ver/$comp"
    if [ ! -d "$dir" ]; then
      mkdir -p "$dir.tmp" && curl -fsSL "https://static.rust-lang.org/dist/$comp-$ver-$host.tar.xz" \
        | tar -xJ -C "$dir.tmp" --strip-components=3 --wildcards "$comp-$ver-$host/$comp-preview/bin/*" \
        && mv "$dir.tmp" "$dir" || { rm -rf "$dir.tmp"; echo "cargo.sh: could not fetch $comp" >&2; exit 1; }
    fi
    mkdir -p "$CARGO_HOME/bin" && ln -sf "$dir"/* "$CARGO_HOME/bin/"
    export LD_LIBRARY_PATH="$(rustc --print sysroot)/lib";;
  esac
  exec cargo "$@"' cargo "$@"
