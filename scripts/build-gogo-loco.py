#!/usr/bin/env python3
"""Convert GoGo Loco Unity Mecanim humanoid .anim pose clips into VRM Animation (.vrma) files
and generate assets/animations/gogo_catalog.json for Nova Studio.
"""

from __future__ import annotations

import json
import math
import pathlib
import re
import struct
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
POSES_DIR = (
    REPO_ROOT
    / "assets"
    / "avatars"
    / "sky"
    / "_extracted"
    / "Assets"
    / "GoGo"
    / "GoLoco"
    / "Animations"
    / "Clips"
    / "Poses"
    / "Clips"
)
OUT_DIR = REPO_ROOT / "assets" / "animations"
FPS = 30
REST_HIPS_Y = 0.85

# Curated GoGo Loco poses grouped cleanly for Studio UI:
# (source_stem, slug_id, label, group)
CURATED_POSES: list[tuple[str, str, str, str]] = [
    # Sit
    ("go_sit_straight", "gogo_sit_straight", "Sit Straight", "sit"),
    ("go_sit_straight_cute", "gogo_sit_cute", "Sit Cute", "sit"),
    ("go_sit_straight_spread", "gogo_sit_spread", "Sit Spread", "sit"),
    ("go_sit_straight_cute_spread", "gogo_sit_cute_spread", "Sit Cute Spread", "sit"),
    ("go_sit_back", "gogo_sit_back", "Sit Back", "sit"),
    ("go_sit_crossed_leg", "gogo_sit_crossed", "Crossed Leg", "sit"),
    ("go_sit_crossed_legs_relax", "gogo_sit_crossed_relax", "Crossed Relax", "sit"),
    ("go_sit_one_leg_cross", "gogo_sit_one_leg_cross", "One Leg Cross", "sit"),
    ("go_sit_side(ByWetCat)", "gogo_sit_side", "Side Sit", "sit"),
    ("go_sit_side_ankle_lock(ByGireison)", "gogo_sit_ankle_lock", "Ankle Lock Sit", "sit"),
    ("go_sit_knees_apart(ByGireison)", "gogo_sit_knees_apart", "Knees Apart", "sit"),
    ("go_sit_knees_apart_in", "gogo_sit_knees_in", "Knees In", "sit"),
    ("go_sit_layback_one_leg_sided", "gogo_sit_layback", "Layback Sit", "sit"),
    ("go_w_sitting", "gogo_w_sit", "W-Sit", "sit"),
    ("go_w_sitting_up", "gogo_w_sit_up", "W-Sit Up", "sit"),
    ("go_seiza83", "gogo_seiza", "Seiza", "sit"),
    ("go_kneeling46", "gogo_kneeling", "Kneeling", "sit"),
    ("go_knees_down17", "gogo_knees_down", "Knees Down", "sit"),
    ("go_long_sitting87", "gogo_long_sit", "Long Sit", "sit"),
    ("go_short_sitting27", "gogo_short_sit", "Short Sit", "sit"),
    ("go_cross_leg61", "gogo_cross_leg", "Cross Leg Floor", "sit"),
    ("go_side_sit", "gogo_side_sit_floor", "Floor Side Sit", "sit"),
    # Lay
    ("go_laydown_back(ByGireison)42", "gogo_lay_back", "Lay On Back", "lay"),
    ("go_laydown_chill46", "gogo_lay_chill", "Lay Chill", "lay"),
    ("go_laydown_chill_idle_Cross02", "gogo_lay_chill_cross", "Lay Crossed", "lay"),
    ("go_laydown_chill_idle_long46", "gogo_lay_chill_long", "Lay Long", "lay"),
    ("go_laydown_hip_lift08", "gogo_lay_hip_lift", "Hip Lift", "lay"),
    ("go_laydown_leg_lock27", "gogo_lay_leg_lock", "Leg Lock", "lay"),
    ("go_laydown_long_relax_asymmetric68", "gogo_lay_relax_asym", "Relax Asymmetric", "lay"),
    ("go_laydown_relax(ByGireison)03", "gogo_lay_relax", "Lay Relax", "lay"),
    ("go_laydown_side93", "gogo_lay_side", "Lay Side", "lay"),
    ("go_laydown_sideB30", "gogo_lay_side_b", "Lay Side B", "lay"),
    ("go_laydown_side_legs_forward35", "gogo_lay_side_fwd", "Side Legs Fwd", "lay"),
    ("go_prone_default29", "gogo_prone", "Prone", "lay"),
    ("go_prone_long30", "gogo_prone_long", "Prone Long", "lay"),
    ("go_prone_long_up91", "gogo_prone_up", "Prone Up", "lay"),
    ("go_prone_all_477", "gogo_all_fours", "All Fours", "lay"),
    ("go_prone_all_4_split45", "gogo_all_fours_split", "All Fours Split", "lay"),
    # Stand
    ("go_stand", "gogo_stand", "Stand Idle", "stand"),
    ("go_stand_wide", "gogo_stand_wide", "Stand Wide", "stand"),
    ("go_stand_widest", "gogo_stand_widest", "Stand Widest", "stand"),
    ("go_stand_neckdown", "gogo_stand_neckdown", "Neck Down", "stand"),
    ("go_crouch_still52", "gogo_crouch", "Crouch", "stand"),
    ("go_squat", "gogo_squat", "Squat", "stand"),
    ("go_tpose_default", "gogo_tpose", "T-Pose", "stand"),
    # Float
    ("go_floating35", "gogo_float", "Floating", "float"),
    ("go_chair_sit_float46", "gogo_chair_float", "Chair Float", "float"),
]

