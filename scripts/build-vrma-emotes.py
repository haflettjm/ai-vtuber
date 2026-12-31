#!/usr/bin/env python3
"""Generate built-in VRMC_vrm_animation 1.0 (.vrma) big-emote clips for Nova."""

from __future__ import annotations

import json
import math
import pathlib
import struct

OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "assets" / "animations"
FPS = 30
REST_HIPS_Y = 0.85


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    if edge1 == edge0:
        return 0.0
    t = max(0.0, min(1.0, (x - edge0) / (edge1 - edge0)))
    return t * t * (3.0 - 2.0 * t)


def envelope(u: float, fade_in: float = 0.18, fade_out: float = 0.24) -> float:
    return smoothstep(0.0, fade_in, u) * smoothstep(1.0, 1.0 - fade_out, u)


def euler_zxy_to_quat(x: float, y: float, z: float) -> tuple[float, float, float, float]:
    """Match Three.js Euler(x, y, z, 'ZXY') quaternion conversion."""
    c1 = math.cos(x * 0.5)
    c2 = math.cos(y * 0.5)
    c3 = math.cos(z * 0.5)
    s1 = math.sin(x * 0.5)
    s2 = math.sin(y * 0.5)
    s3 = math.sin(z * 0.5)
    qx = s1 * c2 * c3 - c1 * s2 * s3
    qy = c1 * s2 * c3 + s1 * c2 * s3
    qz = c1 * c2 * s3 + s1 * s2 * c3
    qw = c1 * c2 * c3 - s1 * s2 * s3
    norm = math.sqrt(qx * qx + qy * qy + qz * qz + qw * qw) or 1.0
    return (qx / norm, qy / norm, qz / norm, qw / norm)


# Clean T-pose hierarchy (node name -> parent name or None)
BONE_PARENTS: list[tuple[str, str | None]] = [
    ("hips", None),
    ("spine", "hips"),
    ("chest", "spine"),
    ("upperChest", "chest"),
    ("neck", "upperChest"),
    ("head", "neck"),
    ("leftShoulder", "upperChest"),
    ("leftUpperArm", "leftShoulder"),
    ("leftLowerArm", "leftUpperArm"),
    ("leftHand", "leftLowerArm"),
    ("rightShoulder", "upperChest"),
    ("rightUpperArm", "rightShoulder"),
    ("rightLowerArm", "rightUpperArm"),
    ("rightHand", "rightLowerArm"),
    ("leftUpperLeg", "hips"),
    ("leftLowerLeg", "leftUpperLeg"),
    ("leftFoot", "leftLowerLeg"),
    ("rightUpperLeg", "hips"),
    ("rightLowerLeg", "rightUpperLeg"),
    ("rightFoot", "rightLowerLeg"),
]

for side in ("left", "right"):
    hand = f"{side}Hand"
    for seg_prev, seg in [
        (hand, f"{side}ThumbMetacarpal"),
        (f"{side}ThumbMetacarpal", f"{side}ThumbProximal"),
        (f"{side}ThumbProximal", f"{side}ThumbDistal"),
    ]:
        BONE_PARENTS.append((seg, seg_prev))
    for finger in ("Index", "Middle", "Ring", "Little"):
        for seg_prev, seg in [
            (hand, f"{side}{finger}Proximal"),
            (f"{side}{finger}Proximal", f"{side}{finger}Intermediate"),
            (f"{side}{finger}Intermediate", f"{side}{finger}Distal"),
        ]:
            BONE_PARENTS.append((seg, seg_prev))

PRESET_EXPRESSIONS = ("happy", "sad", "relaxed", "surprised")


