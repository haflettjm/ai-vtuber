#!/usr/bin/env python3
"""Import VRChat .unitypackage avatars (Nillie & Sky) into VRM 1.0 + wardrobe manifests."""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import pathlib
import re
import struct
import subprocess
import sys
import tarfile
from typing import Any

from PIL import Image

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
AVATARS_ROOT = REPO_ROOT / "assets" / "avatars"

PACKAGES = {
    "nillie": {
        "pkg": (
            pathlib.Path.home() / "Downloads" / "NILLIE NSFW v2 by urgrandma.unitypackage"
            if (pathlib.Path.home() / "Downloads" / "NILLIE NSFW v2 by urgrandma.unitypackage").exists()
            else pathlib.Path.home() / "Downloads" / "Nova.unitypackage"
        ),
        "name": "Nillie (urgrandma)",
        "creator": "urgrandma",
        "vrm_file": "Nillie.vrm",
        "fbx_path": "Assets/NILLIE/NILLIE.fbx",
        "scene_path": "Assets/nillie.unity",
        "extract_prefixes": (
            "Assets/NILLIE/",
            "Assets/! Cosmos Stuff/",
            "Assets/nillie.unity",
            "Assets/Scarlett Hotdog Dick V4/",
            "Assets/!Wholesome/",
            "Assets/!Dismay Custom/Penetration Contact System/",
            "Assets/Dorm Bed/",
        ),
    },
    "sky": {
        "pkg": pathlib.Path.home() / "Downloads" / "Sky NSFW PC by corpsegore update 9-15-26.unitypackage",
        "name": "Sky (corpsegore)",
        "creator": "corpsegore",
        "vrm_file": "Sky.vrm",
        "fbx_path": "Assets/sky/SKY.fbx",
        "scene_path": "Assets/SKY.unity",
        "extract_prefixes": (
            "Assets/sky/",
            "Assets/! Cosmos Stuff/",
            "Assets/SKY.unity",
            "Assets/GoGo/GoLoco/Animations/Clips/",
            "Assets/GoGo/GoLoco/MainMenu/",
            "Assets/!Wholesome/",
        ),
    },
}

UNITY_TO_VRM_BONE = {
    "Hips": "hips",
    "Spine": "spine",
    "Chest": "chest",
    "UpperChest": "upper_chest",
    "Neck": "neck",
    "Head": "head",
    "LeftEye": "left_eye",
    "RightEye": "right_eye",
    "Jaw": "jaw",
    "LeftUpperLeg": "left_upper_leg",
    "LeftLowerLeg": "left_lower_leg",
    "LeftFoot": "left_foot",
    "LeftToes": "left_toes",
    "RightUpperLeg": "right_upper_leg",
    "RightLowerLeg": "right_lower_leg",
    "RightFoot": "right_foot",
    "RightToes": "right_toes",
    "LeftShoulder": "left_shoulder",
    "LeftUpperArm": "left_upper_arm",
    "LeftLowerArm": "left_lower_arm",
    "LeftHand": "left_hand",
    "RightShoulder": "right_shoulder",
    "RightUpperArm": "right_upper_arm",
    "RightLowerArm": "right_lower_arm",
    "RightHand": "right_hand",
    "Left Thumb Proximal": "left_thumb_metacarpal",
    "Left Thumb Intermediate": "left_thumb_proximal",
    "Left Thumb Distal": "left_thumb_distal",
    "Left Index Proximal": "left_index_proximal",
    "Left Index Intermediate": "left_index_intermediate",
    "Left Index Distal": "left_index_distal",
    "Left Middle Proximal": "left_middle_proximal",
    "Left Middle Intermediate": "left_middle_intermediate",
    "Left Middle Distal": "left_middle_distal",
    "Left Ring Proximal": "left_ring_proximal",
    "Left Ring Intermediate": "left_ring_intermediate",
    "Left Ring Distal": "left_ring_distal",
    "Left Little Proximal": "left_little_proximal",
    "Left Little Intermediate": "left_little_intermediate",
    "Left Little Distal": "left_little_distal",
    "Right Thumb Proximal": "right_thumb_metacarpal",
    "Right Thumb Intermediate": "right_thumb_proximal",
    "Right Thumb Distal": "right_thumb_distal",
    "Right Index Proximal": "right_index_proximal",
    "Right Index Intermediate": "right_index_intermediate",
    "Right Index Distal": "right_index_distal",
    "Right Middle Proximal": "right_middle_proximal",
    "Right Middle Intermediate": "right_middle_intermediate",
    "Right Middle Distal": "right_middle_distal",
    "Right Ring Proximal": "right_ring_proximal",
    "Right Ring Intermediate": "right_ring_intermediate",
    "Right Ring Distal": "right_ring_distal",
    "Right Little Proximal": "right_little_proximal",
    "Right Little Intermediate": "right_little_intermediate",
    "Right Little Distal": "right_little_distal",
}


def stream_extract(pkg: pathlib.Path, out_dir: pathlib.Path, prefixes: tuple[str, ...]) -> tuple[dict[str, str], dict[str, str]]:
    """Single-pass sequential extraction of relevant assets + global GUID index.
    Supports incremental prefix expansion via _extracted/.prefixes_v2.json.
    """
    ext_root = out_dir / "_extracted"
    marker = ext_root / ".prefixes_v2.json"
    wanted = list(prefixes)
    have_fbx = ext_root.exists() and any(p.suffix.lower() == ".fbx" for p in ext_root.rglob("*"))
    prev_prefixes: set[str] = set()
    if marker.exists():
        try:
            prev_prefixes = set(json.loads(marker.read_text(encoding="utf-8")))
        except Exception:
            prev_prefixes = set()

    if have_fbx and set(wanted).issubset(prev_prefixes):
        guid_to_path: dict[str, str] = {}
        for meta in ext_root.rglob("*.meta"):
            m = re.search(r"guid:\s*([0-9a-f]{32})", meta.read_text(encoding="utf-8", errors="replace"))
            if m:
                guid_to_path[m.group(1)] = str(meta.relative_to(ext_root))[:-5]
        path_to_guid = {p: g for g, p in guid_to_path.items()}
        return guid_to_path, path_to_guid

    missing_prefixes = tuple(p for p in wanted if p not in prev_prefixes) if have_fbx else prefixes
    print(f"  extracting prefixes: {missing_prefixes}")
    ext_root.mkdir(parents=True, exist_ok=True)
    guid_to_path: dict[str, str] = {}
    pending_blobs: dict[str, dict[str, bytes]] = {}

    def should_keep(asset_path: str) -> bool:
        return any(asset_path.startswith(pref) for pref in missing_prefixes)

    def flush_entry(g: str) -> None:
        p = guid_to_path.get(g)
        blobs = pending_blobs.get(g)
        if not p or not blobs:
            return
        if not should_keep(p):
            pending_blobs.pop(g, None)
            return
        dst = ext_root / p
        dst.parent.mkdir(parents=True, exist_ok=True)
        if "asset" in blobs:
            dst.write_bytes(blobs.pop("asset"))
        if "asset.meta" in blobs:
            dst.with_name(dst.name + ".meta").write_bytes(blobs.pop("asset.meta"))
        if not blobs:
            pending_blobs.pop(g, None)

    with tarfile.open(pkg, "r|gz") as tf:
        for m in tf:
            if not m.isfile() or "/" not in m.name:
                continue
            g, kind = m.name.split("/", 1)
            if kind == "pathname":
                p = tf.extractfile(m).read().decode("utf-8", "replace").splitlines()[0].strip()
                guid_to_path[g] = p
                flush_entry(g)
            elif kind in ("asset", "asset.meta"):
                known_p = guid_to_path.get(g)
                if known_p is not None and not should_keep(known_p):
                    continue
                data = tf.extractfile(m).read()
                pending_blobs.setdefault(g, {})[kind] = data
                flush_entry(g)

    marker.write_text(json.dumps(sorted(prev_prefixes | set(wanted)), indent=2) + "\n", encoding="utf-8")
    # Rebuild complete index across previously and newly extracted meta files
    for meta in ext_root.rglob("*.meta"):
        m = re.search(r"guid:\s*([0-9a-f]{32})", meta.read_text(encoding="utf-8", errors="replace"))
        if m:
            guid_to_path[m.group(1)] = str(meta.relative_to(ext_root))[:-5]
    path_to_guid = {p: g for g, p in guid_to_path.items()}
    return guid_to_path, path_to_guid


def extract_sps_sfx(ext_root: pathlib.Path, out_dir: pathlib.Path) -> list[dict[str, str]]:
    """Copy Wholesome SPS 3.0.1 .wav clips into assets/avatars/<id>/sfx/ and return UI descriptors."""
    sfx_dir = out_dir / "sfx"
    sfx_root = ext_root / "Assets" / "!Wholesome"
    if not sfx_root.exists():
        return []
    targets = {
        "in.wav": ("in.wav", "in", "In"),
        "out.wav": ("out.wav", "out", "Out"),
        "fingering3-out.wav": ("fingering.wav", "fingering", "Fingering"),
        "wetfuck2-clap.wav": ("clap1.wav", "clap1", "Clap 1"),
        "wetfuck4-clap.wav": ("clap2.wav", "clap2", "Clap 2"),
        "wetfuck5-clap.wav": ("clap3.wav", "clap3", "Clap 3"),
    }
    found: dict[str, pathlib.Path] = {}
    for p in sorted(sfx_root.rglob("*.wav")):
        low = p.name.lower()
        if low not in targets:
            continue
        prev = found.get(low)
        if prev is None or ("3.0.1" in str(p) and "3.0.1" not in str(prev)):
            found[low] = p
    if not found:
        return []
    sfx_dir.mkdir(parents=True, exist_ok=True)
    buttons: list[dict[str, str]] = []
    for src_name, (dst_name, btn_id, label) in targets.items():
        src = found.get(src_name)
        if not src:
            continue
        dst = sfx_dir / dst_name
        if not dst.exists() or dst.stat().st_size != src.stat().st_size:
            dst.write_bytes(src.read_bytes())
        buttons.append({"id": btn_id, "label": label, "file": dst_name})
    return buttons


def bake_decal_skin_texture(
    ext_root: pathlib.Path,
    tex_out_dir: pathlib.Path,
    base_rel: str | None,
    decal_rel: str | None,
    alpha: float = 0.85,
) -> str | None:
    """Alpha-composite a decal overlay (freckles, sweat, tattoos, blush) onto a base skin texture."""
    if not base_rel or not (ext_root / base_rel).exists():
        return None
    if not decal_rel or not (ext_root / decal_rel).exists():
        return bake_texture(ext_root, tex_out_dir, base_rel, None)
    key = f"decal|{base_rel}|{decal_rel}|{alpha:.2f}"
    h = hashlib.sha1(key.encode()).hexdigest()[:12]
    safe = re.sub(r"[^A-Za-z0-9_-]+", "_", pathlib.Path(decal_rel).stem)[:28]
    out_name = f"decal_{safe}_{h}.png"
    out_path = tex_out_dir / out_name
    if out_path.exists():
        return out_name
    base = Image.open(ext_root / base_rel).convert("RGBA")
    dec = Image.open(ext_root / decal_rel).convert("RGBA")
    if dec.size != base.size:
        dec = dec.resize(base.size, Image.Resampling.BILINEAR)
    if alpha < 0.999:
        r, g, b, a = dec.split()
        a = a.point(lambda v: int(v * alpha))
        dec = Image.merge("RGBA", (r, g, b, a))
    comp = Image.alpha_composite(base, dec)
    if max(comp.size) > 2048:
        comp.thumbnail((2048, 2048), Image.Resampling.LANCZOS)
    comp.save(out_path, "PNG", optimize=True)
    return out_name


def parse_unity_material(mat_path: pathlib.Path, guid_to_path: dict[str, str]) -> dict[str, Any]:
    txt = mat_path.read_text(encoding="utf-8", errors="replace")
    tex_envs: dict[str, str] = {}
    if "m_TexEnvs:" in txt:
        sec = txt.split("m_TexEnvs:", 1)[1].split("m_Floats:", 1)[0]
        for blk in sec.split("\n    - _")[1:]:
            tname = "_" + blk.splitlines()[0].strip().rstrip(":")
            mg = re.search(r"guid:\s*([0-9a-f]{32})", blk)
            if mg and mg.group(1) in guid_to_path:
                tex_envs[tname] = guid_to_path[mg.group(1)]

    floats: dict[str, float] = {}
    if "m_Floats:" in txt:
        sec = txt.split("m_Floats:", 1)[1].split("m_Colors:", 1)[0]
        for m in re.finditer(r"-\s*(_[A-Za-z0-9_]+):\s*([0-9.+-eE]+)", sec):
            floats[m.group(1)] = float(m.group(2))

    colors: dict[str, list[float]] = {}
    if "m_Colors:" in txt:
        sec = txt.split("m_Colors:", 1)[1]
        for m in re.finditer(
            r"-\s*(_[A-Za-z0-9_]+):\s*\{r:\s*([0-9.+-eE]+),\s*g:\s*([0-9.+-eE]+),\s*b:\s*([0-9.+-eE]+),\s*a:\s*([0-9.+-eE]+)\}",
            sec,
        ):
            colors[m.group(1)] = [float(m.group(2)), float(m.group(3)), float(m.group(4)), float(m.group(5))]

    return {"tex": tex_envs, "floats": floats, "colors": colors}