GROUPS = [
    {"id": "sit", "label": "Sit"},
    {"id": "lay", "label": "Lay"},
    {"id": "stand", "label": "Stand"},
    {"id": "float", "label": "Float"},
]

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
    ("leftThumbMetacarpal", "leftHand"),
    ("leftThumbProximal", "leftThumbMetacarpal"),
    ("leftThumbDistal", "leftThumbProximal"),
    ("leftIndexProximal", "leftHand"),
    ("leftIndexIntermediate", "leftIndexProximal"),
    ("leftIndexDistal", "leftIndexIntermediate"),
    ("leftMiddleProximal", "leftHand"),
    ("leftMiddleIntermediate", "leftMiddleProximal"),
    ("leftMiddleDistal", "leftMiddleIntermediate"),
    ("leftRingProximal", "leftHand"),
    ("leftRingIntermediate", "leftRingProximal"),
    ("leftRingDistal", "leftRingIntermediate"),
    ("leftLittleProximal", "leftHand"),
    ("leftLittleIntermediate", "leftLittleProximal"),
    ("leftLittleDistal", "leftLittleIntermediate"),
    ("rightShoulder", "upperChest"),
    ("rightUpperArm", "rightShoulder"),
    ("rightLowerArm", "rightUpperArm"),
    ("rightHand", "rightLowerArm"),
    ("rightThumbMetacarpal", "rightHand"),
    ("rightThumbProximal", "rightThumbMetacarpal"),
    ("rightThumbDistal", "rightThumbProximal"),
    ("rightIndexProximal", "rightHand"),
    ("rightIndexIntermediate", "rightIndexProximal"),
    ("rightIndexDistal", "rightIndexIntermediate"),
    ("rightMiddleProximal", "rightHand"),
    ("rightMiddleIntermediate", "rightMiddleProximal"),
    ("rightMiddleDistal", "rightMiddleIntermediate"),
    ("rightRingProximal", "rightHand"),
    ("rightRingIntermediate", "rightRingProximal"),
    ("rightRingDistal", "rightRingIntermediate"),
    ("rightLittleProximal", "rightHand"),
    ("rightLittleIntermediate", "rightLittleProximal"),
    ("rightLittleDistal", "rightLittleIntermediate"),
    ("leftUpperLeg", "hips"),
    ("leftLowerLeg", "leftUpperLeg"),
    ("leftFoot", "leftLowerLeg"),
    ("rightUpperLeg", "hips"),
    ("rightLowerLeg", "rightUpperLeg"),
    ("rightFoot", "rightLowerLeg"),
]


