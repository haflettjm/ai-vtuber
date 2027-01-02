#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="target/release/console"
if [[ ! -x "$BIN" ]]; then
  echo "Building $BIN..."
  cargo build --release --locked --bin console
fi

exec "$BIN" "$@"