def set_finger_profile(
    rot: dict[str, tuple[float, float, float]],
    side: str,
    thumb: tuple[float, float, float],
    curl: tuple[float, float, float, float],
    weight: float = 1.0,
) -> None:
    sign = -1.0 if side == "left" else 1.0
    t0, t1, t2 = (v * weight for v in thumb)
    rot[f"{side}ThumbMetacarpal"] = (0.0, sign * t0, -sign * t0 * 0.45)
    rot[f"{side}ThumbProximal"] = (0.0, sign * t1, -sign * t1 * 0.2)
    rot[f"{side}ThumbDistal"] = (0.0, sign * t2, 0.0)
    for i, finger in enumerate(("Index", "Middle", "Ring", "Little")):
        v = curl[i] * weight
        rot[f"{side}{finger}Proximal"] = (0.0, 0.0, sign * v)
        rot[f"{side}{finger}Intermediate"] = (0.0, 0.0, sign * v * 0.85)
        rot[f"{side}{finger}Distal"] = (0.0, 0.0, sign * v * 0.6)


def rest_pose_frame() -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    """Natural relaxed standing pose matching avatar.js idle defaults."""
    rot: dict[str, tuple[float, float, float]] = {name: (0.0, 0.0, 0.0) for name, _ in BONE_PARENTS}
    rot["leftUpperArm"] = (-0.05, -0.07, -1.24)
    rot["rightUpperArm"] = (-0.05, 0.07, 1.24)
    rot["leftLowerArm"] = (0.0, -0.18, 0.06)
    rot["rightLowerArm"] = (0.0, 0.18, -0.06)
    rot["leftHand"] = (-0.04, -0.07, -0.07)
    rot["rightHand"] = (-0.04, 0.07, 0.07)
    for side in ("left", "right"):
        set_finger_profile(rot, side, (0.16, 0.22, 0.12), (0.18, 0.25, 0.32, 0.39))
    return rot, (0.0, REST_HIPS_Y, 0.0), {}


def lerp3(a: tuple[float, float, float], b: tuple[float, float, float], t: float) -> tuple[float, float, float]:
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t)


def add_planted_knees(
    rot: dict[str, tuple[float, float, float]],
    hip_drop: float,
    stance: float = 0.0,
) -> None:
    pelvis_roll = -0.085 * stance
    pelvis_yaw = 0.10 * stance
    leg_z = -0.085 * stance
    for side, sign in (("left", -1.0), ("right", 1.0)):
        free = max(0.0, min(1.0, -sign * stance))
        knee = 0.055 + 0.20 * free + max(0.0, hip_drop * 8.5)
        rot[f"{side}UpperLeg"] = (-knee, -pelvis_yaw * 0.45, leg_z - pelvis_roll * 0.85)
        rot[f"{side}LowerLeg"] = (1.85 * knee, 0.0, 0.0)
        rot[f"{side}Foot"] = (-0.85 * knee, pelvis_yaw * 0.3, -leg_z + pelvis_roll * 0.85)


def shift_weight(rot: dict[str, tuple[float, float, float]], shift: float, drop: float) -> tuple[float, float, float]:
    """Solve the knee bend for a lateral shift with a level pelvis and flat feet."""
    # Approximate the normalized rig in VRMA units (rest hip height 0.85).
    thigh, shin = 0.345, 0.395
    vertical = thigh + shin - drop
    reach = math.hypot(vertical, shift)
    roll = -math.atan2(shift, vertical)
    cos_knee = (reach ** 2 - thigh ** 2 - shin ** 2) / (2 * thigh * shin)
    knee = math.acos(min(1.0, max(-1.0, cos_knee)))
    pitch = -math.atan2(shin * math.sin(knee), thigh + shin * math.cos(knee))
    for side in ("left", "right"):
        rot[f"{side}UpperLeg"] = (pitch, 0.0, roll)
        rot[f"{side}LowerLeg"] = (knee, 0.0, 0.0)
        rot[f"{side}Foot"] = (-pitch - knee, 0.0, -roll)
    return shift, REST_HIPS_Y - drop, 0.0