def bake_texture(
    ext_root: pathlib.Path,
    tex_out_dir: pathlib.Path,
    main_rel: str | None,
    mask_rel: str | None,
    invert_mask: bool = False,
) -> str | None:
    """Composite main texture + optional alpha/opacity mask into a cached RGBA PNG."""
    if not main_rel and not mask_rel:
        return None
    key = f"{main_rel or ''}|{mask_rel or ''}|{int(invert_mask)}"
    h = hashlib.sha1(key.encode()).hexdigest()[:12]
    stem_src = main_rel or mask_rel or "tex"
    safe_stem = re.sub(r"[^A-Za-z0-9_-]+", "_", pathlib.Path(stem_src).stem)[:36]
    out_name = f"{safe_stem}_{h}.png"
    out_path = tex_out_dir / out_name
    if out_path.exists():
        return out_name

    img: Image.Image | None = None
    if main_rel and (ext_root / main_rel).exists():
        img = Image.open(ext_root / main_rel).convert("RGBA")
    if mask_rel and (ext_root / mask_rel).exists():
        m = Image.open(ext_root / mask_rel).convert("L")
        if img is None:
            img = Image.new("RGBA", m.size, (255, 255, 255, 255))
        elif m.size != img.size:
            m = m.resize(img.size, Image.Resampling.BILINEAR)
        if invert_mask:
            m = Image.eval(m, lambda v: 255 - v)
        r, g, b, _ = img.split()
        img = Image.merge("RGBA", (r, g, b, m))

    if img is None:
        return None
    # Cap huge 4K textures at 2048px so WebGL VRAM stays fast and crisp
    if max(img.size) > 2048:
        img.thumbnail((2048, 2048), Image.Resampling.LANCZOS)
    img.save(out_path, "PNG", optimize=True)
    return out_name


def parse_body_scene_overrides(scene_path: pathlib.Path, fbx_guid: str, guid_to_path: dict[str, str]) -> tuple[dict[int, str], dict[int, float]]:
    txt = scene_path.read_text(encoding="utf-8", errors="replace")
    by_fid: dict[str, dict[str, Any]] = {}
    pat = re.compile(
        r"target:\s*\{fileID:\s*(-?\d+),\s*guid:\s*"
        + re.escape(fbx_guid)
        + r"[^}]*\}\s*\n\s*propertyPath:\s*([^\n]+)\s*\n\s*value:\s*([^\n]*)\s*\n\s*objectReference:\s*\{fileID:\s*(-?\d+)(?:,\s*guid:\s*([0-9a-f]{32}))?"
    )
    for fid, prop, val, _ofid, og in pat.findall(txt):
        entry = by_fid.setdefault(fid, {"mats": {}, "bs": {}})
        p = prop.strip()
        if p.startswith("m_Materials.Array.data[") and og and og in guid_to_path:
            idx = int(p.split("[")[1].split("]")[0])
            entry["mats"][idx] = guid_to_path[og]
        elif p.startswith("m_BlendShapeWeights.Array.data["):
            idx = int(p.split("[")[1].split("]")[0])
            try:
                entry["bs"][idx] = float(val.strip())
            except ValueError:
                pass

    # Body is the target with the most blendShape overrides (or >=5 material slots)
    best_fid = None
    best_score = -1
    for fid, info in by_fid.items():
        score = len(info["bs"]) * 10 + len(info["mats"])
        if score > best_score and len(info["mats"]) >= 4:
            best_score = score
            best_fid = fid
    if best_fid is None:
        return {}, {}
    return by_fid[best_fid]["mats"], by_fid[best_fid]["bs"]


def parse_fbx_human_bones(fbx_meta: pathlib.Path) -> dict[str, str]:
    txt = fbx_meta.read_text(encoding="utf-8", errors="replace")
    out: dict[str, str] = {}
    for bname, hname in re.findall(r"boneName:\s*([^\n]+)\s*\n\s*humanName:\s*([^\n]+)", txt):
        vrm_key = UNITY_TO_VRM_BONE.get(hname.strip())
        if vrm_key:
            out[vrm_key] = bname.strip()
    return out


