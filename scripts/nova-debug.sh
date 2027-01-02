#!/usr/bin/env bash
set -euo pipefail

URL="${NOVA_URL:-http://127.0.0.1:8766}"
if [[ "${1:-}" == "--json" ]]; then
  exec curl -fsS "${URL}/debug/bundle"
fi

python3 - "$URL" <<'PY'
import json, sys, urllib.request

url = sys.argv[1].rstrip("/") + "/debug/bundle"
with urllib.request.urlopen(url, timeout=8) as r:
    b = json.load(r)

print(f"Nova Debug Summary ({url})")
print(f"Health score: {b.get('health_score', '?')}/100  |  Mode: {b.get('persona_mode')}  |  Stage open: {b.get('stage', {}).get('watched')}")
sel = b.get("brains", {}).get("selected", {})
print(f"Models: speaker={sel.get('speaker')}  thinker={sel.get('thinker')}  vision={sel.get('vision')}")
mv = b.get("moves", {})
print(f"Moves: total={mv.get('total')}  auto={mv.get('auto_count')}  avg_stretch={mv.get('avg_stretch_ratio')}x  max_slide={mv.get('max_foot_slide_cm')}cm  max_jolt={mv.get('max_jolt')}")
ov = b.get("skills", {}).get("shadowed_overrides", [])
print(f"Shadowed skill overrides: {ov if ov else 'none'}")

print("\nStage windows:")
wins = b.get("stage", {}).get("windows", {})
if not wins:
    print("  (none)")
for k, w in wins.items():
    print(f"  [{k}] fps={w.get('fps', 0):.1f} writer={w.get('motion_writer')} clip={w.get('active_vrma') or 'none'} "
          f"knee={w.get('knee_bend_deg', 0):.1f}deg slide={w.get('foot_slide_cm', 0):.1f}cm "
          f"face_active={w.get('face_active_channels', 0)}/{w.get('face_rig_bindings', 0)} "
          f"smile={w.get('smile_max', 0):.2f} brow={w.get('brow_span', 0):.2f}")

findings = b.get("findings", [])
print(f"\nFindings ({len(findings)}):")
for f in findings:
    print(f"  [{f.get('severity')}:{f.get('subsystem')}] {f.get('summary')} -> {f.get('suggested_action')}")
PY