def sample_stretch(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    reach = envelope(u, 0.34, 0.32)
    bend = smoothstep(0.18, 0.5, u) * smoothstep(0.90, 0.58, u)
    rot, _, expr = rest_pose_frame()
    # Lead with the left hand, then lengthen that flank over the opposite leg.
    hips = shift_weight(rot, 0.055 * bend, 0.008 * reach)
    rot["spine"] = (-0.04 * reach, -0.06 * bend, 0.14 * bend)
    rot["chest"] = (-0.05 * reach, -0.08 * bend, 0.13 * bend)
    rot["upperChest"] = (-0.04 * reach, 0.0, 0.09 * bend)
    rot["neck"] = (-0.02 * reach, 0.0, -0.05 * bend)
    rot["head"] = (-0.05 * reach, 0.12 * bend, -0.12 * bend)
    rot["leftShoulder"] = (0.0, 0.0, 0.11 * reach)
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (-0.08, -0.30, 0.0), reach)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.18, 0.30), reach)
    rot["leftHand"] = lerp3(rot["leftHand"], (-0.10, 0.02, -0.07), reach)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (0.0, 0.04, 1.11), reach)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.71, 1.04), reach)
    thumb = lerp3((0.16, 0.22, 0.12), (-0.10, 0.04, 0.02), reach)
    curls = tuple(c * (1.0 - 0.8 * reach) for c in (0.18, 0.25, 0.32, 0.39))
    set_finger_profile(rot, "left", thumb, curls)
    expr["relaxed"] = 0.72 * reach
    return rot, hips, expr


def sample_laugh_hard(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    a = envelope(u, 0.16, 0.26)
    rock_back = smoothstep(0.05, 0.22, u) * (1.0 - smoothstep(0.24, 0.42, u))
    pulse = 0.5 + 0.5 * math.sin(t * math.pi * 9.0)
    drop = 0.024 * a * (0.55 + 0.45 * pulse)
    rot, _, expr = rest_pose_frame()
    rot["hips"] = (0.05 * a - 0.06 * rock_back, 0.06 * a, -0.04 * a)
    rot["spine"] = (-0.10 * rock_back + 0.12 * a + 0.05 * a * pulse, 0.0, 0.03 * a)
    rot["chest"] = (-0.08 * rock_back + 0.10 * a + 0.06 * a * pulse, 0.0, -0.02 * a)
    rot["upperChest"] = (-0.06 * rock_back + 0.08 * a + 0.05 * a * pulse, 0.0, 0.0)
    rot["head"] = (-0.22 * rock_back + 0.06 * a + 0.10 * a * pulse, 0.0, 0.08 * a)
    # Arms open wide at ribcage sides, hands well clear of mouth
    rot["leftShoulder"] = (0.0, 0.0, -0.10 * a * pulse)
    rot["rightShoulder"] = (0.0, 0.0, 0.10 * a * pulse)
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (0.08, -0.22, -0.92), a)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (0.08, 0.22, 0.92), a)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.52, 0.24), a)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.52, -0.24), a)
    for side in ("left", "right"):
        cup_t = lerp3((0.16, 0.22, 0.12), (0.12, 0.22, 0.18), a)
        cup_c = tuple((1.0 - a) * c0 + a * c1 for c0, c1 in zip((0.18, 0.25, 0.32, 0.39), (0.34, 0.38, 0.44, 0.50)))
        set_finger_profile(rot, side, cup_t, cup_c)  # type: ignore[arg-type]
    hips = (-0.025 * a, REST_HIPS_Y - drop, 0.0)
    add_planted_knees(rot, drop, 0.35 * a)
    expr["happy"] = 0.92 * a
    return rot, hips, expr


