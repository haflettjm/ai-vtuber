#!/usr/bin/env python3
"""Inspect 3D avatar motion & jank telemetry from the live server or a runs/*.jsonl log."""

from __future__ import annotations

import argparse
import json
import sys
import urllib.request


def summarize_samples(items: list[dict]) -> dict:
    if not items:
        return {"count": 0}
    fps_vals = [it["sample"]["fps"] for it in items if it["sample"].get("fps", 0) > 0]
    spk = [it["sample"] for it in items if it["sample"].get("phase") == "speaking"]
    idle = [it["sample"] for it in items if it["sample"].get("phase") != "speaking"]
    warnings: list[str] = []
    for it in items:
        warnings.extend(it.get("warnings", []))

    def avg(rows: list[dict], key: str) -> float:
        return sum(float(r.get(key, 0.0)) for r in rows) / max(1, len(rows))

    clearances = [it["sample"]["min_hand_mouth_cm"] for it in items if it["sample"].get("min_hand_mouth_cm", 0) > 0]
    return {
        "count": len(items),
        "avg_fps": sum(fps_vals) / max(1, len(fps_vals)),
        "total_snaps": sum(int(it["sample"].get("snap_count", 0)) for it in items),
        "total_face_occluded_frames": sum(int(it["sample"].get("face_occluded_frames", 0)) for it in items),
        "total_dropped_not_speaking": sum(int(it["sample"].get("visemes_dropped_not_speaking", 0)) for it in items),
        "min_hand_mouth_cm": min(clearances) if clearances else 0.0,
        "max_step_deg": max((float(it["sample"].get("max_step_deg", 0.0)) for it in items), default=0.0),
        "idle_samples": len(idle),
        "idle_avg_torso_deg": avg(idle, "torso_span_deg") if idle else 0.0,
        "idle_avg_hips_cm": avg(idle, "hips_shift_cm") if idle else 0.0,
        "speaking_samples": len(spk),
        "speaking_avg_head_deg": avg(spk, "head_span_deg") if spk else 0.0,
        "speaking_avg_torso_deg": avg(spk, "torso_span_deg") if spk else 0.0,
        "speaking_avg_arms_deg": avg(spk, "arms_span_deg") if spk else 0.0,
        "speaking_avg_fingers_deg": avg(spk, "fingers_span_deg") if spk else 0.0,
        "speaking_avg_hips_cm": avg(spk, "hips_shift_cm") if spk else 0.0,
        "jaw_open_max": max((float(it["sample"].get("jaw_open_max", 0.0)) for it in items), default=0.0),
        "recent_warnings": warnings[-20:],
        "latest": items[-1],
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Inspect 3D avatar telemetry")
    ap.add_argument("--url", default="http://127.0.0.1:8765/avatar/telemetry", help="Live telemetry endpoint")
    ap.add_argument("--log", help="Path to runs/<session>.jsonl")
    ap.add_argument("--json", action="store_true", help="Output raw JSON summary")
    args = ap.parse_args()

    if args.log:
        items = []
        with open(args.log, encoding="utf-8") as fh:
            for line in fh:
                ev = json.loads(line)
                if ev.get("type") == "avatar_telemetry":
                    items.append(ev["data"])
        summary = summarize_samples(items)
    else:
        with urllib.request.urlopen(args.url, timeout=5) as resp:
            summary = json.loads(resp.read().decode("utf-8"))

    if args.json:
        print(json.dumps(summary, indent=2))
        return 0

    print(f"Samples: {summary.get('count', 0)}  Connected: {summary.get('connected', 'n/a')}  Avg FPS: {summary.get('avg_fps', 0):.1f}")
    print(
        f"Snaps: {summary.get('total_snaps', 0)}  "
        f"Face-occluded frames: {summary.get('total_face_occluded_frames', 0)}  "
        f"Min hand-mouth: {summary.get('min_hand_mouth_cm', 0):.1f} cm  "
        f"Dropped visemes (!speaking): {summary.get('total_dropped_not_speaking', 0)}"
    )
    print(
        f"Speaking ({summary.get('speaking_samples', 0)}s): "
        f"head {summary.get('speaking_avg_head_deg', 0):.1f} deg | "
        f"torso {summary.get('speaking_avg_torso_deg', 0):.1f} deg | "
        f"arms {summary.get('speaking_avg_arms_deg', 0):.1f} deg | "
        f"hips {summary.get('speaking_avg_hips_cm', 0):.1f} cm"
    )
    latest = summary.get("latest")
    if latest and "sample" in latest:
        s = latest["sample"]
        print(
            f"Latest: phase={s.get('phase')} emotion={s.get('emotion')} "
            f"vrma={s.get('active_vrma') or 'none'}({s.get('vrma_weight', 0):.2f}) "
            f"max_step={s.get('max_step_deg', 0):.1f} deg ({s.get('worst_bone') or 'none'}) "
            f"jaw_max={s.get('jaw_open_max', 0):.2f}"
        )
    warnings = summary.get("recent_warnings", [])
    print("Warnings:", warnings if warnings else "none")
    return 0


if __name__ == "__main__":
    sys.exit(main())
