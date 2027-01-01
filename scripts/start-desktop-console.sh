#!/usr/bin/env bash
set -euo pipefail

BIN="target/release/console"
if [[ ! -x "$BIN" ]]; then
  echo "Building $BIN..."
  cargo build --release --locked --bin console
fi

exec "$BIN" "$@"