def build_nillie_manifest(
    ext_root: pathlib.Path,
    tex_out_dir: pathlib.Path,
    guid_to_path: dict[str, str],
    has_hotdog: bool,
    has_bed: bool = False,
    sfx_buttons: list[dict[str, str]] | None = None,
) -> dict[str, Any]:
    def mat_tex(mat_rel: str) -> str | None:
        mp = ext_root / mat_rel
        if not mp.exists():
            return None
        info = parse_unity_material(mp, guid_to_path)
        return bake_texture(ext_root, tex_out_dir, info["tex"].get("_MainTex"), info["tex"].get("_AlphaMask"))

    def tex_direct(tex_rel: str, mask_rel: str | None = None) -> str | None:
        if not (ext_root / tex_rel).exists():
            return None
        return bake_texture(ext_root, tex_out_dir, tex_rel, mask_rel)

    skin_opts = []
    for i, (lbl, face_m, body_m) in enumerate([
        ("Fair", "Assets/NILLIE/skin/head/Face.mat", "Assets/NILLIE/skin/body/Body.mat"),
        ("Warm", "Assets/NILLIE/skin/head/Face 1.mat", "Assets/NILLIE/skin/body/Body 1.mat"),
        ("Tan", "Assets/NILLIE/skin/head/Face 2.mat", "Assets/NILLIE/skin/body/Body 2.mat"),
        ("Deep", "Assets/NILLIE/skin/head/Face 3.mat", "Assets/NILLIE/skin/body/Body 3.mat"),
        ("Cocoa", "Assets/NILLIE/skin/head/Face 4.mat", "Assets/NILLIE/skin/body/Body 4.mat"),
    ]):
        ft, bt = mat_tex(face_m), mat_tex(body_m)
        skin_opts.append({
            "id": lbl.lower(),
            "label": lbl,
            "osc_value": i,
            "textures": [t for t in [
                {"mesh": "Body", "slot": 0, "file": ft} if ft else None,
                {"mesh": "Body", "slot": 5, "file": bt} if bt else None,
            ] if t],
        })

    hair_files = [
        ("Black", "Assets/NILLIE/Hair Colors/Black/1.mat"),
        ("Ash", "Assets/NILLIE/Hair Colors/Black/2.mat"),
        ("Pink Fade", "Assets/NILLIE/Hair Colors/Black/3.mat"),
        ("Lilac", "Assets/NILLIE/Hair Colors/Black/4.mat"),
        ("Silver", "Assets/NILLIE/Hair Colors/Black/5.mat"),
        ("Rose", "Assets/NILLIE/Hair Colors/Black/6.mat"),
        ("Plum", "Assets/NILLIE/Hair Colors/Black/7.mat"),
    ]
    hair_meshes = ["4 COIL PIGTAILS", "4 COIL PIGTAILS S", "4 LONG HAIR", "4 LONG HAIR S", "4 SHORT HAIR", "4 SHORT HAIR S", "4 STRAIGHT PIGTAILS", "4 STRAIGHT PIGTAILS S", "7 CAT EARS"]
    hair_opts = []
    for i, (lbl, mrel) in enumerate(hair_files):
        tf = mat_tex(mrel)
        if tf:
            hair_opts.append({
                "id": lbl.lower().replace(" ", "_"),
                "label": lbl,
                "osc_value": i,
                "textures": [{"mesh": m, "slot": 0, "file": tf} for m in hair_meshes],
            })

    cloth_main1 = [
        ("Black", "Assets/NILLIE/clothes/comfy set/1 1.mat"),
        ("White", "Assets/NILLIE/clothes/comfy set/1 2.mat"),
        ("Pink", "Assets/NILLIE/clothes/comfy set/1 3.mat"),
    ]
    cloth_opts = []
    for i, (lbl, mrel) in enumerate(cloth_main1):
        tf = mat_tex(mrel)
        if tf:
            cloth_opts.append({
                "id": lbl.lower(),
                "label": lbl,
                "osc_value": i,
                "textures": [{"mesh": m, "slot": 0, "file": tf} for m in ["1 BAGGY TOP", "2 SHORTS"]],
            })

    eye_opts = [
        {"id": "cyan", "label": "Cyan", "osc_value": 0, "textures": [t for t in [
            {"mesh": "Body", "slot": 3, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-32.png")},
            {"mesh": "Body", "slot": 4, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-32.png")},
        ] if t.get("file")]},
        {"id": "pink", "label": "Pink", "osc_value": 1, "textures": [t for t in [
            {"mesh": "Body", "slot": 3, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-21.png")},
            {"mesh": "Body", "slot": 4, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-21.png")},
        ] if t.get("file")]},
        {"id": "hetero", "label": "Heterochromia", "osc_value": 2, "textures": [t for t in [
            {"mesh": "Body", "slot": 3, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-21.png")},
            {"mesh": "Body", "slot": 4, "file": tex_direct("Assets/NILLIE/skin/Eyes/Kitty_Eye-32.png")},
        ] if t.get("file")]},
    ]

    lashes_opts = []
    for i, (lbl, mrel) in enumerate([
        ("Classic", "Assets/NILLIE/skin/Eye Lashes 1.mat"),
        ("Full", "Assets/NILLIE/skin/Eye Lashes 2.mat"),
        ("Wispy", "Assets/NILLIE/skin/Eye Lashes 3.mat"),
    ]):
        tf = mat_tex(mrel)
        if tf:
            lashes_opts.append({"id": lbl.lower(), "label": lbl, "osc_value": i, "textures": [{"mesh": "Body", "slot": 2, "file": tf}]})

    sclera_opts = [
        {"id": "white", "label": "White", "osc_value": 0, "colors": [{"mesh": "Body", "slot": 7, "color": [1.0, 1.0, 1.0]}]},
        {"id": "black", "label": "Black", "osc_value": 1, "colors": [{"mesh": "Body", "slot": 7, "color": [0.06, 0.06, 0.08]}]},
    ]

    tattoo_tex = bake_decal_skin_texture(
        ext_root,
        tex_out_dir,
        "Assets/NILLIE/skin/body/Base Color1.png",
        "Assets/NILLIE/skin/body/Vicious_Vampy_Tats-10.png",
        alpha=0.85,
    )
    blush_tex = bake_decal_skin_texture(
        ext_root,
        tex_out_dir,
        "Assets/NILLIE/skin/body/Base Color1.png",
        "Assets/NILLIE/skin/body/Blush 1 - Egirl  & Fantasy.png",
        alpha=0.7,
    )

    hotdog_skin_opts = []
    if has_hotdog:
        for i, (lbl, trel) in enumerate([
            ("Light", "Assets/Scarlett Hotdog Dick V4/Dependencies/Textures/Scarlett PP New Textures/Scarlett Hotdog PP Light New.png"),
            ("Tanned", "Assets/Scarlett Hotdog Dick V4/Dependencies/Textures/Old Textures for Edits/Scarlett Hotdog PP Tanned New.png"),
            ("Dark", "Assets/Scarlett Hotdog Dick V4/Dependencies/Textures/Scarlett PP New Textures/Scarlett Hotdog PP Light New.png"),
        ]):
            tf = tex_direct(trel)
            if tf:
                opt: dict[str, Any] = {"id": lbl.lower(), "label": lbl, "osc_value": i, "textures": [{"mesh": "8 HOTDOG", "slot": 0, "file": tf}]}
                if lbl == "Dark":
                    opt["tint"] = [0.48, 0.34, 0.28]
                hotdog_skin_opts.append(opt)

    all_meshes = [
        "1 BAGGY TOP", "1 FRILLY BRA", "1 TUBE TOP",
        "2 FRILLY PANTIES", "2 PANTIES SPIKED", "2 SHORTS",
        "3 JACKET", "3 LONG SLEEVES", "3 SLEEVES", "3 TURTLE NECK",
        "4 COIL PIGTAILS", "4 COIL PIGTAILS S", "4 LONG HAIR", "4 LONG HAIR S",
        "4 SHORT HAIR", "4 SHORT HAIR S", "4 STRAIGHT PIGTAILS", "4 STRAIGHT PIGTAILS S",
        "5 CHOKER", "5 COLLAR", "5 EYEPATCH", "5 GLASSES THICK", "5 HEAD BOW",
        "5 LEG GARTERS", "5 MAID CAP", "5 PAW HANDS", "5 SHADOW", "5 SLEEPING MASK",
        "5 STOCKINGS", "6 HEELS", "6 PAW SLIPPERS", "7 CAT EARS", "7 CAT TAIL",
    ]
    if has_hotdog:
        all_meshes.append("8 HOTDOG")
    if has_bed:
        all_meshes.append("9 DORM BED")

    defaults: dict[str, Any] = {
        "hair": "straight_pigtails",
        "top": "baggy",
        "outerwear": "jacket",
        "bottom_undies": "frilly_panties",
        "shorts": True,
        "shoes": "heels",
        "stockings": True,
        "choker": True,
        "collar": False,
        "eyepatch": False,
        "glasses": False,
        "headbow": False,
        "leg_garters": True,
        "maid_cap": False,
        "paw_hands": False,
        "sleep_mask": False,
        "face_shadow": False,
        "cat_ears": True,
        "cat_tail": True,
        "hotdog": False,
        "hotdog_skin": "light",
        "hotdog_size": 0.5,
        "hotdog_girth": 0.0,
        "hotdog_tip": 0.0,
        "hotdog_balls": 0.0,
        "hotdog_stroke": 0.0,
        "hotdog_show_pussy": False,
        "hotdog_wet": False,
        "hotdog_throb": False,
        "hotdog_climax": False,
        "pcs_enabled": False,
        "sps_sfx_enabled": True,
        "dorm_bed": False,
        "dorm_bed_color": "pink",
        "skin_tone": "fair",
        "body_tattoos": False,
        "body_blush": False,
        "skin_wet": False,
        "hair_color": "ash",
        "clothes_color": "black",
        "eye_color": "hetero",
        "lashes": "wispy",
        "sclera": "white",
        "chest_size": 0.5,
        "flat_chest": False,
        "chubby": 0.0,
        "butt_size": 0.5,
        "thighs": 0.0,
        "soft_tummy": 0.0,
        "elf_ears": 0.0,
        "hair_hue": 0.0,
        "eye_hue": 0.0,
        "clothes_hue": 0.0,
        "ear_idle": True,
        "tail_idle": True,
        "auto_blinks": True,
        "gestures_toggle": True,
        "ft_eye_sync": True,
        "vrchat_face": "auto",
    }

    categories: dict[str, Any] = {
        "closet": [
            {"key": "top", "label": "Top", "type": "select", "osc_param": "Togs/Tops", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "baggy", "label": "Baggy Top", "osc_value": 1, "meshes": ["1 BAGGY TOP"]},
                {"id": "tube", "label": "Tube Top", "osc_value": 2, "meshes": ["1 TUBE TOP"]},
                {"id": "frilly_bra", "label": "Frilly Bra", "osc_value": 3, "meshes": ["1 FRILLY BRA"]},
            ]},
            {"key": "outerwear", "label": "Outerwear", "type": "select", "osc_param": "Togs/Outerwear", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "jacket", "label": "Jacket", "osc_value": 1, "meshes": ["3 JACKET"]},
                {"id": "sleeves", "label": "Sleeves", "osc_value": 2, "meshes": ["3 SLEEVES"]},
                {"id": "long_sleeves", "label": "Long Sleeves", "osc_value": 3, "meshes": ["3 LONG SLEEVES"]},
                {"id": "turtle_neck", "label": "Turtle Neck", "osc_value": 4, "meshes": ["3 TURTLE NECK"]},
            ]},
            {"key": "bottom_undies", "label": "Underwear", "type": "select", "osc_param": "Togs/Bottoms", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "frilly_panties", "label": "Frilly Panties", "osc_value": 1, "meshes": ["2 FRILLY PANTIES"]},
                {"id": "spiked_panties", "label": "Spiked Panties", "osc_value": 2, "meshes": ["2 PANTIES SPIKED"]},
            ]},
            {"key": "shorts", "label": "Shorts", "type": "toggle", "osc_param": "Togs/Bottoms/Shorts", "osc_type": "bool", "meshes": ["2 SHORTS"]},
            {"key": "shoes", "label": "Shoes", "type": "select", "osc_param": "Togs/Shoes", "osc_type": "int", "options": [
                {"id": "none", "label": "Barefoot", "osc_value": 0, "meshes": []},
                {"id": "heels", "label": "Heels", "osc_value": 1, "meshes": ["6 HEELS"]},
                {"id": "paw_slippers", "label": "Paw Slippers", "osc_value": 2, "meshes": ["6 PAW SLIPPERS"]},
            ]},
            {"key": "stockings", "label": "Stockings", "type": "toggle", "osc_param": "Togs/Shoes/Stockings", "osc_type": "bool", "meshes": ["5 STOCKINGS"]},
            {"key": "leg_garters", "label": "Leg Garters", "type": "toggle", "osc_param": "Togs/Accs/Leg Garters", "osc_type": "bool", "meshes": ["5 LEG GARTERS"]},
            {"key": "choker", "label": "Choker", "type": "toggle", "osc_param": "Togs/Accs/Choker", "osc_type": "bool", "meshes": ["5 CHOKER"]},
            {"key": "collar", "label": "Collar", "type": "toggle", "osc_param": "Togs/Accs/Collar", "osc_type": "bool", "meshes": ["5 COLLAR"]},
            {"key": "glasses", "label": "Glasses", "type": "toggle", "osc_param": "Togs/Accs/Glasses", "osc_type": "bool", "meshes": ["5 GLASSES THICK"]},
            {"key": "eyepatch", "label": "Eyepatch", "type": "toggle", "osc_param": "Togs/Accs/Eyepatch", "osc_type": "bool", "meshes": ["5 EYEPATCH"]},
            {"key": "headbow", "label": "Headbow", "type": "toggle", "osc_param": "Togs/Accs/Headbow", "osc_type": "bool", "meshes": ["5 HEAD BOW"]},
            {"key": "maid_cap", "label": "Maid Cap", "type": "toggle", "osc_param": "Togs/Accs/Maid Cap", "osc_type": "bool", "meshes": ["5 MAID CAP"]},
            {"key": "paw_hands", "label": "Paw Hands", "type": "toggle", "osc_param": "Togs/Accs/Paw Hands", "osc_type": "bool", "meshes": ["5 PAW HANDS"]},
            {"key": "sleep_mask", "label": "Sleep Mask", "type": "toggle", "osc_param": "Togs/Accs/Sleep Mask", "osc_type": "bool", "meshes": ["5 SLEEPING MASK"]},
            {"key": "face_shadow", "label": "Face Shadow", "type": "toggle", "osc_param": "Togs/Accs/Shadow", "osc_type": "bool", "meshes": ["5 SHADOW"]},
        ],
        "body": [
            {"key": "hair", "label": "Hairstyle", "type": "select", "osc_param": "Togs/Hair", "osc_type": "int", "options": [
                {"id": "straight_pigtails", "label": "Straight Pigtails", "osc_value": 0, "meshes": ["4 STRAIGHT PIGTAILS", "4 STRAIGHT PIGTAILS S"]},
                {"id": "coil_pigtails", "label": "Coil Pigtails", "osc_value": 1, "meshes": ["4 COIL PIGTAILS", "4 COIL PIGTAILS S"]},
                {"id": "long", "label": "Long Hair", "osc_value": 2, "meshes": ["4 LONG HAIR", "4 LONG HAIR S"]},
                {"id": "short", "label": "Short Hair", "osc_value": 3, "meshes": ["4 SHORT HAIR", "4 SHORT HAIR S"]},
            ]},
            {"key": "cat_ears", "label": "Cat Ears", "type": "toggle", "osc_param": "Togs/Species/Ears", "osc_type": "bool", "meshes": ["7 CAT EARS"]},
            {"key": "cat_tail", "label": "Cat Tail", "type": "toggle", "osc_param": "Togs/Species/Tail", "osc_type": "bool", "meshes": ["7 CAT TAIL"]},
            {"key": "flat_chest", "label": "Flat Chest", "type": "toggle", "osc_param": "Extras/Chest/Flat", "osc_type": "bool", "blendshapes": {"FLAT CHEST": 1.0}},
            {"key": "chest_size", "label": "Chest Size", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "Extras/Chest/Slider", "osc_type": "float", "bipolar": ["Boobs -", "Boobs+"]},
            {"key": "chubby", "label": "Chubby", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "Extras/Chest/Chubby", "osc_type": "float", "blendshape": "chubby"},
            {"key": "butt_size", "label": "Butt Size", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "bipolar": ["Butt -", "Butt +"]},
            {"key": "thighs", "label": "Thighs +", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Thigh +"},
            {"key": "soft_tummy", "label": "Soft Tummy", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Soft Tummy"},
            {"key": "elf_ears", "label": "Elf Ears", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Ears - Elf 1"},
        ],
        "colors": [
            {"key": "skin_tone", "label": "Skin Tone", "type": "select", "osc_param": "Mats/Body/Skin/Tone", "osc_type": "int", "options": skin_opts},
            {"key": "hair_color", "label": "Hair Color", "type": "select", "osc_param": "Mats/Body/Hair/Prime/Color", "osc_type": "int", "options": hair_opts},
            {"key": "hair_hue", "label": "Hair Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Body/Hair/Prime/Hue", "osc_type": "float", "hue_meshes": hair_meshes},
            {"key": "eye_color", "label": "Eye Color", "type": "select", "osc_param": "Mats/Body/Eyes/Left/Color", "osc_type": "int", "options": eye_opts},
            {"key": "eye_hue", "label": "Eye Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Body/Eyes/Left/Hue", "osc_type": "float", "hue_meshes": ["Body"], "hue_slots": [3, 4]},
            {"key": "lashes", "label": "Lashes", "type": "select", "osc_param": "Mats/Body/Eyes/Lashes/Color", "osc_type": "int", "options": lashes_opts},
            {"key": "sclera", "label": "Sclera", "type": "select", "osc_param": "Mats/Body/Eyes/Sclera", "osc_type": "int", "options": sclera_opts},
            {"key": "clothes_color", "label": "Clothes Color", "type": "select", "osc_param": "Mats/Clothes/Main 2", "osc_type": "int", "options": cloth_opts},
            {"key": "clothes_hue", "label": "Clothes Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Clothes/Hue", "osc_type": "float", "hue_meshes": ["1 BAGGY TOP", "1 TUBE TOP", "1 FRILLY BRA", "2 SHORTS", "2 FRILLY PANTIES", "3 JACKET", "5 STOCKINGS", "6 HEELS"]},
            {"key": "body_tattoos", "label": "Tattoos", "type": "toggle", "osc_param": "Mats/Body/Skin/Tats", "osc_type": "bool", "textures": ([{"mesh": "Body", "slot": 5, "file": tattoo_tex}] if tattoo_tex else [])},
            {"key": "body_blush", "label": "Body Blush", "type": "toggle", "osc_param": "Mats/Body/Skin/Blush", "osc_type": "bool", "textures": ([{"mesh": "Body", "slot": 5, "file": blush_tex}] if blush_tex else [])},
            {"key": "skin_wet", "label": "Wet Skin", "type": "toggle", "osc_param": "Mats/Body/Skin/Wet", "osc_type": "bool", "wet_meshes": ["Body"]},
        ],
        "sps": [
            {"key": "pcs_enabled", "label": "Dismay PCS", "type": "toggle", "osc_param": "PCS/Enable", "osc_type": "bool"},
            {"key": "sps_sfx_enabled", "label": "Wholesome SFX", "type": "toggle", "osc_param": "Wholesome/SFX", "osc_type": "bool"},
        ] + (
            [
                {"key": "hotdog", "label": "Hotdog V4", "type": "toggle", "osc_param": "ScarlettHotdog/Enable", "osc_type": "bool", "meshes": ["8 HOTDOG"]},
                {"key": "hotdog_skin", "label": "PP Skin", "type": "select", "osc_param": "ScarlettHotdog/Skin", "osc_type": "int", "options": hotdog_skin_opts},
                {"key": "hotdog_size", "label": "PP Size", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "ScarlettHotdog/Size", "osc_type": "float", "blendshape": "Bigger Shaft"},
                {"key": "hotdog_girth", "label": "PP Girth", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "ScarlettHotdog/Girth", "osc_type": "float", "blendshape": "Shaft Rounder"},
                {"key": "hotdog_tip", "label": "Bigger Tip", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "ScarlettHotdog/Tip", "osc_type": "float", "blendshape": "Tip Bigger"},
                {"key": "hotdog_balls", "label": "Bigger Balls", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "ScarlettHotdog/Balls", "osc_type": "float", "blendshape": "BallsBig"},
                {"key": "hotdog_stroke", "label": "Stroke", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "ScarlettHotdog/Stroke", "osc_type": "float", "blendshape": "Stroke"},
                {"key": "hotdog_show_pussy", "label": "Show Pussy", "type": "toggle", "osc_param": "ScarlettHotdog/ShowPussy", "osc_type": "bool", "blendshapes": {"Show Pussy": 1.0}},
                {"key": "hotdog_wet", "label": "Wetness", "type": "toggle", "osc_param": "ScarlettHotdog/Wet", "osc_type": "bool", "wet_meshes": ["8 HOTDOG"]},
                {"key": "hotdog_throb", "label": "Throb Anim", "type": "toggle", "osc_param": "ScarlettHotdog/Throb", "osc_type": "bool"},
                {"key": "hotdog_climax", "label": "Climax Pulse", "type": "toggle", "osc_param": "ScarlettHotdog/Climax", "osc_type": "bool"},
            ] if has_hotdog else []
        ) + (
            [{"key": "sfx_buttons", "label": "SPS SFX", "type": "sfx", "buttons": sfx_buttons}]
            if sfx_buttons else []
        ),
        "props": (
            [
                {"key": "dorm_bed", "label": "Dorm Bed", "type": "toggle", "osc_param": "Props/DormBed", "osc_type": "bool", "meshes": ["9 DORM BED"]},
                {"key": "dorm_bed_color", "label": "Bed Color", "type": "select", "osc_param": "Props/DormBed/Color", "osc_type": "int", "options": [
                    {"id": lbl.lower(), "label": lbl, "osc_value": i, "textures": [t for t in [
                        {"mesh": "9 DORM BED", "slot": 0, "file": tex_direct(f"Assets/Dorm Bed/Materials/Textures/{bed_tex}")},
                        {"mesh": "9 DORM BED", "slot": 1, "file": tex_direct(f"Assets/Dorm Bed/Materials/Textures/{em_tex}")},
                    ] if t.get("file")]}
                    for i, (lbl, bed_tex, em_tex) in enumerate([
                        ("Pink", "All Pink.jpg", "Pink Emission.jpg"),
                        ("Cherry", "Cherry Bed.jpg", "Cherry Emission.jpg"),
                        ("Purple", "Purple Bed.jpg", "Purple Emission.jpg"),
                        ("Green", "Green Dorm Bed.jpg", "Green Emission.jpg"),
                        ("Orange", "Orange Bed.jpg", "Orange Emission.jpg"),
                        ("Paw", "Paw Pattern.jpg", "Paw Emission.jpg"),
                    ])
                ]},
            ] if has_bed else []
        ),
        "vrchat": [
            {"key": "ear_idle", "label": "Ear Idle", "type": "toggle", "osc_param": "Extras/Idles/Ears", "osc_type": "bool"},
            {"key": "tail_idle", "label": "Tail Idle", "type": "toggle", "osc_param": "Extras/Idles/Tail", "osc_type": "bool"},
            {"key": "auto_blinks", "label": "Auto Blinks", "type": "toggle", "osc_param": "Extras/Idles/Blinks", "osc_type": "bool"},
            {"key": "gestures_toggle", "label": "Hand Gestures", "type": "toggle", "osc_param": "Extras/Gestures", "osc_type": "bool"},
            {"key": "ft_eye_sync", "label": "FT Eye Sync", "type": "toggle", "osc_param": "Extras/FTEyeSync", "osc_type": "bool"},
            {"key": "vrchat_face", "label": "Hand Gesture Face", "type": "select", "osc_param": "GestureLeft", "osc_type": "int", "options": [
                {"id": "auto", "label": "Auto (AI)", "osc_value": 0},
                {"id": "fist", "label": "Fist (Smirk)", "osc_value": 1},
                {"id": "open", "label": "Open (Happy)", "osc_value": 2},
                {"id": "point", "label": "Point (Surprise)", "osc_value": 3},
                {"id": "peace", "label": "Peace (Wink)", "osc_value": 4},
                {"id": "rock", "label": "Rock (Angry)", "osc_value": 5},
                {"id": "gun", "label": "Gun (Sad)", "osc_value": 6},
                {"id": "thumbs_up", "label": "Thumbs Up (Grin)", "osc_value": 7},
            ]},
        ],
    }

    category_labels = {
        "closet": "Closet",
        "body": "Body",
        "colors": "Colors",
        "sps": "SPS / SFX",
        "vrchat": "VRChat",
    }
    if has_bed:
        category_labels["props"] = "Props"

    return {
        "id": "nillie",
        "name": "Nillie (urgrandma)",
        "creator": "urgrandma",
        "vrm_file": "Nillie.vrm",
        "all_meshes": all_meshes,
        "always_visible": ["Body"],
        "ear_bones": ["Ear_L", "Ear_R", "CatEar_L", "CatEar_R", "Ear1_L", "Ear1_R"],
        "tail_bones": ["Tail", "Tail_1", "Tail_2", "Tail_3", "Tail_4", "Tail1", "Tail2", "Tail3", "Tail4"],
        "fit_rules": [
            {"when_key": "stockings", "equals": True, "blendshapes": {"STOCKINGS": 1.0, "_Shrink_Calves": 1.0}, "mesh_blendshapes": {"5 LEG GARTERS": {"5 STOCKINGS under": 1.0}}},
            {"when_key": "shoes", "equals": "none", "blendshapes": {"Flat Foot": 1.0, "flat foot": 1.0}},
            {"when_key": "shoes", "equals": "paw_slippers", "blendshapes": {"Flat Foot": 1.0, "flat foot": 1.0, "_Shrink_Feet": 0.85}},
            {"when_key": "shoes", "equals": "heels", "blendshapes": {"Flat Foot": 0.0, "flat foot": 0.0, "BOOTS": 0.5, "_Shrink_Feet": 0.85}},
            {"when_key": "shorts", "equals": True, "blendshapes": {"2 SHORTS": 1.0, "_Shrink_Pelvis": 0.85}},
            {"when_key": "leg_garters", "equals": True, "blendshapes": {"5 LEG GARTERS": 1.0}},
            {"when_key": "outerwear", "equals": "jacket", "blendshapes": {"3 JACKET": 1.0, "JACKET": 1.0, "_Shrink_UpperArms": 0.8}},
            {"when_key": "outerwear", "equals": "turtle_neck", "blendshapes": {"3 TURTLE NECK": 1.0, "_Shrink_Torso": 0.7}, "mesh_blendshapes": {"5 PAW HANDS": {"no fur": 1.0}}},
            {"when_key": "outerwear", "equals": "long_sleeves", "blendshapes": {"3 LONG SLEEVES": 1.0, "_Shrink_Forearms": 0.8}, "mesh_blendshapes": {"5 PAW HANDS": {"no fur": 1.0}}},
            {"when_key": "top", "equals": "baggy", "blendshapes": {"1 BAGGY TOP": 1.0, "_Shrink_Torso": 0.7}, "hide_meshes": ["3 SLEEVES", "3 LONG SLEEVES"]},
            {"when": "top == 'baggy' && outerwear == 'jacket'", "mesh_blendshapes": {"3 JACKET": {"1 BAGGY TOP": 1.0}}},
            {"when_key": "top", "equals": "tube", "blendshapes": {"1 TUBE TOP": 1.0, "_Shrink_Torso": 0.5}},
            {"when_key": "top", "equals": "frilly_bra", "blendshapes": {"1 FRILLY BRA": 1.0}},
            {"when_key": "paw_hands", "equals": True, "blendshapes": {"CAT PAWS": 1.0}},
            {"when_key": "maid_cap", "equals": True, "blendshapes": {"Maid Cap": 1.0}},
        ],
        "presets": [
            {"id": "default", "label": "Default", "values": {"top": "baggy", "outerwear": "jacket", "bottom_undies": "frilly_panties", "shorts": True, "shoes": "heels", "stockings": True, "leg_garters": True, "choker": True, "paw_hands": False}},
            {"id": "street", "label": "Street", "values": {"top": "tube", "outerwear": "sleeves", "bottom_undies": "spiked_panties", "shorts": True, "shoes": "heels", "stockings": True, "choker": True, "glasses": True}},
            {"id": "cozy", "label": "Cozy", "values": {"top": "baggy", "outerwear": "long_sleeves", "bottom_undies": "frilly_panties", "shorts": False, "shoes": "paw_slippers", "stockings": True, "paw_hands": True, "sleep_mask": True}},
            {"id": "lingerie", "label": "Lingerie", "values": {"top": "frilly_bra", "outerwear": "none", "bottom_undies": "frilly_panties", "shorts": False, "shoes": "heels", "stockings": True, "leg_garters": True, "collar": True}},
            {"id": "bare", "label": "Bare / NSFW", "values": {"top": "none", "outerwear": "none", "bottom_undies": "none", "shorts": False, "shoes": "none", "stockings": False, "leg_garters": False, "paw_hands": False, "choker": False, "collar": False}},
        ],
        "defaults": defaults,
        "category_labels": category_labels,
        "categories": categories,
    }


def build_sky_manifest(
    ext_root: pathlib.Path,
    tex_out_dir: pathlib.Path,
    guid_to_path: dict[str, str],
    sfx_buttons: list[dict[str, str]] | None = None,
) -> dict[str, Any]:
    def mat_tex(mat_rel: str) -> str | None:
        mp = ext_root / mat_rel
        if not mp.exists():
            return None
        info = parse_unity_material(mp, guid_to_path)
        return bake_texture(ext_root, tex_out_dir, info["tex"].get("_MainTex"), info["tex"].get("_AlphaMask"))

    def tex_direct(tex_rel: str) -> str | None:
        if not (ext_root / tex_rel).exists():
            return None
        return bake_texture(ext_root, tex_out_dir, tex_rel, None)

    skin_opts = []
    for i, (lbl, head_m, body_m) in enumerate([
        ("Fair", "Assets/sky/skin/head/head 1.mat", "Assets/sky/skin/body/body 1.mat"),
        ("Warm", "Assets/sky/skin/head/head 2.mat", "Assets/sky/skin/body/body 2.mat"),
        ("Tan", "Assets/sky/skin/head/head 3.mat", "Assets/sky/skin/body/body 3.mat"),
        ("Deep", "Assets/sky/skin/head/head 4.mat", "Assets/sky/skin/body/body 4.mat"),
        ("Cocoa", "Assets/sky/skin/head/head 5.mat", "Assets/sky/skin/body/body 5.mat"),
    ]):
        ht, bt = mat_tex(head_m), mat_tex(body_m)
        skin_opts.append({
            "id": lbl.lower(),
            "label": lbl,
            "osc_value": i,
            "textures": [t for t in [
                {"mesh": "Body", "slot": 0, "file": ht} if ht else None,
                {"mesh": "Body", "slot": 4, "file": bt} if bt else None,
            ] if t],
        })

    hair_meshes = ["4 LONG FRILLY", "4 SHORT ", "4 SHORT PONY"]
    hair_opts = []
    for i, (lbl, mrel) in enumerate([
        ("Black", "Assets/sky/Hair Colors/Black/1.mat"),
        ("Silver", "Assets/sky/Hair Colors/Black/3.mat"),
        ("Ash", "Assets/sky/Hair Colors/Black/5.mat"),
        ("Lilac", "Assets/sky/Hair Colors/Black/7.mat"),
        ("Pink", "Assets/sky/Hair Colors/Black/9.mat"),
        ("Rose", "Assets/sky/Hair Colors/Black/11.mat"),
        ("Blue", "Assets/sky/Hair Colors/Black/13.mat"),
        ("Ice", "Assets/sky/Hair Colors/Black/15.mat"),
    ]):
        tf = mat_tex(mrel)
        if tf:
            hair_opts.append({
                "id": lbl.lower(),
                "label": lbl,
                "osc_value": i,
                "textures": [{"mesh": m, "slot": 0, "file": tf} for m in hair_meshes],
            })

    cloth_colorways = [
        {"id": "blue", "label": "Baby Blue", "osc_value": 0, "colors": [{"mesh": m, "slot": 0, "color": [0.78, 0.88, 1.0]} for m in ["1 CROP SWEATER", "1 SWEATER", "1 CROP TOP", "1 BRA", "2 SHORTS", "2 PANTIES", "5 THIGH HIGHS", "6 BOOTS"]]},
        {"id": "black", "label": "Black", "osc_value": 1, "colors": [{"mesh": m, "slot": 0, "color": [0.22, 0.22, 0.25]} for m in ["1 CROP SWEATER", "1 SWEATER", "1 CROP TOP", "1 BRA", "2 SHORTS", "2 PANTIES", "5 THIGH HIGHS", "6 BOOTS"]]},
        {"id": "white", "label": "White", "osc_value": 2, "colors": [{"mesh": m, "slot": 0, "color": [0.96, 0.96, 0.98]} for m in ["1 CROP SWEATER", "1 SWEATER", "1 CROP TOP", "1 BRA", "2 SHORTS", "2 PANTIES", "5 THIGH HIGHS", "6 BOOTS"]]},
    ]

    ear_opts = [
        {"id": "blue", "label": "Baby Blue", "osc_value": 0, "textures": [
            {"mesh": m, "slot": 0, "file": tex_direct("Assets/sky/cloth/Sleepy bunny-BabyBlueW.png")}
            for m in ["7 EARS", "7 EARS BACKTURNED", "7 EARS DOWNTURNED", "7 TAIL"]
        ]},
        {"id": "black", "label": "Black", "osc_value": 1, "textures": [
            {"mesh": m, "slot": 0, "file": tex_direct("Assets/sky/cloth/Sleepy bunny-Black.png")}
            for m in ["7 EARS", "7 EARS BACKTURNED", "7 EARS DOWNTURNED", "7 TAIL"]
        ]},
    ]

    freckles_tex = bake_decal_skin_texture(
        ext_root,
        tex_out_dir,
        "Assets/sky/skin/body/Base Color1.png",
        "Assets/sky/skin/body/Freckles - 100% Intensity.png",
        alpha=0.8,
    )

    all_meshes = [
        "1 BRA", "1 CROP SWEATER", "1 CROP TOP", "1 SWEATER",
        "2 PANTIES", "2 SHORTS", "2 SMOL PANTIE",
        "3 OVER TOP",
        "4 LONG FRILLY", "4 SHORT ", "4 SHORT PONY",
        "5 ARM CABLE", "5 BACK BOW", "5 CHOKER", "5 CORSET STRING", "5 GARTERS",
        "5 GLASSES THICK", "5 GLOVE", "5 HEADPHONES", "5 LEG CABLE", "5 LEG HEARTS",
        "5 SOCKS", "5 THIGH HIGHS",
        "6 BOOTS", "6 HEALS",
        "7 EARS", "7 EARS BACKTURNED", "7 EARS DOWNTURNED", "7 TAIL",
    ]

    defaults = {
        "hair": "long_frilly",
        "top": "crop_sweater",
        "over_top": False,
        "bottom": "shorts",
        "shoes": "boots",
        "socks": "thigh_highs",
        "ears": "upturned",
        "tail": True,
        "choker": True,
        "garters": True,
        "glove": True,
        "glasses": False,
        "headphones": False,
        "arm_cable": False,
        "back_bow": False,
        "corset_string": False,
        "leg_cable": False,
        "leg_hearts": False,
        "skin_tone": "fair",
        "freckles": False,
        "sweat": False,
        "hair_color": "black",
        "clothes_color": "blue",
        "ear_color": "blue",
        "chest_size": 0.5,
        "flat_chest": False,
        "chubby": 0.0,
        "butt_size": 0.5,
        "thighs": 0.0,
        "soft_tummy": 0.0,
        "long_nails": 0.0,
        "nail_color": "pink",
        "hair_hue": 0.0,
        "eye_hue": 0.0,
        "clothes_hue": 0.0,
        "sps_sfx_enabled": True,
        "ear_idle": True,
        "tail_idle": True,
        "auto_blinks": True,
        "gestures_toggle": True,
        "ft_eye_sync": True,
        "vrchat_face": "auto",
    }

    categories: dict[str, Any] = {
        "closet": [
            {"key": "top", "label": "Top", "type": "select", "osc_param": "Togs/Tops", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "crop_sweater", "label": "Crop Sweater", "osc_value": 1, "meshes": ["1 CROP SWEATER"]},
                {"id": "sweater", "label": "Sweater", "osc_value": 2, "meshes": ["1 SWEATER"]},
                {"id": "crop_top", "label": "Crop Top", "osc_value": 3, "meshes": ["1 CROP TOP"]},
                {"id": "bra", "label": "Bra", "osc_value": 4, "meshes": ["1 BRA"]},
            ]},
            {"key": "over_top", "label": "Over Top", "type": "toggle", "osc_param": "Togs/Tops/Over", "osc_type": "bool", "meshes": ["3 OVER TOP"]},
            {"key": "bottom", "label": "Bottom", "type": "select", "osc_param": "Togs/Bottoms", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "shorts", "label": "Shorts", "osc_value": 1, "meshes": ["2 SHORTS", "2 PANTIES"]},
                {"id": "panties", "label": "Panties", "osc_value": 2, "meshes": ["2 PANTIES"]},
                {"id": "panties_smol", "label": "Smol Pantie", "osc_value": 3, "meshes": ["2 SMOL PANTIE"]},
            ]},
            {"key": "shoes", "label": "Shoes", "type": "select", "osc_param": "Togs/Shoes", "osc_type": "int", "options": [
                {"id": "none", "label": "Barefoot", "osc_value": 0, "meshes": []},
                {"id": "boots", "label": "Boots", "osc_value": 1, "meshes": ["6 BOOTS"]},
                {"id": "heels", "label": "Heels", "osc_value": 2, "meshes": ["6 HEALS"]},
            ]},
            {"key": "socks", "label": "Socks", "type": "select", "osc_param": "Togs/Socks", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "socks", "label": "Socks", "osc_value": 1, "meshes": ["5 SOCKS"]},
                {"id": "thigh_highs", "label": "Thigh Highs", "osc_value": 2, "meshes": ["5 THIGH HIGHS"]},
            ]},
            {"key": "choker", "label": "Choker", "type": "toggle", "osc_param": "Togs/Accs/Choker", "osc_type": "bool", "meshes": ["5 CHOKER"]},
            {"key": "garters", "label": "Garters", "type": "toggle", "osc_param": "Togs/Accs/Garters", "osc_type": "bool", "meshes": ["5 GARTERS"]},
            {"key": "glove", "label": "Gloves", "type": "toggle", "osc_param": "Togs/Accs/Glove", "osc_type": "bool", "meshes": ["5 GLOVE"]},
            {"key": "glasses", "label": "Glasses", "type": "toggle", "osc_param": "Togs/Accs/Glasses", "osc_type": "bool", "meshes": ["5 GLASSES THICK"]},
            {"key": "headphones", "label": "Headphones", "type": "toggle", "osc_param": "Togs/Accs/Headphones", "osc_type": "bool", "meshes": ["5 HEADPHONES"]},
            {"key": "arm_cable", "label": "Arm Cable", "type": "toggle", "osc_param": "Togs/Accs/Arm Cable", "osc_type": "bool", "meshes": ["5 ARM CABLE"]},
            {"key": "back_bow", "label": "Back Bow", "type": "toggle", "osc_param": "Togs/Accs/Back Bow", "osc_type": "bool", "meshes": ["5 BACK BOW"]},
            {"key": "corset_string", "label": "Corset String", "type": "toggle", "osc_param": "Togs/Accs/Corset String", "osc_type": "bool", "meshes": ["5 CORSET STRING"]},
            {"key": "leg_cable", "label": "Leg Cable", "type": "toggle", "osc_param": "Togs/Accs/Leg Cable", "osc_type": "bool", "meshes": ["5 LEG CABLE"]},
            {"key": "leg_hearts", "label": "Leg Hearts", "type": "toggle", "osc_param": "Togs/Accs/Leg Hearts", "osc_type": "bool", "meshes": ["5 LEG HEARTS"]},
        ],
        "body": [
            {"key": "hair", "label": "Hairstyle", "type": "select", "osc_param": "Togs/Hair", "osc_type": "int", "options": [
                {"id": "long_frilly", "label": "Long Frilly", "osc_value": 0, "meshes": ["4 LONG FRILLY"]},
                {"id": "short_pony", "label": "Short Pony", "osc_value": 1, "meshes": ["4 SHORT PONY"]},
                {"id": "short", "label": "Short", "osc_value": 2, "meshes": ["4 SHORT "]},
            ]},
            {"key": "ears", "label": "Bunny Ears", "type": "select", "osc_param": "Togs/Species/Ears", "osc_type": "int", "options": [
                {"id": "none", "label": "None", "osc_value": 0, "meshes": []},
                {"id": "upturned", "label": "Upturned", "osc_value": 1, "meshes": ["7 EARS"]},
                {"id": "downturned", "label": "Downturned", "osc_value": 2, "meshes": ["7 EARS DOWNTURNED"]},
                {"id": "backturned", "label": "Backturned", "osc_value": 3, "meshes": ["7 EARS BACKTURNED"]},
            ]},
            {"key": "tail", "label": "Bunny Tail", "type": "toggle", "osc_param": "Togs/Species/Tail", "osc_type": "bool", "meshes": ["7 TAIL"]},
            {"key": "flat_chest", "label": "Flat Chest", "type": "toggle", "osc_param": "Extras/Flat Chest", "osc_type": "bool", "blendshapes": {"FLAT CHEST": 1.0}},
            {"key": "chest_size", "label": "Chest Size", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "bipolar": ["Boobs -", "Boobs+"]},
            {"key": "chubby", "label": "Chubby", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "osc_param": "Extras/Chubby", "osc_type": "float", "blendshape": "chubby"},
            {"key": "butt_size", "label": "Butt Size", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "bipolar": ["Butt -", "Butt +"]},
            {"key": "thighs", "label": "Thighs +", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Thigh +"},
            {"key": "soft_tummy", "label": "Soft Tummy", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Soft Tummy"},
            {"key": "long_nails", "label": "Long Nails", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.05, "blendshape": "Long Nails"},
        ],
        "colors": [
            {"key": "skin_tone", "label": "Skin Tone", "type": "select", "osc_param": "Mats/Body/Skin/Tone", "osc_type": "int", "options": skin_opts},
            {"key": "nail_color", "label": "Nail Color", "type": "select", "options": [
                {"id": "pink", "label": "Soft Pink", "colors": [{"mesh": "Body", "slot": 5, "color": [0.96, 0.82, 0.86]}]},
                {"id": "blue", "label": "Baby Blue", "colors": [{"mesh": "Body", "slot": 5, "color": [0.69, 0.89, 1.0]}]},
                {"id": "white", "label": "Pearl White", "colors": [{"mesh": "Body", "slot": 5, "color": [0.96, 0.96, 0.98]}]},
                {"id": "black", "label": "Onyx Black", "colors": [{"mesh": "Body", "slot": 5, "color": [0.12, 0.11, 0.14]}]},
            ]},
            {"key": "freckles", "label": "Freckles", "type": "toggle", "osc_param": "Mats/Body/Skin/Freckles", "osc_type": "bool", "textures": ([{"mesh": "Body", "slot": 4, "file": freckles_tex}] if freckles_tex else [])},
            {"key": "sweat", "label": "Sweat / Wet", "type": "toggle", "osc_param": "Mats/Body/Skin/Sweat", "osc_type": "bool", "wet_meshes": ["Body"]},
            {"key": "hair_color", "label": "Hair Color", "type": "select", "osc_param": "Mats/Body/Hair/Color", "osc_type": "int", "options": hair_opts},
            {"key": "hair_hue", "label": "Hair Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Body/Hair/Hue", "osc_type": "float", "hue_meshes": hair_meshes},
            {"key": "ear_color", "label": "Ear/Tail Color", "type": "select", "osc_param": "Mats/Body/Ear Color", "osc_type": "int", "options": ear_opts},
            {"key": "eye_hue", "label": "Eye Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Body/Eye Color", "osc_type": "float", "hue_meshes": ["Body"], "hue_slots": [3]},
            {"key": "clothes_color", "label": "Clothes Color", "type": "select", "osc_param": "Mats/Clothes", "osc_type": "int", "options": cloth_colorways},
            {"key": "clothes_hue", "label": "Clothes Hue", "type": "slider", "min": 0.0, "max": 1.0, "step": 0.02, "osc_param": "Mats/Hue Shift", "osc_type": "float", "hue_meshes": ["1 CROP SWEATER", "1 SWEATER", "1 CROP TOP", "1 BRA", "2 SHORTS", "2 PANTIES", "5 THIGH HIGHS", "6 BOOTS"]},
        ],
        "sps": [
            {"key": "sps_sfx_enabled", "label": "Wholesome SFX", "type": "toggle", "osc_param": "Wholesome/SFX", "osc_type": "bool"},
        ] + (
            [{"key": "sfx_buttons", "label": "SPS SFX", "type": "sfx", "buttons": sfx_buttons}]
            if sfx_buttons else []
        ),
        "vrchat": [
            {"key": "ear_idle", "label": "Ear Idle", "type": "toggle", "osc_param": "Idles/Ears", "osc_type": "bool"},
            {"key": "tail_idle", "label": "Tail Idle", "type": "toggle", "osc_param": "Idles/Tail", "osc_type": "bool"},
            {"key": "auto_blinks", "label": "Auto Blinks", "type": "toggle", "osc_param": "Extras/Idles/Blinks", "osc_type": "bool"},
            {"key": "gestures_toggle", "label": "Hand Gestures", "type": "toggle", "osc_param": "Extras/Gestures", "osc_type": "bool"},
            {"key": "ft_eye_sync", "label": "FT Eye Sync", "type": "toggle", "osc_param": "Extras/FTEyeSync", "osc_type": "bool"},
            {"key": "vrchat_face", "label": "Hand Gesture Face", "type": "select", "osc_param": "GestureLeft", "osc_type": "int", "options": [
                {"id": "auto", "label": "Auto (AI)", "osc_value": 0},
                {"id": "fist", "label": "Fist (Smirk)", "osc_value": 1},
                {"id": "open", "label": "Open (Happy)", "osc_value": 2},
                {"id": "point", "label": "Point (Surprise)", "osc_value": 3},
                {"id": "peace", "label": "Peace (Wink)", "osc_value": 4},
                {"id": "rock", "label": "Rock (Angry)", "osc_value": 5},
                {"id": "gun", "label": "Gun (Sad)", "osc_value": 6},
                {"id": "thumbs_up", "label": "Thumbs Up (Grin)", "osc_value": 7},
            ]},
        ],
    }

    return {
        "id": "sky",
        "name": "Sky (corpsegore)",
        "creator": "corpsegore",
        "vrm_file": "Sky.vrm",
        "all_meshes": all_meshes,
        "always_visible": ["Body"],
        "ear_bones": ["Ear_L", "Ear_R", "BunnyEar_L", "BunnyEar_R", "Ear1_L", "Ear1_R"],
        "tail_bones": ["Tail", "Tail_1", "Tail_2", "Tail_3", "Tail1", "Tail2"],
        "fit_rules": [
            {"when_key": "socks", "equals": "thigh_highs", "blendshapes": {"STOCKINGS": 1.0, "_Shrink_Calves": 0.85}},
            {"when_key": "socks", "equals": "socks", "blendshapes": {"Flat Foot": 0.0, "_Shrink_Feet": 0.5}},
            {"when": "shoes == 'none' && socks == 'none'", "blendshapes": {"Flat Foot": 1.0}},
            {"when": "shoes == 'none' && socks == 'thigh_highs'", "blendshapes": {"Flat Foot": 1.0}},
            {"when_key": "shoes", "equals": "boots", "blendshapes": {"BOOTS": 1.0, "Flat Foot": 0.0, "_Shrink_Feet": 1.0}, "mesh_blendshapes": {"5 SOCKS": {"boots": 1.0}}},
            {"when_key": "shoes", "equals": "heels", "blendshapes": {"Flat Foot": 0.0, "_Shrink_Feet": 0.85}},
            {"when_key": "top", "equals": "sweater", "blendshapes": {"_Shrink_Torso": 0.7, "_Shrink_UpperArms": 0.7}, "hide_meshes": ["3 OVER TOP"]},
            {"when_key": "top", "equals": "crop_top", "blendshapes": {"_Shrink_Torso": 0.5}, "hide_meshes": ["3 OVER TOP"]},
            {"when_key": "top", "equals": "crop_sweater", "blendshapes": {"_Shrink_Torso": 0.6, "_Shrink_UpperArms": 0.6}},
            {"when_key": "bottom", "equals": "shorts", "blendshapes": {"_Shrink_Pelvis": 0.85, "_Shrink_Thighs": 0.5}},
        ],
        "presets": [
            {"id": "default", "label": "Default", "values": {"top": "crop_sweater", "over_top": False, "bottom": "shorts", "shoes": "boots", "socks": "thigh_highs", "choker": True, "garters": True, "glove": True}},
            {"id": "cozy", "label": "Cozy", "values": {"top": "sweater", "over_top": False, "bottom": "shorts", "shoes": "none", "socks": "thigh_highs", "headphones": True, "glasses": True}},
            {"id": "street", "label": "Street", "values": {"top": "crop_top", "over_top": True, "bottom": "shorts", "shoes": "heels", "socks": "socks", "arm_cable": True, "leg_cable": True, "corset_string": True}},
            {"id": "lingerie", "label": "Lingerie", "values": {"top": "bra", "over_top": False, "bottom": "panties", "shoes": "heels", "socks": "thigh_highs", "garters": True, "choker": True, "back_bow": True}},
            {"id": "bare", "label": "Bare / NSFW", "values": {"top": "none", "over_top": False, "bottom": "none", "shoes": "none", "socks": "none", "garters": False, "choker": False, "glove": False, "arm_cable": False, "corset_string": False}},
        ],
        "defaults": defaults,
        "category_labels": {
            "closet": "Closet",
            "body": "Body",
            "colors": "Colors",
            "sps": "SPS / SFX",
            "vrchat": "VRChat",
        },
        "categories": categories,
    }


BLENDER_EXPORT_SCRIPT = r"""
import json, math, os, pathlib, sys
import addon_utils, bpy

cfg = json.loads(pathlib.Path(sys.argv[-1]).read_text())
for obj in list(bpy.data.objects):
    bpy.data.objects.remove(obj, do_unlink=True)
addon_utils.enable("bl_ext.user_default.vrm", default_set=True)

bpy.ops.import_scene.fbx(filepath=cfg["fbx_path"])
arms = [o for o in bpy.data.objects if o.type == "ARMATURE"]
assert arms, "No armature in FBX"
arm = arms[0]
arm.name = "Armature"

# Ensure Blender -Y forward (VRM 1.0 +Z forward in glTF)
eye_l_name = cfg["human_bones"].get("left_eye")
head_name = cfg["human_bones"].get("head")
if eye_l_name and head_name and eye_l_name in arm.pose.bones and head_name in arm.pose.bones:
    eye_y = arm.pose.bones[eye_l_name].head.y
    head_y = arm.pose.bones[head_name].head.y
    if eye_y > head_y:
        arm.rotation_euler = (0.0, 0.0, math.pi)
        bpy.context.view_layer.objects.active = arm
        bpy.ops.object.select_all(action="DESELECT")
        arm.select_set(True)
        for ch in arm.children:
            ch.select_set(True)
        bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)

# Repair disconnected thumb bone chains (e.g. Sky FBX Thumb_L sibling of Thumb 01_L) without moving rest heads/tails
bpy.context.view_layer.objects.active = arm
bpy.ops.object.mode_set(mode="EDIT")
eb = arm.data.edit_bones
for side, prefix in (("L", "left"), ("R", "right")):
    b_meta = eb.get(f"Thumb_{side}")
    b_prox = eb.get(f"Thumb 01_{side}")
    b_dist = eb.get(f"Thumb 03_{side}")
    if b_meta and b_prox and b_prox.parent != b_meta:
        b_prox.use_connect = False
        b_prox.parent = b_meta
    if b_prox and b_dist and b_dist.parent != b_prox:
        b_dist.use_connect = False
        b_dist.parent = b_prox
    if b_meta and b_prox and b_dist:
        cfg["human_bones"][f"{prefix}_thumb_metacarpal"] = f"Thumb_{side}"
        cfg["human_bones"][f"{prefix}_thumb_proximal"] = f"Thumb 01_{side}"
        cfg["human_bones"][f"{prefix}_thumb_distal"] = f"Thumb 03_{side}"
bpy.ops.object.mode_set(mode="OBJECT")

# Optional Scarlett Hotdog attachment on Nillie
if cfg.get("hotdog_fbx") and os.path.exists(cfg["hotdog_fbx"]):
    before = set(bpy.data.objects)
    bpy.ops.import_scene.fbx(filepath=cfg["hotdog_fbx"])
    added = [o for o in bpy.data.objects if o not in before]
    hips_name = cfg["human_bones"].get("hips", "Hips")
    for o in added:
        if o.type == "MESH":
            o.name = "8 HOTDOG"
            o.parent = arm
            o.parent_type = "BONE"
            o.parent_bone = hips_name
            o.location = (0.0, -0.06, -0.02)
            o.scale = (0.01, 0.01, 0.01)
            for mod in list(o.modifiers):
                if mod.type == "ARMATURE":
                    o.modifiers.remove(mod)
        elif o.type == "ARMATURE":
            bpy.data.objects.remove(o, do_unlink=True)

# Optional Dorm Bed prop attachment on Nillie (parented to Armature root, NOT Hips)
if cfg.get("bed_fbx") and os.path.exists(cfg["bed_fbx"]):
    before = set(bpy.data.objects)
    bpy.ops.import_scene.fbx(filepath=cfg["bed_fbx"])
    added = [o for o in bpy.data.objects if o not in before]
    bed_meshes = [o for o in added if o.type == "MESH"]
    if bed_meshes:
        bpy.ops.object.select_all(action="DESELECT")
        for bm in bed_meshes:
            bm.select_set(True)
        bpy.context.view_layer.objects.active = bed_meshes[0]
        if len(bed_meshes) > 1:
            bpy.ops.object.join()
        bed_obj = bpy.context.view_layer.objects.active
        bed_obj.name = "9 DORM BED"
        bpy.ops.object.select_all(action="DESELECT")
        bed_obj.select_set(True)
        bpy.context.view_layer.objects.active = bed_obj
        bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)
        verts = bed_obj.data.vertices
        if verts:
            xs = [v.co.x for v in verts]
            ys = [v.co.y for v in verts]
            zs = [v.co.z for v in verts]
            min_x, max_x = min(xs), max(xs)
            min_y, max_y = min(ys), max(ys)
            min_z = min(zs)
            s = 2.05 / max(max_x - min_x, max_y - min_y, 1e-4)
            cx = 0.5 * (min_x + max_x)
            cy = 0.5 * (min_y + max_y)
            for v in verts:
                v.co.x = (v.co.x - cx) * s
                v.co.y = (v.co.y - cy) * s + 0.15
                v.co.z = (v.co.z - min_z) * s
            bed_obj.data.update()
        bed_obj.location = (0.0, 0.0, 0.0)
        bed_obj.scale = (1.0, 1.0, 1.0)
        bed_obj.parent = arm
        bed_obj.parent_type = "OBJECT"
        for mod in list(bed_obj.modifiers):
            if mod.type == "ARMATURE":
                bed_obj.modifiers.remove(mod)
    for o in added:
        if o.type == "ARMATURE" and o.name in bpy.data.objects:
            bpy.data.objects.remove(o, do_unlink=True)

# Normalize uppercase CHUBBY on 1 TUBE TOP so runtime morph lookups match
tube = bpy.data.objects.get("1 TUBE TOP")
if tube and tube.data.shape_keys:
    kb = tube.data.shape_keys.key_blocks.get("CHUBBY")
    if kb and "chubby" not in tube.data.shape_keys.key_blocks:
        kb.name = "chubby"

# Keep all meshes visible at export time so runtime wardrobe toggles work
for o in bpy.data.objects:
    o.hide_viewport = False
    o.hide_render = False

# Bake default scene shape keys on Body and prune unused static editor sculpt keys
ARKIT_52_SET = {
    "eyeBlinkLeft", "eyeLookDownLeft", "eyeLookInLeft", "eyeLookOutLeft", "eyeLookUpLeft", "eyeSquintLeft", "eyeWideLeft",
    "eyeBlinkRight", "eyeLookDownRight", "eyeLookInRight", "eyeLookOutRight", "eyeLookUpRight", "eyeSquintRight", "eyeWideRight",
    "jawForward", "jawLeft", "jawRight", "jawOpen",
    "mouthClose", "mouthFunnel", "mouthPucker", "mouthLeft", "mouthRight",
    "mouthSmileLeft", "mouthSmileRight", "mouthFrownLeft", "mouthFrownRight",
    "mouthDimpleLeft", "mouthDimpleRight", "mouthStretchLeft", "mouthStretchRight",
    "mouthRollLower", "mouthRollUpper", "mouthShrugLower", "mouthShrugUpper",
    "mouthPressLeft", "mouthPressRight", "mouthLowerDownLeft", "mouthLowerDownRight",
    "mouthUpperUpLeft", "mouthUpperUpRight",
    "browDownLeft", "browDownRight", "browInnerUp", "browOuterUpLeft", "browOuterUpRight",
    "cheekPuff", "cheekSquintLeft", "cheekSquintRight",
    "noseSneerLeft", "noseSneerRight", "tongueOut",
}
EXACT_KEEP = ARKIT_52_SET | {
    "Ah", "Oh", "Ch", "E", "U",
    "Eye - Blink L", "Eye - Blink R", "Eye - Blink Happy L", "Eye - Blink Happy R",
    "Eye - Blink Sleepy L", "Eye - Blink Sleepy R", "Eye - Surprise", "Eye - Sad",
    "Eyes - Blink", "Eyes - Blink Left", "Eyes - Blink Right", "Eyes - Blink Happy",
    "Eyes - Blink Happy Left", "Eyes - Blink Happy Right", "Eyes - Blink Calm",
    "Brow - Happy", "Brow - Surprise", "Brow - Serious", "Brow - Sad", "Brow - Anger", "Brow - Worry", "Brow - Think",
    "Mouth - Smile", "Mouth - Smile Wide", "Mouth - Smirk", "Mouth - Frown", "Mouth - Frown 2",
    "Mouth - Relax", "Mouth - Worry", "Mouth - Disgust", "Mouth - Lipbite", "Mouth - Pucker", "Mouth - ▲",
    "Tongue - Out", "Tongue - Up", "Tongue - Left",
    "Emote - Blush", "Emote - Blush 2", "Emote - Blush Transparent", "Emote - Blush Solid",
    "Emote - Tears", "Emote - Star Eye", "Emote - Heart Eye", "Emote - Angry", "Emote - Sweat",
    "Boobs+", "Boobs -", "FLAT CHEST", "chubby", "CHUBBY", "Butt +", "Butt -", "Thigh +",
    "Soft Tummy", "Flat Foot", "flat foot", "STOCKINGS", "SOCKS", "BOOTS", "boots",
    "Ears - Elf 1", "ABBS", "Long Nails",
}
def should_keep_sk(name):
    return name in EXACT_KEEP or name.startswith("vrc.")

body = bpy.data.objects.get("Body")
if body and body.data.shape_keys:
    kbs = body.data.shape_keys.key_blocks
    basis = kbs[0]
    bs_defaults = cfg.get("body_bs_defaults", {})
    if bs_defaults:
        nverts = len(basis.data)
        deltas = [0.0] * (nverts * 3)
        basis_co = [0.0] * (nverts * 3)
        basis.data.foreach_get("co", basis_co)
        for idx_str, weight_pct in bs_defaults.items():
            idx = int(idx_str)
            w = float(weight_pct) / 100.0
            if 0 < idx < len(kbs) and abs(w) > 1e-4:
                kb = kbs[idx]
                if not should_keep_sk(kb.name):
                    kb.data.foreach_get("co", deltas)
                    for i in range(nverts * 3):
                        basis_co[i] += (deltas[i] - basis_co[i]) * w
        basis.data.foreach_set("co", basis_co)

    bpy.context.view_layer.objects.active = body
    to_remove = [kb.name for kb in list(kbs)[1:] if not should_keep_sk(kb.name)]
    for name in to_remove:
        idx = body.data.shape_keys.key_blocks.find(name)
        if idx > 0:
            body.active_shape_key_index = idx
            bpy.ops.object.shape_key_remove(all=False)
    print(f"Body shape keys kept: {len(body.data.shape_keys.key_blocks)}")

# Transfer missing body-sculpt shape keys to wearable meshes via KDTree with slight outward clearance
if body and body.data.shape_keys:
    from mathutils import Vector
    from mathutils.kdtree import KDTree

    SCULPT_KEYS = ["Boobs+", "Boobs -", "FLAT CHEST", "chubby", "Butt +", "Butt -", "Thigh +", "Soft Tummy"]
    SKIP_TRANSFER = {
        "Body", "5 EYEPATCH", "5 GLASSES THICK", "5 HEAD BOW",
        "5 MAID CAP", "5 SLEEPING MASK", "5 SHADOW", "5 HEADPHONES",
        "5 CHOKER", "5 COLLAR", "8 HOTDOG", "9 DORM BED",
    }
    bkbs = body.data.shape_keys.key_blocks
    b_basis = bkbs[0]
    b_mw = body.matrix_world
    b_n = len(b_basis.data)
    kd = KDTree(b_n)
    b_world_basis = [b_mw @ b_basis.data[i].co for i in range(b_n)]
    for i, co in enumerate(b_world_basis):
        kd.insert(co, i)
    kd.balance()

    sculpt_deltas = {}
    for sk_name in SCULPT_KEYS:
        kb = bkbs.get(sk_name)
        if not kb:
            continue
        deltas = []
        for i in range(b_n):
            d = (b_mw @ kb.data[i].co) - b_world_basis[i]
            deltas.append(d)
        sculpt_deltas[sk_name] = deltas

    transferred_count = 0
    for obj in bpy.data.objects:
        if obj.type != "MESH":
            continue
        if obj.name in SKIP_TRANSFER or obj.name.startswith("4 ") or obj.name.startswith("7 "):
            continue
        me = obj.data
        if not me.vertices:
            continue
        g_mw = obj.matrix_world
        g_mw_inv = g_mw.inverted_safe()
        g_nmat = g_mw.to_3x3()
        g_n = len(me.vertices)
        nearest_idx = [kd.find(g_mw @ me.vertices[i].co)[1] for i in range(g_n)]
        world_normals = [(g_nmat @ me.vertices[i].normal).normalized() for i in range(g_n)]

        existing = set(me.shape_keys.key_blocks.keys()) if me.shape_keys else set()
        for sk_name, b_deltas in sculpt_deltas.items():
            if sk_name in existing:
                continue
            max_d = 0.0
            for idx in nearest_idx:
                ln = b_deltas[idx].length
                if ln > max_d:
                    max_d = ln
            if max_d <= 0.0002:
                continue
            if not me.shape_keys:
                obj.shape_key_add(name="Basis", from_mix=False)
            new_kb = obj.shape_key_add(name=sk_name, from_mix=False)
            basis_pts = me.shape_keys.key_blocks[0].data
            for i in range(g_n):
                d = b_deltas[nearest_idx[i]]
                if d.length > 0.0002:
                    w_pos = (g_mw @ basis_pts[i].co) + d + (world_normals[i] * 0.0012)
                    new_kb.data[i].co = g_mw_inv @ w_pos
                else:
                    new_kb.data[i].co = basis_pts[i].co
            transferred_count += 1
    print(f"Transferred sculpt shape keys to wearables: {transferred_count}")

    # Lift pure nail vertices +0.55 mm along outward normal so fingertip skin never pokes through nail plates
    body_me = body.data
    b_mw = body.matrix_world
    b_nmat = b_mw.to_3x3()
    b_lmat = b_mw.inverted_safe().to_3x3()
    slot_verts = {}
    for poly in body_me.polygons:
        s_set = slot_verts.setdefault(poly.material_index, set())
        for vi in poly.vertices:
            s_set.add(vi)
    nail_slots = set()
    nail_verts_all = set()
    for si, vset in slot_verts.items():
        if 100 <= len(vset) <= 2500:
            min_abs_x = min(abs((b_mw @ body_me.vertices[vi].co).x) for vi in vset)
            if min_abs_x > 0.40:
                nail_slots.add(si)
                nail_verts_all |= vset
    non_nail_verts = set()
    for si, vset in slot_verts.items():
        if si not in nail_slots:
            non_nail_verts |= vset
    pure_nail_verts = nail_verts_all - non_nail_verts
    if pure_nail_verts and non_nail_verts:
        kbs_all = body_me.shape_keys.key_blocks if body_me.shape_keys else []
        nail_kd = KDTree(len(non_nail_verts))
        for skin_vi in non_nail_verts:
            nail_kd.insert(b_mw @ body_me.vertices[skin_vi].co, skin_vi)
        nail_kd.balance()
        for vi in pure_nail_verts:
            skin_vi = nail_kd.find(b_mw @ body_me.vertices[vi].co)[1]
            skin_wn = (b_nmat @ body_me.vertices[skin_vi].normal).normalized()
            d_local = b_lmat @ (skin_wn * 0.00055)
            body_me.vertices[vi].co = body_me.vertices[vi].co + d_local
            for kb in kbs_all:
                kb.data[vi].co = kb.data[vi].co + d_local
        body_me.update()
    print(f"Lifted pure nail vertices: {len(pure_nail_verts)} (slots={sorted(nail_slots)})")

    # Add 7 procedural inward-normal _Shrink_* shape keys on Body for tight clothing joints
    b_basis = body_me.shape_keys.key_blocks[0]
    ys = [(b_mw @ v.co).z for v in body_me.vertices]
    min_z, max_z = (min(ys), max(ys)) if ys else (0.0, 1.5)
    span_z = max(0.5, max_z - min_z)
    shrink_offset = -0.0032
    vg_map = {vg.name.lower(): vg.index for vg in body.vertex_groups}

    def vg_weight(vi, tokens):
        w = 0.0
        for g in body_me.vertices[vi].groups:
            for nm, idx in vg_map.items():
                if g.group == idx and any(t in nm for t in tokens):
                    if g.weight > w:
                        w = g.weight
        return w

    HAND_EXCLUDE_TOKENS = ["wrist", "hand", "thumb", "index", "middle", "ring", "little", "pinky", "finger", "head", "neck"]
    regions = {
        "_Shrink_Torso": (["spine", "chest", "torso"], lambda p: 1.0 if (0.56 <= p[0] <= 0.80 and abs(p[1]) < 0.16) else 0.0),
        "_Shrink_Pelvis": (["hips", "pelvis", "butt"], lambda p: 1.0 if (0.44 <= p[0] <= 0.57 and abs(p[1]) < 0.22) else 0.0),
        "_Shrink_UpperArms": (["upperarm", "upper_arm", "arm_l", "arm_r", "arm.l", "arm.r"], lambda p: 1.0 if (0.64 <= p[0] <= 0.82 and 0.16 <= abs(p[1]) <= 0.36) else 0.0),
        "_Shrink_Forearms": (["lowerarm", "lower_arm", "forearm", "elbow"], lambda p: 1.0 if (0.58 <= p[0] <= 0.82 and 0.34 <= abs(p[1]) <= 0.49) else 0.0),
        "_Shrink_Thighs": (["upperleg", "upper_leg", "thigh"], lambda p: 1.0 if (0.28 <= p[0] <= 0.47 and abs(p[1]) < 0.22) else 0.0),
        "_Shrink_Calves": (["lowerleg", "lower_leg", "calf", "knee", "shin"], lambda p: 1.0 if (0.09 <= p[0] <= 0.30 and abs(p[1]) < 0.22) else 0.0),
        "_Shrink_Feet": (["foot", "toe", "ankle"], lambda p: 1.0 if (p[0] <= 0.10 and abs(p[1]) < 0.22) else 0.0),
    }
    b_mw_inv = b_mw.inverted_safe()
    for sk_name, (tokens, fallback) in regions.items():
        if body_me.shape_keys.key_blocks.get(sk_name):
            continue
        skb = body.shape_key_add(name=sk_name, from_mix=False)
        is_arm_shrink = sk_name in ("_Shrink_UpperArms", "_Shrink_Forearms")
        for i in range(len(body_me.vertices)):
            if is_arm_shrink and (i in pure_nail_verts or vg_weight(i, HAND_EXCLUDE_TOKENS) > 0.05):
                skb.data[i].co = b_basis.data[i].co
                continue
            w = vg_weight(i, tokens)
            if w <= 0.05:
                wco = b_mw @ b_basis.data[i].co
                rel_z = (wco.z - min_z) / span_z
                w = fallback((rel_z, wco.x))
            if w > 0.05:
                wn = (b_nmat @ body_me.vertices[i].normal).normalized()
                wco = (b_mw @ b_basis.data[i].co) + wn * (shrink_offset * min(1.0, w))
                skb.data[i].co = b_mw_inv @ wco
            else:
                skb.data[i].co = b_basis.data[i].co
    print(f"Added procedural shrink shape keys: {len(regions)}")

# Apply baked textures & alpha modes per material slot
img_cache = {}
def load_img(fname):
    if fname in img_cache:
        return img_cache[fname]
    p = os.path.join(cfg["tex_dir"], fname)
    img = bpy.data.images.load(p, check_existing=True)
    img_cache[fname] = img
    return img

def set_mat_texture(mat, tex_file, alpha_mode="OPAQUE", base_color=None):
    if not mat:
        return
    mat.use_nodes = True
    mat.use_backface_culling = False
    nt = mat.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Roughness"].default_value = 0.72
    if "Specular IOR Level" in bsdf.inputs:
        bsdf.inputs["Specular IOR Level"].default_value = 0.25
    if base_color:
        bsdf.inputs["Base Color"].default_value = tuple(base_color)
        if len(base_color) >= 4:
            bsdf.inputs["Alpha"].default_value = float(base_color[3])
    nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    if tex_file:
        tex_node = nt.nodes.new("ShaderNodeTexImage")
        tex_node.image = load_img(tex_file)
        nt.links.new(tex_node.outputs["Color"], bsdf.inputs["Base Color"])
        if alpha_mode in ("BLEND", "CLIP"):
            nt.links.new(tex_node.outputs["Alpha"], bsdf.inputs["Alpha"])
    mat.blend_method = "BLEND" if alpha_mode == "BLEND" else ("CLIP" if alpha_mode == "CLIP" else "OPAQUE")
    mtoon = mat.vrm_addon_extension.mtoon1
    mtoon.alpha_mode = "BLEND" if alpha_mode == "BLEND" else ("MASK" if alpha_mode == "CLIP" else "OPAQUE")
    if alpha_mode == "CLIP":
        mtoon.alpha_cutoff = 0.35

slot_overrides = cfg.get("slot_textures", {})
for obj in bpy.data.objects:
    if obj.type != "MESH":
        continue
    for slot_idx, ms in enumerate(obj.material_slots):
        mat = ms.material
        if not mat:
            continue
        ov = slot_overrides.get(f"{obj.name}:{slot_idx}")
        if ov:
            mat = mat.copy()
            ms.material = mat
            set_mat_texture(mat, ov.get("file"), ov.get("alpha", "OPAQUE"), ov.get("color"))
        else:
            # Normalize any embedded FBX image node cleanly
            mat.use_backface_culling = False
            if mat.node_tree:
                for n in mat.node_tree.nodes:
                    if n.type == "BSDF_PRINCIPLED":
                        n.inputs["Roughness"].default_value = 0.72
                        if "Specular IOR Level" in n.inputs:
                            n.inputs["Specular IOR Level"].default_value = 0.25

# Configure VRM 1.0 extension
ext = arm.data.vrm_addon_extension
ext.spec_version = "1.0"
meta = ext.vrm1.meta
meta.vrm_name = cfg["name"]
meta.authors.clear()
a = meta.authors.add()
a.value = cfg["creator"]

hb = ext.vrm1.humanoid.human_bones
for vrm_field, bone_name in cfg["human_bones"].items():
    if hasattr(hb, vrm_field) and bone_name in arm.data.bones:
        getattr(hb, vrm_field).node.bone_name = bone_name

# Bind VRM 1.0 expressions on Body
ex = ext.vrm1.expressions.preset
if body and body.data.shape_keys:
    sk_names = {k.name for k in body.data.shape_keys.key_blocks}
    def bind_expr(preset_attr, pairs):
        expr = getattr(ex, preset_attr, None)
        if not expr:
            return
        expr.morph_target_binds.clear()
        for sk, wt in pairs:
            if sk in sk_names:
                b = expr.morph_target_binds.add()
                b.node.mesh_object_name = "Body"
                b.index = sk
                b.weight = wt
    bind_expr("aa", [("vrc.v_aa", 1.0)])
    bind_expr("ih", [("vrc.v_ih", 1.0)])
    bind_expr("ou", [("vrc.v_ou", 1.0)])
    bind_expr("ee", [("vrc.v_e", 1.0)])
    bind_expr("oh", [("vrc.v_oh", 1.0)])
    bind_expr("blink", [("vrc.blink", 1.0)])
    bind_expr("blink_left", [("eyeBlinkLeft", 1.0)])
    bind_expr("blink_right", [("eyeBlinkRight", 1.0)])
    bind_expr("happy", [("Mouth - Smile Wide", 0.85), ("Eye - Blink Happy L", 0.65), ("Eye - Blink Happy R", 0.65)])
    bind_expr("angry", [("Brow - Anger", 0.9), ("Mouth - Frown", 0.75)])
    bind_expr("sad", [("Brow - Sad", 0.9), ("Eye - Sad", 0.8), ("Mouth - Frown 2", 0.75)])
    bind_expr("surprised", [("Brow - Surprise", 0.9), ("Eye - Surprise", 0.85)])
    bind_expr("relaxed", [("Eyes - Blink Calm", 0.75), ("Mouth - Relax", 0.75)])

# Add SpringBone chains on hair/ear/tail/skirt/ribbon root bones (skip boob/breast; dangle.js repairs those cleanly)
sb = ext.spring_bone1
sb.springs.clear()
visited = set()
for b in arm.data.bones:
    low = b.name.lower()
    if any(k in low for k in ("boob", "breast")):
        continue
    if b.parent and any(k in low for k in ("hair", "pigtail", "bang", "tail", "ear", "skirt", "ribbon")):
        if not any(k in b.parent.name.lower() for k in ("hair", "pigtail", "bang", "tail", "ear", "skirt", "ribbon")):
            chain = []
            cur = b
            while cur and cur.name not in visited and len(chain) < 8:
                if not chain or (cur.head_local - chain[-1].head_local).length >= 0.008:
                    visited.add(cur.name)
                    chain.append(cur)
                cur = cur.children[0] if cur.children else None
            if len(chain) >= 2:
                sp = sb.springs.add()
                sp.name = b.name
                for jb in chain:
                    j = sp.joints.add()
                    j.node.bone_name = jb.name
                    j.stiffness = 0.58
                    j.drag_force = 0.52
                    j.hit_radius = 0.016

# Cap any oversized FBX-embedded textures at 1024px so VRM loads fast in WebGL
for img in bpy.data.images:
    w, h = img.size
    if w > 1024 or h > 1024:
        scale = 1024.0 / max(w, h)
        img.scale(max(1, int(w * scale)), max(1, int(h * scale)))

res = bpy.ops.export_scene.vrm(
    filepath=cfg["out_vrm"],
    armature_object_name="Armature",
    export_invisibles=True,
    export_try_sparse_sk=True,
    ignore_warning=True,
)
print("Export result:", res, "->", cfg["out_vrm"])
"""


def build_slot_textures(
    avatar_id: str,
    ext_root: pathlib.Path,
    tex_out_dir: pathlib.Path,
    guid_to_path: dict[str, str],
    body_mats: dict[int, str],
) -> dict[str, dict[str, Any]]:
    overrides: dict[str, dict[str, Any]] = {}

    def add_mat(mesh: str, slot: int, mat_rel: str, alpha: str = "OPAQUE", color: list[float] | None = None) -> None:
        mp = ext_root / mat_rel
        if not mp.exists():
            return
        info = parse_unity_material(mp, guid_to_path)
        main_tex = info["tex"].get("_MainTex")
        mask_tex = info["tex"].get("_AlphaMask") or info["tex"].get("_ClippingMask")
        tf = bake_texture(ext_root, tex_out_dir, main_tex, mask_tex)
        if mask_tex and alpha == "OPAQUE":
            alpha = "CLIP"
        overrides[f"{mesh}:{slot}"] = {"file": tf, "alpha": alpha, "color": color or info["colors"].get("_Color")}

    for slot, mrel in body_mats.items():
        low = mrel.lower()
        if "emote" in low or "transparent" in low:
            # Keep transparent blush/tears overlay subtle & non-blocking
            overrides[f"Body:{slot}"] = {"file": None, "alpha": "BLEND", "color": [1.0, 1.0, 1.0, 0.0]}
        elif "lash" in low:
            add_mat("Body", slot, mrel, alpha="CLIP")
        else:
            add_mat("Body", slot, mrel, alpha="OPAQUE")

    if avatar_id == "nillie":
        # Explicit Blender Body slot order (0 Face, 1 Emote, 2 Lashes, 3 EyeL, 4 EyeR, 5 BodySkin, 6 Nails, 7 Sclera)
        add_mat("Body", 0, "Assets/NILLIE/skin/head/Face.mat", alpha="OPAQUE")
        overrides["Body:1"] = {"file": None, "alpha": "BLEND", "color": [1.0, 1.0, 1.0, 0.0]}
        add_mat("Body", 2, "Assets/NILLIE/skin/Eye Lashes 3.mat", alpha="CLIP")
        add_mat("Body", 3, "Assets/NILLIE/skin/Eyes/Eye L.mat", alpha="OPAQUE")
        add_mat("Body", 4, "Assets/NILLIE/skin/Eyes/Eye R 1.mat", alpha="OPAQUE")
        add_mat("Body", 5, "Assets/NILLIE/skin/body/Body.mat", alpha="OPAQUE")
        overrides["Body:6"] = {"file": None, "alpha": "OPAQUE", "color": [0.1, 0.08, 0.12, 1.0]}
        overrides["Body:7"] = {"file": None, "alpha": "OPAQUE", "color": [1.0, 1.0, 1.0, 1.0]}
        for m in ["4 COIL PIGTAILS", "4 COIL PIGTAILS S", "4 LONG HAIR", "4 LONG HAIR S", "4 SHORT HAIR", "4 SHORT HAIR S", "4 STRAIGHT PIGTAILS", "4 STRAIGHT PIGTAILS S", "7 CAT EARS"]:
            add_mat(m, 0, "Assets/NILLIE/Hair Colors/Black/2.mat", alpha="CLIP")
        add_mat("1 BAGGY TOP", 0, "Assets/NILLIE/clothes/comfy set/1 1.mat")
        add_mat("2 SHORTS", 0, "Assets/NILLIE/clothes/comfy set/1 1.mat")
        # Scarlett Hotdog V4 default Light skin texture
        hotdog_tex = bake_texture(
            ext_root,
            tex_out_dir,
            "Assets/Scarlett Hotdog Dick V4/Dependencies/Textures/Scarlett PP New Textures/Scarlett Hotdog PP Light New.png",
            None,
        )
        if hotdog_tex:
            overrides["8 HOTDOG:0"] = {"file": hotdog_tex, "alpha": "OPAQUE", "color": [1.0, 1.0, 1.0, 1.0]}
        # Dorm Bed default Pink textures (slots 0=bed, 1=emission, 2=wood)
        for slot_idx, trel in (
            (0, "Assets/Dorm Bed/Materials/Textures/All Pink.jpg"),
            (1, "Assets/Dorm Bed/Materials/Textures/Pink Emission.jpg"),
            (2, "Assets/Dorm Bed/Materials/Textures/360_F_166544573_4XQicLyGnsCvKZi2KifqFqPpu73DYLPT.jpg"),
        ):
            bt = bake_texture(ext_root, tex_out_dir, trel, None)
            if bt:
                overrides[f"9 DORM BED:{slot_idx}"] = {"file": bt, "alpha": "OPAQUE", "color": [1.0, 1.0, 1.0, 1.0]}
        # Clear glass lenses
        overrides["5 GLASSES THICK:0"] = {"file": None, "alpha": "BLEND", "color": [0.85, 0.92, 1.0, 0.22]}
    elif avatar_id == "sky":
        for m in ["4 LONG FRILLY", "4 SHORT ", "4 SHORT PONY"]:
            add_mat(m, 0, "Assets/sky/Hair Colors/Black/1.mat", alpha="CLIP")
        overrides["5 GLASSES THICK:0"] = {"file": None, "alpha": "BLEND", "color": [0.85, 0.92, 1.0, 0.22]}
        overrides["Body:1"] = {"file": None, "alpha": "BLEND", "color": [1.0, 1.0, 1.0, 0.0]}
        if "Body:2" not in overrides or not overrides["Body:2"].get("file"):
            overrides["Body:2"] = {"file": None, "alpha": "OPAQUE", "color": [0.05, 0.05, 0.06, 1.0]}
        overrides["Body:5"] = {"file": None, "alpha": "OPAQUE", "color": [0.96, 0.82, 0.86, 1.0]}

    return overrides


def patch_vrm_glb_materials(vrm_path: pathlib.Path, slot_textures: dict[str, dict[str, Any]]) -> None:
    """Ensure exported VRM GLB primitives carry exact alphaMode, alphaCutoff, and baseColorFactor."""
    data = vrm_path.read_bytes()
    magic, version, _total = struct.unpack("<III", data[:12])
    if magic != 0x46546C67 or version != 2:
        raise RuntimeError(f"Unexpected GLB header in {vrm_path}")
    c0_len, c0_type = struct.unpack("<II", data[12:20])
    if c0_type != 0x4E4F534A:
        raise RuntimeError(f"Expected JSON chunk first in {vrm_path}")
    gltf = json.loads(data[20 : 20 + c0_len].decode("utf-8"))
    rest = data[20 + c0_len :]

    node_meshes: dict[str, dict[str, Any]] = {}
    for n in gltf.get("nodes", []):
        if "mesh" in n and n.get("name"):
            node_meshes[n["name"]] = gltf["meshes"][n["mesh"]]

    mats = gltf.setdefault("materials", [])
    for key, ov in slot_textures.items():
        mesh_name, slot_str = key.rsplit(":", 1)
        mesh = node_meshes.get(mesh_name)
        if not mesh:
            continue
        slot_idx = int(slot_str)
        prims = mesh.get("primitives", [])
        if slot_idx < 0 or slot_idx >= len(prims):
            continue
        prim = prims[slot_idx]
        mat = copy.deepcopy(mats[prim["material"]])
        mats.append(mat)
        prim["material"] = len(mats) - 1

        alpha = ov.get("alpha", "OPAQUE")
        if alpha == "BLEND":
            mat["alphaMode"] = "BLEND"
            mat.pop("alphaCutoff", None)
        elif alpha == "CLIP":
            mat["alphaMode"] = "MASK"
            mat["alphaCutoff"] = 0.35
        else:
            mat.pop("alphaMode", None)
            mat.pop("alphaCutoff", None)

        if ov.get("file") is None and ov.get("color"):
            pbr = mat.setdefault("pbrMetallicRoughness", {})
            pbr["baseColorFactor"] = [float(x) for x in ov["color"]]
            pbr.pop("baseColorTexture", None)

    # Patch VRMC_springBone with body/head/glasses colliders, non-zero hair gravity, and zero-length joint filtering.
    sb = gltf.get("extensions", {}).get("VRMC_springBone")
    hb = gltf.get("extensions", {}).get("VRMC_vrm", {}).get("humanoid", {}).get("humanBones", {})
    nodes = gltf.get("nodes", [])
    if isinstance(sb, dict) and isinstance(hb, dict) and nodes:
        colliders: list[dict[str, Any]] = []
        group_indices: dict[str, int] = {}
        collider_groups: list[dict[str, Any]] = []

        def node_of(hbone: str) -> int | None:
            entry = hb.get(hbone)
            ni = entry.get("node") if isinstance(entry, dict) else None
            return ni if isinstance(ni, int) and 0 <= ni < len(nodes) else None

        def add_group(gname: str, specs: list[tuple[str, dict[str, Any]]]) -> None:
            c_idxs: list[int] = []
            for hbone, shape in specs:
                ni = node_of(hbone)
                if ni is None:
                    continue
                c_idxs.append(len(colliders))
                colliders.append({"node": ni, "shape": shape})
            if c_idxs:
                group_indices[gname] = len(collider_groups)
                collider_groups.append({"name": gname, "colliders": c_idxs})

        add_group("Head", [
            ("head", {"sphere": {"offset": [0.0, 0.072, 0.022], "radius": 0.074}}),
            ("neck", {"sphere": {"offset": [0.0, 0.050, 0.005], "radius": 0.052}}),
        ])
        add_group("Torso", [
            ("chest", {"capsule": {"offset": [0.0, 0.020, 0.010], "tail": [0.0, 0.160, 0.015], "radius": 0.095}}),
            ("spine", {"sphere": {"offset": [0.0, 0.040, 0.005], "radius": 0.088}}),
            ("hips", {"sphere": {"offset": [0.0, 0.0, 0.0], "radius": 0.105}}),
        ])
        add_group("Arms", [
            ("leftUpperArm", {"capsule": {"offset": [0.0, 0.0, 0.0], "tail": [0.0, 0.210, 0.0], "radius": 0.042}}),
            ("rightUpperArm", {"capsule": {"offset": [0.0, 0.0, 0.0], "tail": [0.0, 0.210, 0.0], "radius": 0.042}}),
            ("leftLowerArm", {"capsule": {"offset": [0.0, 0.0, 0.0], "tail": [0.0, 0.190, 0.0], "radius": 0.036}}),
            ("rightLowerArm", {"capsule": {"offset": [0.0, 0.0, 0.0], "tail": [0.0, 0.190, 0.0], "radius": 0.036}}),
            ("leftHand", {"sphere": {"offset": [0.0, 0.040, 0.0], "radius": 0.036}}),
            ("rightHand", {"sphere": {"offset": [0.0, 0.040, 0.0], "radius": 0.036}}),
        ])
        add_group("Legs", [
            ("leftUpperLeg", {"capsule": {"offset": [0.0, -0.020, 0.0], "tail": [0.0, -0.320, 0.0], "radius": 0.068}}),
            ("rightUpperLeg", {"capsule": {"offset": [0.0, -0.020, 0.0], "tail": [0.0, -0.320, 0.0], "radius": 0.068}}),
        ])

        sb["colliders"] = colliders
        sb["colliderGroups"] = collider_groups

        def t_len(node_idx: int) -> float:
            tr = nodes[node_idx].get("translation", [0.0, 0.0, 0.0])
            return (float(tr[0]) ** 2 + float(tr[1]) ** 2 + float(tr[2]) ** 2) ** 0.5

        patched_springs: list[dict[str, Any]] = []
        for sp in sb.get("springs", []):
            raw_joints = sp.get("joints", [])
            if not raw_joints:
                continue
            kept = [raw_joints[0]]
            for j in raw_joints[1:]:
                ni = j.get("node")
                if isinstance(ni, int) and 0 <= ni < len(nodes) and t_len(ni) >= 0.008:
                    kept.append(j)
            if len(kept) < 2:
                continue
            first_node_idx = kept[0]["node"]
            low = str(nodes[first_node_idx].get("name", sp.get("name", ""))).lower()
            if "bang" in low:
                stiffness, gravity_power, drag_force, hit_radius = 0.95, 0.12, 0.58, 0.012
                gnames = ("Head", "Torso", "Arms")
            elif "hair" in low or "pigtail" in low:
                stiffness, gravity_power, drag_force, hit_radius = 0.58, 0.14, 0.52, 0.016
                gnames = ("Head", "Torso", "Arms")
            elif "ear" in low:
                stiffness, gravity_power, drag_force, hit_radius = 1.05, 0.02, 0.50, 0.015
                gnames = ("Head",)
            elif "skirt" in low or "tail" in low or "ribbon" in low:
                stiffness, gravity_power, drag_force, hit_radius = 0.55, 0.10, 0.48, 0.020
                gnames = ("Torso", "Arms", "Legs")
            else:
                stiffness, gravity_power, drag_force, hit_radius = 0.60, 0.10, 0.50, 0.016
                gnames = ("Head", "Torso", "Arms")
            for j in kept:
                j["stiffness"] = stiffness
                j["gravityPower"] = gravity_power
                j["dragForce"] = drag_force
                j["hitRadius"] = hit_radius
                j["gravityDir"] = [0.0, -1.0, 0.0]
            sp["joints"] = kept
            sp["colliderGroups"] = [group_indices[g] for g in gnames if g in group_indices]
            if not sp.get("name"):
                sp["name"] = str(nodes[first_node_idx].get("name", ""))
            patched_springs.append(sp)
        sb["springs"] = patched_springs

    new_json = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    pad = (-len(new_json)) % 4
    if pad:
        new_json += b" " * pad
    new_total = 12 + 8 + len(new_json) + len(rest)
    vrm_path.write_bytes(
        struct.pack("<III", 0x46546C67, 2, new_total)
        + struct.pack("<II", len(new_json), 0x4E4F534A)
        + new_json
        + rest
    )


def process_avatar(avatar_id: str) -> None:
    spec = PACKAGES[avatar_id]
    pkg: pathlib.Path = spec["pkg"]
    if not pkg.exists():
        raise FileNotFoundError(f"Package not found: {pkg}")

    out_dir = AVATARS_ROOT / avatar_id
    tex_dir = out_dir / "textures"
    out_dir.mkdir(parents=True, exist_ok=True)
    tex_dir.mkdir(parents=True, exist_ok=True)

    print(f"[{avatar_id}] Streaming {pkg.name} ...")
    guid_to_path, path_to_guid = stream_extract(pkg, out_dir, spec["extract_prefixes"])
    ext_root = out_dir / "_extracted"

    fbx_path = ext_root / spec["fbx_path"]
    fbx_meta = fbx_path.with_name(fbx_path.name + ".meta")
    scene_path = ext_root / spec["scene_path"]

    human_bones = parse_fbx_human_bones(fbx_meta)
    fbx_guid = path_to_guid[spec["fbx_path"]]
    body_mats, body_bs = parse_body_scene_overrides(scene_path, fbx_guid, guid_to_path)
    slot_textures = build_slot_textures(avatar_id, ext_root, tex_dir, guid_to_path, body_mats)

    hotdog_fbx = ext_root / "Assets/Scarlett Hotdog Dick V4/Dependencies/FBX/Scarlett PP V10.fbx"
    has_hotdog = avatar_id == "nillie" and hotdog_fbx.exists()

    bed_fbx = None
    if avatar_id == "nillie" and (ext_root / "Assets/Dorm Bed").exists():
        fbxs = sorted((ext_root / "Assets/Dorm Bed").rglob("*.fbx"))
        if fbxs:
            bed_fbx = fbxs[0]
    has_bed = bed_fbx is not None

    sfx_buttons = extract_sps_sfx(ext_root, out_dir)
    if sfx_buttons:
        print(f"[{avatar_id}] Extracted {len(sfx_buttons)} Wholesome SPS SFX clips")

    if avatar_id == "nillie":
        manifest = build_nillie_manifest(ext_root, tex_dir, guid_to_path, has_hotdog, has_bed=has_bed, sfx_buttons=sfx_buttons)
    else:
        manifest = build_sky_manifest(ext_root, tex_dir, guid_to_path, sfx_buttons=sfx_buttons)

    (out_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    cfg_path = out_dir / "_blender_cfg.json"
    out_vrm = out_dir / spec["vrm_file"]
    cfg_path.write_text(
        json.dumps({
            "name": spec["name"],
            "creator": spec["creator"],
            "fbx_path": str(fbx_path),
            "hotdog_fbx": str(hotdog_fbx) if has_hotdog else None,
            "bed_fbx": str(bed_fbx) if has_bed else None,
            "tex_dir": str(tex_dir),
            "out_vrm": str(out_vrm),
            "human_bones": human_bones,
            "body_bs_defaults": {str(k): v for k, v in body_bs.items()},
            "slot_textures": slot_textures,
        }),
        encoding="utf-8",
    )

    bscript_path = out_dir / "_blender_export.py"
    bscript_path.write_text(BLENDER_EXPORT_SCRIPT, encoding="utf-8")

    print(f"[{avatar_id}] Running headless Blender VRM 1.0 export -> {out_vrm} ...")
    res = subprocess.run(
        ["blender", "-b", "--disable-autoexec", "--python-exit-code", "1", "-P", str(bscript_path), "--", str(cfg_path)],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        print(res.stdout[-2000:])
        print(res.stderr[-2000:], file=sys.stderr)
        raise RuntimeError(f"Blender export failed for {avatar_id}")
    for line in res.stdout.splitlines():
        if any(k in line for k in ("Body shape keys kept:", "Transferred sculpt shape keys", "Added procedural shrink", "Export result:")):
            print(f"[{avatar_id}] {line}")
    patch_vrm_glb_materials(out_vrm, slot_textures)


def ensure_sakura_manifest() -> None:
    sakura_dir = AVATARS_ROOT / "sakura-street"
    if not (sakura_dir / "Nova.vrm").exists():
        return
    manifest = {
        "id": "sakura-street",
        "name": "Nova (Sakura Street)",
        "creator": "Asunaro",
        "vrm_file": "Nova.vrm",
        "all_meshes": [],
        "always_visible": [],
        "ear_bones": [],
        "tail_bones": [],
        "fit_rules": [],
        "presets": [],
        "defaults": {},
        "categories": {"closet": [], "body": [], "colors": [], "vrchat": []},
    }
    (sakura_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def main() -> int:
    ap = argparse.ArgumentParser(description="Convert downloaded VRChat .unitypackage avatars to VRM 1.0")
    ap.add_argument("--nillie", action="store_true")
    ap.add_argument("--sky", action="store_true")
    ap.add_argument("--all", action="store_true")
    args = ap.parse_args()

    targets = []
    if args.all or (not args.nillie and not args.sky):
        targets = ["nillie", "sky"]
    else:
        if args.nillie:
            targets.append("nillie")
        if args.sky:
            targets.append("sky")

    ensure_sakura_manifest()
    for t in targets:
        process_avatar(t)
    return 0


if __name__ == "__main__":
    sys.exit(main())