def sample_victory(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    # Wind up low, spring across to the opposite side and settle in two beats.
    dip = smoothstep(0.0, 0.18, u) * smoothstep(0.37, 0.18, u)
    a = smoothstep(0.10, 0.41, u) * smoothstep(1.0, 0.70, u)
    settle = smoothstep(0.37, 0.56, u) * smoothstep(0.85, 0.60, u)
    rot, _, expr = rest_pose_frame()
    hips = shift_weight(rot, -0.033 * dip + 0.066 * a - 0.018 * settle,
                        0.045 * dip + 0.007 * a + 0.016 * settle)
    twist = a - 0.65 * dip - 0.35 * settle
    rot["spine"] = (0.08 * dip, -0.10 * twist, 0.10 * twist)
    rot["chest"] = (0.07 * dip - 0.05 * a, -0.12 * twist, 0.07 * twist)
    rot["upperChest"] = (-0.03 * a, -0.06 * twist, 0.04 * twist)
    rot["neck"] = (-0.03 * dip, 0.07 * twist, -0.06 * twist)
    rot["head"] = (-0.04 * a + 0.12 * settle, 0.15 * twist, -0.25 * a + 0.09 * settle)
    rot["rightShoulder"] = (0.0, 0.05 * a, -0.07 * a)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (0.0, 0.31, 0.11 + 0.24 * settle), a)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.20, -1.63), a)
    rot["rightHand"] = lerp3(rot["rightHand"], (-1.22, -0.10, -0.12), a)
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (0.0, -0.04, -1.03), a)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.67, -1.18), a)
    # Right V peace-sign fingers
    v_t = lerp3((0.16, 0.22, 0.12), (-0.26, -0.40, -0.32), a)
    v_c = tuple((1.0 - a) * c0 + a * c1 for c0, c1 in zip((0.18, 0.25, 0.32, 0.39), (0.02, 0.03, 1.20, 1.26)))
    set_finger_profile(rot, "right", v_t, v_c)  # type: ignore[arg-type]
    hip_t = lerp3((0.16, 0.22, 0.12), (0.25, 0.35, 0.20), a)
    hip_c = tuple((1.0 - a) * c0 + a * c1 for c0, c1 in zip((0.18, 0.25, 0.32, 0.39), (0.55, 0.62, 0.68, 0.75)))
    set_finger_profile(rot, "left", hip_t, hip_c)  # type: ignore[arg-type]
    # Spread the extended fingers across the palm for a readable V.
    rot["rightIndexProximal"] = (0.0, 0.18 * a, v_c[0])
    rot["rightMiddleProximal"] = (0.0, -0.12 * a, v_c[1])
    expr["happy"] = 0.85 * a
    return rot, hips, expr


def sample_cheer(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    a = envelope(u, 0.16, 0.24)
    beat = 0.5 - 0.5 * math.cos(u * math.pi * 4.0)
    lift = 0.35 + 0.65 * beat
    drop = 0.020 * a * (1.0 - beat)
    rot, _, expr = rest_pose_frame()
    rot["hips"] = (-0.02 * a, 0.0, 0.0)
    rot["spine"] = (-0.05 * a * lift, 0.0, 0.0)
    rot["chest"] = (-0.06 * a * lift, 0.0, 0.0)
    rot["upperChest"] = (-0.05 * a * lift, 0.0, 0.0)
    rot["head"] = (-0.10 * a * lift, 0.0, 0.04 * a * math.sin(u * math.pi * 2.0))
    # Double fist pump wide outside shoulders
    rot["leftShoulder"] = (0.0, 0.0, -0.14 * a * lift)
    rot["rightShoulder"] = (0.0, 0.0, 0.14 * a * lift)
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (-0.10, -0.18, -0.28 + 0.36 * lift), a)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (-0.10, 0.18, 0.28 - 0.36 * lift), a)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.25, 1.25), a)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.25, -1.25), a)
    for side in ("left", "right"):
        fist_t = lerp3((0.16, 0.22, 0.12), (0.50, 0.65, 0.50), a)
        fist_c = tuple((1.0 - a) * c0 + a * c1 for c0, c1 in zip((0.18, 0.25, 0.32, 0.39), (1.15, 1.22, 1.28, 1.32)))
        set_finger_profile(rot, side, fist_t, fist_c)  # type: ignore[arg-type]
    hips = (0.0, REST_HIPS_Y - drop, 0.0)
    add_planted_knees(rot, drop, 0.0)
    expr["happy"] = 0.85 * a
    return rot, hips, expr


