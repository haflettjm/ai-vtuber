#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="target/release/console"
GATEWAY_PORT="${NOVA_CONSOLE_PORT:-8767}"
BACKEND_URL="${NOVA_BACKEND_URL:-http://127.0.0.1:8766}"
STUDIO_URL="http://127.0.0.1:${GATEWAY_PORT}/studio/"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
if [[ -z "${WAYLAND_DISPLAY:-}" ]]; then
  for sock in "$XDG_RUNTIME_DIR"/wayland-*; do
    if [[ -S "$sock" ]]; then
      export WAYLAND_DISPLAY="$(basename "$sock")"
      break
    fi
  done
fi

if [[ ! -x "$BIN" ]]; then
  echo "Building $BIN..."
  cargo build --release --locked --bin console
fi

if [[ "$#" -gt 0 ]]; then
  exec "$BIN" "$@"
fi

if ! curl -fsS "http://127.0.0.1:${GATEWAY_PORT}/__desktop/status" >/dev/null 2>&1; then
  nohup "$BIN" --gateway-only --url "$BACKEND_URL" --listen-port "$GATEWAY_PORT" >/tmp/nova-console-gateway.log 2>&1 &
  for _ in $(seq 1 30); do
    if curl -fsS "http://127.0.0.1:${GATEWAY_PORT}/__desktop/status" >/dev/null 2>&1; then
      break
    fi
    sleep 0.1
  done
fi

PROFILE="data/studio-desktop-profile"
mkdir -p "$PROFILE"
for browser in chromium-browser chromium google-chrome; do
  if command -v "$browser" >/dev/null 2>&1; then
    exec "$browser" \
      "--app=${STUDIO_URL}" \
      "--class=nova-studio" \
      "--user-data-dir=${PROFILE}" \
      "--window-size=1440,900" \
      "--no-first-run" \
      "--no-default-browser-check" \
      "--disable-backgrounding-occluded-windows" \
      "--disable-renderer-backgrounding" \
      "--disable-background-timer-throttling"
  fi
done

exec "$BIN" --url "$BACKEND_URL" --listen-port "$GATEWAY_PORT"
