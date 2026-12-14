#!/usr/bin/env bash
# Echo cancellation for Nova via PipeWire's echo-cancel module (pipewire-pulse compat).
# Usage: scripts/setup-aec.sh [status|load|unload]
set -euo pipefail

SRC=nova_aec_source
SNK=nova_aec_sink
MODULE_SO=/usr/lib64/pipewire-0.3/libpipewire-module-echo-cancel.so

has_source() { pactl list short sources | cut -f2 | grep -qx "$SRC"; }
has_sink() { pactl list short sinks | cut -f2 | grep -qx "$SNK"; }
# Module ids whose arguments name our source, so we never touch anyone else's echo-cancel.
our_modules() { pactl list short modules | awk -F'\t' -v s="source_name=$SRC" '$2=="module-echo-cancel" && index($3,s){print $1}'; }

status() {
  [ -e "$MODULE_SO" ] && echo "echo-cancel module file: present" || echo "echo-cancel module file: MISSING ($MODULE_SO)"
  has_source && echo "$SRC: present" || echo "$SRC: absent"
  has_sink && echo "$SNK: present" || echo "$SNK: absent"
  echo "default source: $(pactl get-default-source)"
  echo "default sink:   $(pactl get-default-sink)"
  echo
  echo "Put this in config.toml:"
  echo "  [audio]"
  echo "  device = \"$SRC\"   # pw-record --target <node name>"
  echo "  [voice]"
  echo "  sink = \"$SNK\"     # pw-play --target <node name>"
  echo
  echo "Reminder: the canceller only removes sound that was played to $SNK, so Nova's"
  echo "speech must go there (the [voice] sink above) to give it a reference signal."
}

load() {
  if [ -n "$(our_modules)" ]; then echo "already loaded"; return; fi
  [ -e "$MODULE_SO" ] || { echo "missing $MODULE_SO" >&2; exit 1; }
  pactl load-module module-echo-cancel aec_method=webrtc use_master_format=1 \
    source_name="$SRC" sink_name="$SNK" \
    source_properties="device.description=Nova-AEC-Mic" \
    sink_properties="device.description=Nova-AEC-Speaker" >/dev/null
  echo "loaded"
}

unload() {
  local ids; ids=$(our_modules)
  [ -n "$ids" ] || { echo "nothing to unload"; return; }
  for id in $ids; do pactl unload-module "$id"; done
  echo "unloaded"
}

case "${1:-status}" in
  status) status ;;
  load) load; status ;;
  unload) unload ;;
  *) echo "usage: $0 [status|load|unload]" >&2; exit 2 ;;
esac