def parse_unity_anim_curves(anim_path: pathlib.Path) -> tuple[dict[str, list[tuple[float, float]]], float]:
    """Parse m_FloatCurves (classID: 95 Animator) from a Unity YAML .anim file."""
    txt = anim_path.read_text(encoding="utf-8", errors="replace")
    curves: dict[str, list[tuple[float, float]]] = {}
    max_t = 0.0
    blocks = re.split(r"\n  - (?:serializedVersion: \d+\s*\n\s*)?curve:", txt)[1:]
    for blk in blocks:
        m_attr = re.search(r"\n    attribute:\s*([^\n]+)", blk)
        if not m_attr:
            continue
        attr = m_attr.group(1).strip()
        m_cid = re.search(r"\n    classID:\s*(\d+)", blk)
        if m_cid and m_cid.group(1) != "95":
            continue
        keys: list[tuple[float, float]] = []
        for mk in re.finditer(r"time:\s*([0-9.+-eE]+)\s*\n\s*value:\s*([0-9.+-eE]+)", blk):
            t = float(mk.group(1))
            v = float(mk.group(2))
            keys.append((t, v))
            if t > max_t:
                max_t = t
        if keys:
            curves[attr] = keys
    return curves, max_t


def sample_curve(keys: list[tuple[float, float]] | None, t: float, default: float = 0.0) -> float:
    if not keys:
        return default
    if t <= keys[0][0]:
        return keys[0][1]
    if t >= keys[-1][0]:
        return keys[-1][1]
    for i in range(len(keys) - 1):
        t0, v0 = keys[i]
        t1, v1 = keys[i + 1]
        if t0 <= t <= t1:
            if t1 - t0 < 1e-6:
                return v1
            u = (t - t0) / (t1 - t0)
            return v0 + (v1 - v0) * u
    return keys[-1][1]


def deg(x: float) -> float:
    return math.radians(x)


