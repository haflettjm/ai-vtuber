#!/usr/bin/env bash
# Hot-swap Nova's ElevenLabs [voice] voice_id in config.toml while listen is running.
# Usage: scripts/swap-voice.sh [emma|chloe|sakura|nya|swavkey|nova|next|status|list|<voice_id>)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CFG="$ROOT/config.toml"

EMMA_ID="khRJR4biCazcMtaSblGC"
CHLOE_ID="1RgOAZT1cscKjTFOVVW6"
SAKURA_ID="Mre81FT5WrNgC4rax2Lu"
NYA_ID="himC1tMkC8kwMzzibjH2"
SWAVKEY_ID="S29Yy3PosGjTwEfhnQXd"
NOVA_ID="ramSMydsPZbTWLt5NKXy"

current_id() {
    awk '
        /^\[/ { in_voice = ($0 ~ /^\[voice\]/) }
        in_voice && /^[[:space:]]*voice_id[[:space:]]*=/ {
            if (match($0, /"[^"]+"/)) {
                print substr($0, RSTART + 1, RLENGTH - 2)
                exit
            }
        }
    ' "$CFG"
}

label_for() {
    case "$1" in
        "$EMMA_ID") echo "emma (Emma - Natural UGC Storyteller)" ;;
        "$CHLOE_ID") echo "chloe (Chloe - Bright, Relatable)" ;;
        "$SAKURA_ID") echo "sakura (Sakura - Clear, Warm, Japanese, narrator)" ;;
        "$NYA_ID") echo "nya (Nya - Warm, Smooth)" ;;
        "$SWAVKEY_ID") echo "swavkey (Swavkey - cloned, session-04 input)" ;;
        "$NOVA_ID") echo "nova (Nova - bare clone)" ;;
        *) echo "custom" ;;
    esac
}

set_id() {
    local target="$1"
    if [[ "$target" =~ [[:space:]\"\'\\] ]] || [ -z "$target" ]; then
        echo "invalid voice_id: $target" >&2
        exit 2
    fi
    local tmp
    tmp="$(mktemp "$ROOT/.swap-voice.XXXXXX")"
    trap 'rm -f "$tmp"' EXIT
    awk -v new_id="$target" '
        /^\[/ { in_voice = ($0 ~ /^\[voice\]/) }
        in_voice && !done && /^[[:space:]]*voice_id[[:space:]]*=/ {
            sub(/"[^"]*"/, "\"" new_id "\"")
            done = 1
        }
        { print }
        END { if (!done) exit 1 }
    ' "$CFG" >"$tmp"
    mv "$tmp" "$CFG"
    trap - EXIT
    echo "voice_id -> $target ($(label_for "$target"))"
}

cmd_list() {
    local cur
    cur="$(current_id)"
    for entry in \
        "emma:$EMMA_ID:Emma - Natural UGC Storyteller" \
        "chloe:$CHLOE_ID:Chloe - Bright, Relatable" \
        "sakura:$SAKURA_ID:Sakura - Clear, Warm, Japanese, narrator" \
        "nya:$NYA_ID:Nya - Warm, Smooth" \
        "swavkey:$SWAVKEY_ID:Swavkey - cloned, session-04 input" \
        "nova:$NOVA_ID:Nova - bare clone"
    do
        IFS=':' read -r key id desc <<<"$entry"
        if [ "$cur" = "$id" ]; then
            printf '* %-7s %s (%s)\n' "$key" "$id" "$desc"
        else
            printf '  %-7s %s (%s)\n' "$key" "$id" "$desc"
        fi
    done
}

cur="$(current_id)"
arg="${1:-next}"

case "$arg" in
    status)
        echo "voice_id = $cur ($(label_for "$cur"))"
        ;;
    list)
        cmd_list
        ;;
    emma)
        set_id "$EMMA_ID"
        ;;
    chloe)
        set_id "$CHLOE_ID"
        ;;
    sakura)
        set_id "$SAKURA_ID"
        ;;
    nya)
        set_id "$NYA_ID"
        ;;
    swavkey)
        set_id "$SWAVKEY_ID"
        ;;
    nova)
        set_id "$NOVA_ID"
        ;;
    next | toggle)
        case "$cur" in
            "$EMMA_ID") set_id "$CHLOE_ID" ;;
            "$CHLOE_ID") set_id "$SAKURA_ID" ;;
            "$SAKURA_ID") set_id "$NYA_ID" ;;
            "$NYA_ID") set_id "$SWAVKEY_ID" ;;
            "$SWAVKEY_ID") set_id "$NOVA_ID" ;;
            "$NOVA_ID") set_id "$EMMA_ID" ;;
            *) set_id "$EMMA_ID" ;;
        esac
        ;;
    *)
        set_id "$arg"
        ;;
esac
