#!/usr/bin/env bash
# Starts the local brain: llama-server with Qwen4-35B-A3B-Uncensored Q4_K_M on 127.0.0.1:8080.
#
#   scripts/start-local-brain.sh chat     # default: most experts on the GPU (fast)
#   scripts/start-local-brain.sh vr       # all experts in RAM, small VRAM footprint (alias: gaming)
#   scripts/start-local-brain.sh status
#   scripts/start-local-brain.sh stop
#
# Numbers measured on the RX 9070 XT (see docs/PERFORMANCE.md): chat about 13 GB VRAM total at
# 32 tok/s, vr about 5 GB total at 27 to 28 tok/s (both measured at 16k context).
# Context is 262144 split over 2 slots = 128k per slot, which needs a q8_0 KV cache to fit:
# about 15.4 GB VRAM total in chat mode, 31 tok/s generation, ~1000 tok/s prompt processing.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -f "$ROOT/.env" ]; then
    set -a
    # shellcheck disable=SC1091
    . "$ROOT/.env"
    set +a
fi

BIN="${LLAMA_SERVER_BIN:-$HOME/llama.cpp/build/bin/llama-server}"
MODEL="${NOVA_BRAIN_MODEL:-$HOME/models/Qwen4-35B-A3B-Uncensored.Q4_K_M.gguf}"
DIR="$ROOT/data/tmp"
PID_FILE="$DIR/llama-server.pid"
LOG_FILE="$DIR/llama-server.log"
PORT=8080

running_pid() {
    [ -f "$PID_FILE" ] || return 1
    local pid
    pid="$(cat "$PID_FILE")"
    [ -r "/proc/$pid/comm" ] && [ "$(cat "/proc/$pid/comm")" = "llama-server" ] && echo "$pid"
}

port_owner() {
    ss -ltnp 2>/dev/null | grep -E "127\.0\.0\.1:$PORT |0\.0\.0\.0:$PORT |\*:$PORT " || true
}

cmd_status() {
    if pid="$(running_pid)"; then
        echo "running: pid $pid (ours)"
    else
        echo "not running (no live pid from this script)"
    fi
    local other
    other="$(port_owner)"
    [ -n "$other" ] && echo "port $PORT is in use: $other"
    curl -fsS --max-time 2 "http://127.0.0.1:$PORT/health" 2>/dev/null && echo || echo "health: no answer"
}

cmd_stop() {
    if pid="$(running_pid)"; then
        kill "$pid"
        echo "stopped pid $pid"
        rm -f "$PID_FILE"
    else
        echo "nothing of ours to stop"
    fi
}

cmd_start() {
    local mode="$1" moe cache
    case "$mode" in
        chat) moe=24; cache="-ctk q8_0 -ctv q8_0" ;;
        vr | gaming) moe=99; cache="-ctk q8_0 -ctv q8_0" ;;
        *) echo "unknown mode: $mode" >&2; exit 2 ;;
    esac
    [ -x "$BIN" ] || { echo "missing $BIN" >&2; exit 1; }
    [ -f "$MODEL" ] || { echo "missing $MODEL" >&2; exit 1; }
    if pid="$(running_pid)"; then
        echo "already running as pid $pid (run stop first to change mode)"
        exit 0
    fi
    if [ -n "$(port_owner)" ]; then
        echo "port $PORT is already in use by something else (maybe the old llama-server.service):" >&2
        port_owner >&2
        exit 1
    fi
    mkdir -p "$DIR"
    chmod 700 "$DIR"
    # shellcheck disable=SC2086
    HSA_ENABLE_SDMA=1 setsid "$BIN" -m "$MODEL" --alias qwen4-35b-a3b-uncensored \
        --host 127.0.0.1 --port "$PORT" -ngl 99 --n-cpu-moe "$moe" -np 2 -c 262144 -fa on --jinja $cache \
        >"$LOG_FILE" 2>&1 &
    echo $! >"$PID_FILE"
    echo "started pid $(cat "$PID_FILE") in $mode mode (n-cpu-moe $moe); log: $LOG_FILE"
    echo "wait for: curl http://127.0.0.1:$PORT/health"
}

case "${1:-chat}" in
    status) cmd_status ;;
    stop) cmd_stop ;;
    chat | vr | gaming) cmd_start "${1:-chat}" ;;
    *) echo "usage: $0 [chat|vr|gaming|status|stop]" >&2; exit 2 ;;
esac