def sample_slump(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    a = envelope(u, 0.18, 0.26)
    inhale = smoothstep(0.04, 0.18, u) * (1.0 - smoothstep(0.20, 0.34, u))
    slump = smoothstep(0.22, 0.45, u) * smoothstep(1.0, 0.74, u)
    shake = math.sin(u * math.pi * 5.0) * 0.12 * slump
    drop = 0.022 * slump
    rot, _, expr = rest_pose_frame()
    rot["hips"] = (0.05 * slump, 0.0, 0.0)
    rot["spine"] = (0.22 * slump - 0.04 * inhale, 0.0, 0.0)
    rot["chest"] = (0.15 * slump - 0.03 * inhale, 0.0, 0.0)
    rot["upperChest"] = (0.12 * slump, 0.0, 0.0)
    rot["neck"] = (0.10 * slump, 0.0, 0.0)
    rot["head"] = (0.24 * slump - 0.06 * inhale, shake, 0.06 * slump)
    rot["leftShoulder"] = (0.0, 0.0, 0.14 * slump - 0.18 * inhale)
    rot["rightShoulder"] = (0.0, 0.0, -0.14 * slump + 0.18 * inhale)
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (0.12, -0.04, -1.35), a)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (0.12, 0.04, 1.35), a)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.10, 0.04), a)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.10, -0.04), a)
    hips = (0.0, REST_HIPS_Y - drop, 0.015 * slump)
    add_planted_knees(rot, drop, 0.0)
    expr["sad"] = 0.72 * slump
    return rot, hips, expr


def sample_dance(t: float, dur: float) -> tuple[dict[str, tuple[float, float, float]], tuple[float, float, float], dict[str, float]]:
    u = t / dur
    a = envelope(u, 0.16, 0.22)
    sw = math.sin(2.0 * math.pi * 2.0 * u)
    beat = 0.5 - 0.5 * math.cos(2.0 * math.pi * 4.0 * u)
    drop = 0.026 * a * beat
    stance = 0.72 * a * sw
    rot, _, expr = rest_pose_frame()
    rot["hips"] = (0.03 * a * beat, 0.10 * a * sw, -0.095 * a * sw)
    rot["spine"] = (0.04 * a * beat, -0.08 * a * sw, 0.075 * a * sw)
    rot["chest"] = (-0.045 * a * beat, -0.05 * a * sw, 0.06 * a * sw)
    rot["upperChest"] = (-0.04 * a * beat, 0.04 * a * sw, 0.04 * a * sw)
    rot["neck"] = (-0.03 * a * beat, 0.05 * a * sw, 0.04 * a * sw)
    rot["head"] = (-0.05 * a + 0.06 * a * beat, 0.08 * a * sw, 0.11 * a * sw)
    rot["leftShoulder"] = (0.0, 0.0, -0.10 * a * beat)
    rot["rightShoulder"] = (0.0, 0.0, 0.10 * a * beat)
    # Outward ribcage-level alternating arm grooves, well clear of face/mouth.
    l_lift = 0.5 + 0.5 * sw
    r_lift = 0.5 - 0.5 * sw
    rot["leftUpperArm"] = lerp3(rot["leftUpperArm"], (-0.06 + 0.14 * l_lift, -0.26, -0.62 - 0.34 * r_lift), a)
    rot["rightUpperArm"] = lerp3(rot["rightUpperArm"], (-0.06 + 0.14 * r_lift, 0.26, 0.62 + 0.34 * l_lift), a)
    rot["leftLowerArm"] = lerp3(rot["leftLowerArm"], (0.0, -0.34 - 0.24 * l_lift, 0.72 + 0.28 * l_lift), a)
    rot["rightLowerArm"] = lerp3(rot["rightLowerArm"], (0.0, 0.34 + 0.24 * r_lift, -0.72 - 0.28 * r_lift), a)
    rot["leftHand"] = lerp3(rot["leftHand"], (-0.15 * a * beat, -0.18 * a * sw, -0.22 * a * l_lift), a)
    rot["rightHand"] = lerp3(rot["rightHand"], (-0.15 * a * beat, 0.18 * a * sw, 0.22 * a * r_lift), a)
    for side in ("left", "right"):
        splay_t = lerp3((0.16, 0.22, 0.12), (-0.06, 0.08, 0.04), a)
        splay_c = tuple((1.0 - a) * c0 + a * c1 for c0, c1 in zip((0.18, 0.25, 0.32, 0.39), (0.08, 0.12, 0.16, 0.20)))
        set_finger_profile(rot, side, splay_t, splay_c)  # type: ignore[arg-type]
    hips = (0.065 * a * sw, REST_HIPS_Y - drop, 0.0)
    add_planted_knees(rot, drop, stance)
    expr["happy"] = 0.88 * a
    return rot, hips, expr