def quat_mul(a: tuple[float, float, float, float], b: tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return (
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    )


def quat_norm(q: tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    n = math.sqrt(sum(c * c for c in q)) or 1.0
    return (q[0] / n, q[1] / n, q[2] / n, q[3] / n)


def euler_xyz_to_quat(rx: float, ry: float, rz: float) -> tuple[float, float, float, float]:
    cx, sx = math.cos(rx * 0.5), math.sin(rx * 0.5)
    cy, sy = math.cos(ry * 0.5), math.sin(ry * 0.5)
    cz, sz = math.cos(rz * 0.5), math.sin(rz * 0.5)
    return quat_norm((
        sx * cy * cz + cx * sy * sz,
        cx * sy * cz - sx * cy * sz,
        cx * cy * sz + sx * sy * cz,
        cx * cy * cz - sx * sy * sz,
    ))


def quat_rotate_vec(q: tuple[float, float, float, float], v: tuple[float, float, float]) -> tuple[float, float, float]:
    qx, qy, qz, qw = q
    vx, vy, vz = v
    tx = 2.0 * (qy * vz - qz * vy)
    ty = 2.0 * (qz * vx - qx * vz)
    tz = 2.0 * (qx * vy - qy * vx)
    return (
        vx + qw * tx + (qy * tz - qz * ty),
        vy + qw * ty + (qz * tx - qx * tz),
        vz + qw * tz + (qx * ty - qy * tx),
    )


def unity_muscle_val(curves: dict[str, list[tuple[float, float]]], name: str, t: float) -> float:
    return max(-1.5, min(1.5, sample_curve(curves.get(name), t, 0.0)))


def frame_from_curves(
    curves: dict[str, list[tuple[float, float]]],
    t: float,
    is_float: bool = False,
) -> tuple[dict[str, tuple[float, float, float, float]], tuple[float, float, float]]:
    m = lambda n: unity_muscle_val(curves, n, t)

    # Root transform (Unity left-handed -> VRM/glTF right-handed)
    rx = -sample_curve(curves.get("RootT.x"), t, 0.0)
    ry = sample_curve(curves.get("RootT.y"), t, REST_HIPS_Y)
    rz = sample_curve(curves.get("RootT.z"), t, 0.0)

    rqx = sample_curve(curves.get("RootQ.x"), t, 0.0)
    rqy = -sample_curve(curves.get("RootQ.y"), t, 0.0)
    rqz = -sample_curve(curves.get("RootQ.z"), t, 0.0)
    rqw = sample_curve(curves.get("RootQ.w"), t, 1.0)
    if rqx * rqx + rqy * rqy + rqz * rqz + rqw * rqw < 1e-6:
        rqw = 1.0
    root_q = quat_norm((rqx, rqy, rqz, rqw))

    rot: dict[str, tuple[float, float, float, float]] = {b: (0.0, 0.0, 0.0, 1.0) for b, _ in BONE_PARENTS}
    rot["hips"] = root_q

    # Torso & head (muscle ranges in degrees)
    rot["spine"] = euler_xyz_to_quat(deg(-m("Spine Front-Back") * 35.0), deg(-m("Spine Twist Left-Right") * 35.0), deg(m("Spine Left-Right") * 35.0))
    rot["chest"] = euler_xyz_to_quat(deg(-m("Chest Front-Back") * 35.0), deg(-m("Chest Twist Left-Right") * 35.0), deg(m("Chest Left-Right") * 35.0))
    rot["upperChest"] = euler_xyz_to_quat(deg(-m("UpperChest Front-Back") * 20.0), deg(-m("UpperChest Twist Left-Right") * 20.0), deg(m("UpperChest Left-Right") * 20.0))
    rot["neck"] = euler_xyz_to_quat(deg(-m("Neck Nod Down-Up") * 35.0), deg(-m("Neck Turn Left-Right") * 35.0), deg(m("Neck Tilt Left-Right") * 30.0))
    rot["head"] = euler_xyz_to_quat(deg(-m("Head Nod Down-Up") * 35.0), deg(-m("Head Turn Left-Right") * 35.0), deg(m("Head Tilt Left-Right") * 30.0))

    # Arms (Left & Right). Under YZ-plane reflection, X rotation keeps the same sign on both sides.
    for side, sgn in (("Left", -1.0), ("Right", 1.0)):
        key_side = side.lower()
        out_sign = -sgn
        sh_du = m(f"{side} Shoulder Down-Up")
        sh_fb = m(f"{side} Shoulder Front-Back")
        rot[f"{key_side}Shoulder"] = euler_xyz_to_quat(0.0, deg(sgn * sh_fb * 15.0), deg(-sgn * sh_du * 18.0))

        arm_du = m(f"{side} Arm Down-Up")
        arm_fb = m(f"{side} Arm Front-Back")
        arm_tw = m(f"{side} Arm Twist In-Out")
        y_ang = deg(-sgn * (arm_fb - 0.31) * 75.0)
        z_ang = deg(sgn * (0.393 - arm_du) * 75.0)
        x_ang = deg(-arm_tw * 65.0)
        rot[f"{key_side}UpperArm"] = quat_mul(
            quat_mul(euler_xyz_to_quat(0.0, 0.0, z_ang), euler_xyz_to_quat(0.0, y_ang, 0.0)),
            euler_xyz_to_quat(x_ang, 0.0, 0.0),
        )

        fa_st = m(f"{side} Forearm Stretch")
        fa_tw = m(f"{side} Forearm Twist In-Out")
        elbow_bend = max(0.0, (1.0 - fa_st) * 0.5) * 135.0
        rot[f"{key_side}LowerArm"] = quat_mul(
            euler_xyz_to_quat(0.0, deg(sgn * elbow_bend), 0.0),
            euler_xyz_to_quat(deg(-fa_tw * 50.0), 0.0, 0.0),
        )

        h_du = m(f"{side} Hand Down-Up")
        h_io = m(f"{side} Hand In-Out")
        rot[f"{key_side}Hand"] = euler_xyz_to_quat(0.0, deg(sgn * h_io * 25.0), deg(-sgn * h_du * 45.0))

        # Fingers: Unity +1 is straight open (0 deg), -1 is closed (~85 deg)
        for finger in ("Index", "Middle", "Ring", "Little"):
            st1 = sample_curve(curves.get(f"{side}Hand.{finger}.1 Stretched"), t, -0.22)
            st2 = sample_curve(curves.get(f"{side}Hand.{finger}.2 Stretched"), t, -0.22)
            st3 = sample_curve(curves.get(f"{side}Hand.{finger}.3 Stretched"), t, -0.22)
            sp = sample_curve(curves.get(f"{side}Hand.{finger}.Spread"), t, 0.0)
            c1 = max(-8.0, min(88.0, (0.75 - st1) * 45.0))
            c2 = max(-8.0, min(92.0, (0.75 - st2) * 45.0 * 0.95))
            c3 = max(-8.0, min(85.0, (0.75 - st3) * 45.0 * 0.65))
            splay = max(-18.0, min(18.0, sp * 12.0))
            rot[f"{key_side}{finger}Proximal"] = euler_xyz_to_quat(0.0, deg(out_sign * splay), deg(-out_sign * c1))
            rot[f"{key_side}{finger}Intermediate"] = euler_xyz_to_quat(0.0, 0.0, deg(-out_sign * c2))
            rot[f"{key_side}{finger}Distal"] = euler_xyz_to_quat(0.0, 0.0, deg(-out_sign * c3))

        ts1 = sample_curve(curves.get(f"{side}Hand.Thumb.1 Stretched"), t, -0.15)
        ts2 = sample_curve(curves.get(f"{side}Hand.Thumb.2 Stretched"), t, -0.15)
        ts3 = sample_curve(curves.get(f"{side}Hand.Thumb.3 Stretched"), t, -0.15)
        tsp = sample_curve(curves.get(f"{side}Hand.Thumb.Spread"), t, 0.0)
        t1_c = max(0.0, min(1.0, (0.75 - ts1) * 0.55))
        t2_c = max(0.0, min(1.0, (0.75 - ts2) * 0.55))
        t3_c = max(0.0, min(1.0, (0.75 - ts3) * 0.55))
        rot[f"{key_side}ThumbMetacarpal"] = euler_xyz_to_quat(deg(-3.0 - 4.0 * t1_c), deg(out_sign * (6.0 + 14.0 * t1_c - tsp * 8.0)), deg(out_sign * (-5.0 - 11.0 * t1_c)))
        rot[f"{key_side}ThumbProximal"] = euler_xyz_to_quat(deg(-1.5 - 3.0 * t2_c), deg(out_sign * (4.0 + 12.0 * t2_c)), deg(out_sign * (-6.0 - 16.0 * t2_c)))
        rot[f"{key_side}ThumbDistal"] = euler_xyz_to_quat(0.0, deg(out_sign * (2.0 + 6.0 * t3_c)), deg(out_sign * (-4.0 - 12.0 * t3_c)))

    # Legs (Left & Right)
    for side, sgn in (("Left", -1.0), ("Right", 1.0)):
        key_side = side.lower()
        ul_fb = m(f"{side} Upper Leg Front-Back")
        ul_io = m(f"{side} Upper Leg In-Out")
        ul_tw = m(f"{side} Upper Leg Twist In-Out")
        rz = deg(-sgn * ul_io * 48.0)
        rx = deg((ul_fb - 0.60) * 75.0)
        ry = deg(-sgn * ul_tw * 58.0)
        rot[f"{key_side}UpperLeg"] = quat_mul(
            quat_mul(euler_xyz_to_quat(0.0, 0.0, rz), euler_xyz_to_quat(rx, 0.0, 0.0)),
            euler_xyz_to_quat(0.0, ry, 0.0),
        )

        ll_st = m(f"{side} Lower Leg Stretch")
        ll_tw = m(f"{side} Lower Leg Twist In-Out")
        knee_bend = max(0.0, (1.0 - ll_st) * 0.5) * 130.0
        rot[f"{key_side}LowerLeg"] = quat_mul(
            euler_xyz_to_quat(deg(knee_bend), 0.0, 0.0),
            euler_xyz_to_quat(0.0, deg(-sgn * ll_tw * 25.0), 0.0),
        )

        f_ud = m(f"{side} Foot Up-Down")
        f_tw = m(f"{side} Foot Twist In-Out")
        rot[f"{key_side}Foot"] = euler_xyz_to_quat(deg(-f_ud * 45.0), deg(-sgn * f_tw * 25.0), 0.0)

    # Full-body FK floor grounding using VRM 1.0 offsets (left = +X, right = -X)
    def add_v(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
        return (a[0] + b[0], a[1] + b[1], a[2] + b[2])

    p_pelvis = quat_rotate_vec(root_q, (0.0, -0.02, -0.02))
    q_sp = quat_mul(root_q, rot["spine"])
    q_ch = quat_mul(q_sp, rot["chest"])
    q_uc = quat_mul(q_ch, rot["upperChest"])
    p_uc = quat_rotate_vec(q_ch, (0.0, 0.26, 0.0))
    q_nk = quat_mul(q_uc, rot["neck"])
    q_hd = quat_mul(q_nk, rot["head"])
    p_hd = add_v(p_uc, quat_rotate_vec(q_nk, (0.0, 0.22, 0.0)))

    min_surface_y = min(p_pelvis[1] - 0.065, p_uc[1] - 0.075, p_hd[1] - 0.095)

    for key_side, xs in (("left", 1.0), ("right", -1.0)):
        q_sh = quat_mul(q_uc, rot[f"{key_side}Shoulder"])
        p_sh = add_v(p_uc, quat_rotate_vec(q_uc, (xs * 0.05, 0.24, 0.0)))
        q_ua = quat_mul(q_sh, rot[f"{key_side}UpperArm"])
        p_ua = add_v(p_sh, quat_rotate_vec(q_sh, (xs * 0.09, 0.0, 0.0)))
        q_la = quat_mul(q_ua, rot[f"{key_side}LowerArm"])
        p_el = add_v(p_ua, quat_rotate_vec(q_ua, (xs * 0.22, 0.0, 0.0)))
        p_hn = add_v(p_el, quat_rotate_vec(q_la, (xs * 0.21, 0.0, 0.0)))
        min_surface_y = min(min_surface_y, p_el[1] - 0.035, p_hn[1] - 0.030)

        p_hip = quat_rotate_vec(root_q, (xs * 0.088, -0.02, 0.0))
        q_ul = quat_mul(root_q, rot[f"{key_side}UpperLeg"])
        p_kn = add_v(p_hip, quat_rotate_vec(q_ul, (0.0, -0.36, 0.0)))
        q_ll = quat_mul(q_ul, rot[f"{key_side}LowerLeg"])
        p_ft = add_v(p_kn, quat_rotate_vec(q_ll, (0.0, -0.38, 0.0)))
        q_ft = quat_mul(q_ll, rot[f"{key_side}Foot"])
        p_to = add_v(p_ft, quat_rotate_vec(q_ft, (0.0, -0.04, 0.11)))
        min_surface_y = min(min_surface_y, p_kn[1] - 0.045, p_ft[1] - 0.070, p_to[1] - 0.020)

    if not is_float:
        ry = max(0.07, -min_surface_y)
    else:
        ry = max(0.45, -min_surface_y + 0.38)

    return rot, (rx, ry, rz)


def build_vrma_from_curves(
    name: str,
    curves: dict[str, list[tuple[float, float]]],
    raw_duration: float,
    is_float: bool = False,
) -> bytes:
    # Clamp static poses to 1.0 s loop and longer animations to <= 4.0 s
    duration = max(1.0, min(4.0, raw_duration if raw_duration > 0.05 else 1.0))
    n_frames = max(2, int(round(duration * FPS)) + 1)
    times = [min(duration, i / FPS) for i in range(n_frames)]

    bone_names = [b for b, _ in BONE_PARENTS]
    bone_idx = {b: i for i, b in enumerate(bone_names)}

    nodes: list[dict[str, Any]] = []
    for b, parent in BONE_PARENTS:
        node: dict[str, Any] = {"name": b}
        if b == "hips":
            node["translation"] = [0.0, REST_HIPS_Y, 0.0]
        children = [bone_idx[c] for c, p in BONE_PARENTS if p == b]
        if children:
            node["children"] = children
        nodes.append(node)

    rot_samples: dict[str, list[tuple[float, float, float, float]]] = {b: [] for b in bone_names}
    hips_pos_samples: list[tuple[float, float, float]] = []

    for t in times:
        sample_t = min(raw_duration, t) if raw_duration > 0.05 else 0.0
        rot, hpos = frame_from_curves(curves, sample_t, is_float=is_float)
        hips_pos_samples.append(hpos)
        for b in bone_names:
            rot_samples[b].append(rot[b])

    bin_buf = bytearray()
    buffer_views: list[dict[str, Any]] = []
    accessors: list[dict[str, Any]] = []

    def append_data(raw: bytes, comp_type: int, acc_type: str, count: int, vmin=None, vmax=None) -> int:
        while len(bin_buf) % 4 != 0:
            bin_buf.append(0)
        offset = len(bin_buf)
        bin_buf.extend(raw)
        bv_idx = len(buffer_views)
        buffer_views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})
        acc: dict[str, Any] = {"bufferView": bv_idx, "componentType": comp_type, "count": count, "type": acc_type}
        if vmin is not None:
            acc["min"] = vmin
        if vmax is not None:
            acc["max"] = vmax
        acc_idx = len(accessors)
        accessors.append(acc)
        return acc_idx

    time_acc = append_data(struct.pack(f"<{len(times)}f", *times), 5126, "SCALAR", len(times), [times[0]], [times[-1]])
    samplers: list[dict[str, Any]] = []
    channels: list[dict[str, Any]] = []

    def add_channel(node_i: int, path: str, out_acc: int) -> None:
        s_idx = len(samplers)
        samplers.append({"input": time_acc, "interpolation": "LINEAR", "output": out_acc})
        channels.append({"sampler": s_idx, "target": {"node": node_i, "path": path}})

    hips_flat = [c for p in hips_pos_samples for c in p]
    add_channel(bone_idx["hips"], "translation", append_data(struct.pack(f"<{len(hips_flat)}f", *hips_flat), 5126, "VEC3", len(times)))

    for b in bone_names:
        flat = [c for q in rot_samples[b] for c in q]
        add_channel(bone_idx[b], "rotation", append_data(struct.pack(f"<{len(flat)}f", *flat), 5126, "VEC4", len(times)))

    while len(bin_buf) % 4 != 0:
        bin_buf.append(0)

    gltf = {
        "asset": {"version": "2.0", "generator": "ai-vtuber/build-gogo-loco.py"},
        "extensionsUsed": ["VRMC_vrm_animation"],
        "extensions": {
            "VRMC_vrm_animation": {
                "specVersion": "1.0",
                "humanoid": {"humanBones": {b: {"node": bone_idx[b]} for b in bone_names}},
            }
        },
        "scene": 0,
        "scenes": [{"nodes": [0]}],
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
    return (
        struct.pack("<III", 0x46546C67, 2, total_len)
        + struct.pack("<II", len(json_bytes), 0x4E4F534A)
        + json_bytes
        + struct.pack("<II", len(bin_buf), 0x004E4942)
        + bytes(bin_buf)
    )


def main() -> int:
    if not POSES_DIR.exists():
        print(f"GoGo Loco poses directory not found: {POSES_DIR}")
        return 1
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    exported: list[dict[str, str]] = []
    for src_stem, slug_id, label, group in CURATED_POSES:
        src = POSES_DIR / f"{src_stem}.anim"
        if not src.exists():
            print(f"  skip missing: {src.name}")
            continue
        curves, raw_dur = parse_unity_anim_curves(src)
        glb = build_vrma_from_curves(slug_id, curves, raw_dur, is_float=(group == "float"))
        dst = OUT_DIR / f"{slug_id}.vrma"
        dst.write_bytes(glb)
        exported.append({"id": slug_id, "label": label, "group": group, "file": dst.name})

    catalog = {"groups": GROUPS, "poses": exported}
    cat_path = OUT_DIR / "gogo_catalog.json"
    cat_path.write_text(json.dumps(catalog, indent=2) + "\n", encoding="utf-8")
    print(f"Exported {len(exported)} GoGo Loco poses -> {cat_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
