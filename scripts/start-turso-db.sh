#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NAME="nova-turso"
IMAGE="${NOVA_TURSO_IMAGE:-ghcr.io/tursodatabase/libsql-server:latest}"
TURSO_PORT="${NOVA_TURSO_PORT:-8780}"
DATA_DIR="$ROOT/container-data/turso-db"
CMD="${1:-start}"

case "$CMD" in
  start)
    mkdir -p "$DATA_DIR"
    podman run -d \
      --name "$NAME" \
      --replace \
      --userns=keep-id \
      -p "127.0.0.1:${TURSO_PORT}:8080" \
      -v "$DATA_DIR:/var/lib/sqld" \
      -e SQLD_NODE=primary \
      "$IMAGE"
    for _ in $(seq 1 30); do
      if curl -fsS "http://127.0.0.1:${TURSO_PORT}/health" >/dev/null 2>&1; then
        echo "nova-turso ready at http://127.0.0.1:${TURSO_PORT}"
        exit 0
      fi
      sleep 0.5
    done
    echo "nova-turso did not become healthy on http://127.0.0.1:${TURSO_PORT}/health" >&2
    podman logs --tail 40 "$NAME" >&2 || true
    exit 1
    ;;
  stop)
    podman stop "$NAME" >/dev/null 2>&1 || true
    podman rm "$NAME" >/dev/null 2>&1 || true
    echo "nova-turso stopped"
    ;;
  status)
    podman ps --filter "name=^${NAME}$" --format "table {{.Names}}\t{{.Status}}\t{{.Ports}}"
    curl -fsS "http://127.0.0.1:${TURSO_PORT}/health" && echo "" || echo "health: unreachable"
    ;;
  *)
    echo "usage: $0 [start|stop|status]" >&2
    exit 2
    ;;
esac