CLIPS = {
    "stretch": (3.4, sample_stretch),
    "laugh_hard": (2.4, sample_laugh_hard),
    "victory": (3.0, sample_victory),
    "cheer": (2.2, sample_cheer),
    "slump": (2.5, sample_slump),
    "dance": (3.2, sample_dance),
}


def build_vrma_glb(name: str, duration: float, sampler) -> bytes:
    n_frames = int(round(duration * FPS)) + 1
    times = [min(duration, i / FPS) for i in range(n_frames)]

    bone_names = [b for b, _ in BONE_PARENTS]
    bone_idx = {b: i for i, b in enumerate(bone_names)}

    nodes: list[dict] = []
    for b, parent in BONE_PARENTS:
        node: dict = {"name": b}
        if b == "hips":
            node["translation"] = [0.0, REST_HIPS_Y, 0.0]
        children = [bone_idx[c] for c, p in BONE_PARENTS if p == b]
        if children:
            node["children"] = children
        nodes.append(node)

    expr_node_idx: dict[str, int] = {}
    for ename in PRESET_EXPRESSIONS:
        expr_node_idx[ename] = len(nodes)
        nodes.append({"name": f"expr_{ename}", "translation": [0.0, 0.0, 0.0]})

    # Collect per-frame values
    rot_samples: dict[str, list[tuple[float, float, float, float]]] = {b: [] for b in bone_names}
    hips_pos_samples: list[tuple[float, float, float]] = []
    expr_samples: dict[str, list[tuple[float, float, float]]] = {e: [] for e in PRESET_EXPRESSIONS}

    for t in times:
        rot, hips_pos, expr = sampler(t, duration)
        hips_pos_samples.append(hips_pos)
        for b in bone_names:
            rx, ry, rz = rot.get(b, (0.0, 0.0, 0.0))
            rot_samples[b].append(euler_zxy_to_quat(rx, ry, rz))
        for e in PRESET_EXPRESSIONS:
            expr_samples[e].append((expr.get(e, 0.0), 0.0, 0.0))

    # Build binary buffer + bufferViews + accessors
    bin_buf = bytearray()
    buffer_views: list[dict] = []
    accessors: list[dict] = []

    def append_data(raw: bytes, comp_type: int, acc_type: str, count: int, vmin=None, vmax=None) -> int:
        while len(bin_buf) % 4 != 0:
            bin_buf.append(0)
        offset = len(bin_buf)
        bin_buf.extend(raw)
        bv_idx = len(buffer_views)
        buffer_views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})
        acc: dict = {
            "bufferView": bv_idx,
            "componentType": comp_type,
            "count": count,
            "type": acc_type,
        }
        if vmin is not None:
            acc["min"] = vmin
        if vmax is not None:
            acc["max"] = vmax
        acc_idx = len(accessors)
        accessors.append(acc)
        return acc_idx

    time_bytes = struct.pack(f"<{len(times)}f", *times)
    time_acc = append_data(time_bytes, 5126, "SCALAR", len(times), [times[0]], [times[-1]])

    samplers: list[dict] = []
    channels: list[dict] = []

    def add_channel(node_i: int, path: str, out_acc: int) -> None:
        s_idx = len(samplers)
        samplers.append({"input": time_acc, "interpolation": "LINEAR", "output": out_acc})
        channels.append({"sampler": s_idx, "target": {"node": node_i, "path": path}})

    hips_flat = [c for p in hips_pos_samples for c in p]
    hips_acc = append_data(struct.pack(f"<{len(hips_flat)}f", *hips_flat), 5126, "VEC3", len(times))
    add_channel(bone_idx["hips"], "translation", hips_acc)

    for b in bone_names:
        qs = rot_samples[b]
        # Skip completely static identity bones except hips/spine/arms
        if b not in ("hips", "spine", "chest", "upperChest") and all(
            abs(q[0]) < 1e-5 and abs(q[1]) < 1e-5 and abs(q[2]) < 1e-5 and abs(q[3] - 1.0) < 1e-5
            for q in qs
        ):
            continue
        flat = [c for q in qs for c in q]
        acc = append_data(struct.pack(f"<{len(flat)}f", *flat), 5126, "VEC4", len(times))
        add_channel(bone_idx[b], "rotation", acc)

    preset_ext: dict[str, dict] = {}
    for e in PRESET_EXPRESSIONS:
        vals = expr_samples[e]
        if all(abs(v[0]) < 1e-5 for v in vals):
            continue
        flat = [c for v in vals for c in v]
        acc = append_data(struct.pack(f"<{len(flat)}f", *flat), 5126, "VEC3", len(times))
        add_channel(expr_node_idx[e], "translation", acc)
        preset_ext[e] = {"node": expr_node_idx[e]}

    while len(bin_buf) % 4 != 0:
        bin_buf.append(0)

    human_bones = {b: {"node": bone_idx[b]} for b in bone_names}
    gltf = {
        "asset": {"version": "2.0", "generator": "ai-vtuber/build-vrma-emotes.py"},
        "extensionsUsed": ["VRMC_vrm_animation"],
        "extensions": {
            "VRMC_vrm_animation": {
                "specVersion": "1.0",
                "humanoid": {"humanBones": human_bones},
                "expressions": {"preset": preset_ext},
            }
        },
        "scene": 0,
        "scenes": [{"nodes": [0] + [expr_node_idx[e] for e in PRESET_EXPRESSIONS]}],
        "nodes": nodes,
        "animations": [{"name": name, "samplers": samplers, "channels": channels}],
        "buffers": [{"byteLength": len(bin_buf)}],
        "bufferViews": buffer_views,
        "accessors": accessors,
    }

    json_bytes = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    while len(json_bytes) % 4 != 0:
        json_bytes += b" "

    total_len = 12 + 8 + len(json_bytes) + 8 + len(bin_buf)
    header = struct.pack("<III", 0x46546C67, 2, total_len)
    json_chunk = struct.pack("<II", len(json_bytes), 0x4E4F534A) + json_bytes
    bin_chunk = struct.pack("<II", len(bin_buf), 0x004E4942) + bytes(bin_buf)
    return header + json_chunk + bin_chunk


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for name, (dur, sampler) in CLIPS.items():
        data = build_vrma_glb(name, dur, sampler)
        out = OUT_DIR / f"{name}.vrma"
        out.write_bytes(data)
        print(f"wrote {out} ({len(data)} bytes, {dur:.1f}s)")


if __name__ == "__main__":
    main()
