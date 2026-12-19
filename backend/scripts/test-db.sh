#!/usr/bin/env bash
# A throwaway PostgreSQL for the integration tests.
#
#   backend/scripts/test-db.sh start   # starts janus-test-db on the janus-test-net network
#   backend/scripts/cargo.sh test      # picks it up automatically
#   backend/scripts/test-db.sh stop    # removes the container and the network
#
# Data lives in the container only (tmpfs): stopping it throws everything away. Tests that need a
# database read JANUS_TEST_DATABASE_URL and skip cleanly when it is unset; each creates its own
# database inside this server, so they can run in parallel.
set -euo pipefail

NETWORK="janus-test-net"
CONTAINER="janus-test-db"
IMAGE="postgres:17-alpine"

case "${1:-}" in
  start)
    docker network inspect "$NETWORK" >/dev/null 2>&1 || docker network create "$NETWORK" >/dev/null
    if ! docker ps -a --format '{{.Names}}' | grep -qx "$CONTAINER"; then
      docker run -d --rm --name "$CONTAINER" --network "$NETWORK" \
        --tmpfs /var/lib/postgresql/data \
        -e POSTGRES_USER=janus -e POSTGRES_PASSWORD=janus -e POSTGRES_DB=janus \
        "$IMAGE" >/dev/null
    fi
    for _ in $(seq 1 60); do
      if docker exec "$CONTAINER" pg_isready -U janus -d janus >/dev/null 2>&1; then
        echo "postgres://janus:janus@$CONTAINER:5432/janus"
        exit 0
      fi
      sleep 1
    done
    echo "PostgreSQL did not become ready" >&2
    exit 1
    ;;
  stop)
    docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    ;;
  *)
    echo "usage: $0 start|stop" >&2
    exit 2
    ;;
esac
