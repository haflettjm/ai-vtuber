// Nova's driver for this stage. It listens to Nova's events and gives the engine her voice, clothes,
// face and gestures. The wardrobe, face and camera parts come from Nova's own avatar page.
import { buildMove, makeClip, makeMove } from './moves';
import { withoutCues } from './cues';
import { FaceLayer, glide } from './moves/faceLayer.js';
import * as THREE from 'three';
import { vrmEngine } from '@/core/vrmEngine';
import { sceneManager } from '@/core/scene/sceneManager';
import { embedSceneFromSearch } from '@/embed/registry';
import { setHeavyPreloadOverride } from '@/lib/heavyPreload';
import { AsyncChunkQueue } from '@/director/hostAudio';
import { APP_CONFIG } from '@/config';
import { MOTION_CATALOG } from '@/motion/catalog';
import { loadDevDrawerSettings, storeDevDrawerSettings } from '@/components/dev-drawer/storage';
import { saveLook, setLook } from './look';
import { isNovaDesktop } from './mode';
import { dangle } from './dangle';
import { motionAssetManager } from '@/motion/pipeline/motionAssetManager';
import { arbitrateCanonicalEyelids } from '@/motion/mannequin/canonicalMannequin';
import { endPageReply } from './pageVoice';
import { trouble } from './trouble';

const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
const damp = (a, b, k, dt) => a + (b - a) * (1 - Math.exp(-k * dt));
const ARKIT_52 = [
  'eyeBlinkLeft', 'eyeLookDownLeft', 'eyeLookInLeft', 'eyeLookOutLeft', 'eyeLookUpLeft', 'eyeSquintLeft', 'eyeWideLeft',
  'eyeBlinkRight', 'eyeLookDownRight', 'eyeLookInRight', 'eyeLookOutRight', 'eyeLookUpRight', 'eyeSquintRight', 'eyeWideRight',
  'jawForward', 'jawLeft', 'jawRight', 'jawOpen',
  'mouthClose', 'mouthFunnel', 'mouthPucker', 'mouthLeft', 'mouthRight',
  'mouthSmileLeft', 'mouthSmileRight', 'mouthFrownLeft', 'mouthFrownRight',
  'mouthDimpleLeft', 'mouthDimpleRight', 'mouthStretchLeft', 'mouthStretchRight',
  'mouthRollLower', 'mouthRollUpper', 'mouthShrugLower', 'mouthShrugUpper',
  'mouthPressLeft', 'mouthPressRight', 'mouthLowerDownLeft', 'mouthLowerDownRight',
  'mouthUpperUpLeft', 'mouthUpperUpRight',
  'browDownLeft', 'browDownRight', 'browInnerUp', 'browOuterUpLeft', 'browOuterUpRight',
  'cheekPuff', 'cheekSquintLeft', 'cheekSquintRight',
  'noseSneerLeft', 'noseSneerRight', 'tongueOut',
];
const ARKIT_IDX = Object.fromEntries(ARKIT_52.map((n, i) => [n, i]));
let vrm = null, speaking = false, vrchatFaceOverride = 'auto';

// Wardrobe
const normMesh = s => String(s || '').trim().replace(/[\s_]+/g, '_').replace(/_+$/, '').toLowerCase();
function getMeshMaterialSlots(root) {
  const slots = [];
  root.traverse(obj => {
    if (!obj.isMesh) return;
    if (Array.isArray(obj.material)) {
      for (const mat of obj.material) slots.push({ obj, mat });
    } else {
      slots.push({ obj, mat: obj.material });
    }
  });
  return slots;
}
const sceneMeshes = new Map();
const meshShapeKeys = new Map();
const baselineMaterials = new Map();
const swatchTexCache = new Map();
let catalogAvatars = [], currentAvatarId = '', currentManifest = null, currentValues = {};
let wardrobeVersion = 0;
let initialAvatarId = null, loadedAvatarId = null, avatarLoad = null;
function setMeshShapeKey(meshName, skName, value) {
  const list = meshShapeKeys.get(normMesh(meshName))?.get(skName);
  if (!list) return;
  const v = clamp(value, 0, 1);
  for (const { influences, index } of list) influences[index] = v;
}
function setAllShapeKey(skName, value) {
  const v = clamp(value, 0, 1);
  const target = skName.toLowerCase();
  for (const skMap of meshShapeKeys.values()) {
    for (const [name, list] of skMap) {
      if (name.toLowerCase() !== target) continue;
      for (const { influences, index } of list) influences[index] = v;
    }
  }
}
async function loadSwatchTexture(url, origTex) {
  if (!url || !origTex) return null;
  const key = `${url}|${origTex.flipY}|${origTex.colorSpace || ''}`;
  if (swatchTexCache.has(key)) return swatchTexCache.get(key);
  const p = fetch(url).then(r => {
    if (!r.ok) throw new Error('Texture fetch failed');
    return r.blob();
  }).then(b => createImageBitmap(b)).then(bmp => {
    const tex = new origTex.constructor(bmp);
    tex.flipY = origTex.flipY;
    tex.colorSpace = origTex.colorSpace;
    tex.wrapS = origTex.wrapS;
    tex.wrapT = origTex.wrapT;
    tex.magFilter = origTex.magFilter;
    tex.minFilter = origTex.minFilter;
    tex.anisotropy = origTex.anisotropy;
    tex.offset.copy(origTex.offset);
    tex.repeat.copy(origTex.repeat);
    tex.center.copy(origTex.center);
    tex.rotation = origTex.rotation;
    tex.needsUpdate = true;
    return tex;
  }).catch(() => null);
  swatchTexCache.set(key, p);
  return p;
}
function applyMaterialTexture(meshName, slotIdx, url) {
  const objs = sceneMeshes.get(normMesh(meshName));
  if (!objs) return;
  for (const root of objs) {
    const slots = getMeshMaterialSlots(root);
    const entry = slots[slotIdx];
    const mat = entry?.mat;
    if (!mat) continue;
    const base = baselineMaterials.get(mat.uuid);
    const origTex = base?.map || mat.map;
    if (!origTex) continue;
    loadSwatchTexture(url, origTex).then(tex => {
      if (!tex) return;
      mat.map = tex;
      if ('shadeMultiplyTexture' in mat && mat.shadeMultiplyTexture) mat.shadeMultiplyTexture = tex;
      if (mat.uniforms?.map) mat.uniforms.map.value = tex;
      mat.needsUpdate = true;
    });
  }
}
function applyHueShift(meshNames, slotFilter, hueNorm) {
  for (const mName of meshNames) {
    const objs = sceneMeshes.get(normMesh(mName));
    if (!objs) continue;
    for (const root of objs) {
      const slots = getMeshMaterialSlots(root);
      slots.forEach(({ mat }, idx) => {
        if (!mat || (slotFilter && !slotFilter.includes(idx))) return;
        const base = baselineMaterials.get(mat.uuid);
        if (!base || !mat.color) return;
        mat.color.copy(base.color);
        if (hueNorm > .005) {
          mat.color.setHSL(hueNorm % 1, .65, .75);
        }
      });
    }
  }
}
// The body sliders of the full app. They move bones, so they work on every avatar.
let bodyNow = '';
function applyBody() {
  const body = { ...APP_CONFIG.bodyMorph.default, ...currentValues.stage_body };
  const key = JSON.stringify(body);
  if (key === bodyNow && key === JSON.stringify({ ...body, ...vrmEngine.getBodyMorphConfig() })) return;
  bodyNow = key;
  storeDevDrawerSettings({ bodyMorph: body, outfitBodyMorph: {} });
  for (const [part, value] of Object.entries(body)) vrmEngine.setBodyPartScale(part, value);
}
// Body sliders used before Nova kept them were saved in this browser only. Hand them over once.
function adoptOldBody() {
  if (!location.pathname.startsWith('/theater') || localStorage.getItem('nova-body-moved')) return;
  localStorage.setItem('nova-body-moved', '1');
  const old = loadDevDrawerSettings()?.bodyMorph;
  if (currentValues.stage_body || !old) return;
  if (Object.entries(old).some(([k, v]) => Math.abs(v - (APP_CONFIG.bodyMorph.default[k] ?? 1)) > 1e-4)) {
    currentValues.stage_body = old;
    saveLook({ stage_body: old });
  }
}
function shareLook() { setLook({ id: currentAvatarId, manifest: currentManifest, values: currentValues }); }
function evalFitWhen(rule, values) {
  if (typeof rule.when === 'string' && rule.when.trim()) {
    return rule.when.split('&&').every(part => {
      const m = part.trim().match(/^([a-zA-Z0-9_]+)\s*==\s*['"]?([^'"]+)['"]?$/);
      if (!m) return false;
      const actual = values[m[1]];
      if (m[2] === 'true') return actual === true;
      if (m[2] === 'false') return actual === false;
      return String(actual ?? '') === m[2];
    });
  }
  return values[rule.when_key] === rule.equals;
}
function applyMaterialColor(meshName, slotIdx, rgb, tint = null) {
  const objs = sceneMeshes.get(normMesh(meshName));
  if (!objs) return;
  for (const root of objs) {
    const slots = getMeshMaterialSlots(root);
    const mat = slots[slotIdx]?.mat;
    if (!mat || !mat.color) continue;
    if (rgb && rgb.length >= 3) {
      mat.color.setRGB(rgb[0], rgb[1], rgb[2]);
    } else if (tint && tint.length >= 3) {
      mat.color.setRGB(tint[0], tint[1], tint[2]);
    }
    mat.needsUpdate = true;
  }
}
function applyWetness(meshNames, isWet) {
  for (const mName of meshNames) {
    const objs = sceneMeshes.get(normMesh(mName));
    if (!objs) continue;
    for (const root of objs) {
      for (const { mat } of getMeshMaterialSlots(root)) {
        if (!mat) continue;
        const base = baselineMaterials.get(mat.uuid);
        if ('roughness' in mat) {
          mat.roughness = isWet ? 0.22 : (base?.roughness ?? 0.72);
        }
        if ('metalness' in mat) {
          mat.metalness = isWet ? 0.08 : (base?.metalness ?? 0.0);
        }
        mat.needsUpdate = true;
      }
    }
  }
}
function applyWardrobe(manifest, values) {
  if (vrm) applyBody();
  if (!vrm || !manifest) return;
  const visSet = new Set((manifest.always_visible || []).map(normMesh));
  const allControls = Object.values(manifest.categories || {}).flat();

  for (const ctrl of allControls) {
    const val = values[ctrl.key];
    if (ctrl.type === 'select') {
      const opt = (ctrl.options || []).find(o => o.id === val) || (ctrl.options || [])[0];
      if (opt?.meshes) for (const m of opt.meshes) visSet.add(normMesh(m));
    } else if (ctrl.type === 'toggle' && val === true && ctrl.meshes) {
      for (const m of ctrl.meshes) visSet.add(normMesh(m));
    }
  }
  for (const rule of (manifest.fit_rules || [])) {
    if (evalFitWhen(rule, values) && Array.isArray(rule.hide_meshes)) {
      for (const m of rule.hide_meshes) visSet.delete(normMesh(m));
    }
  }
  for (const mName of (manifest.all_meshes || [])) {
    const key = normMesh(mName);
    const objs = sceneMeshes.get(key);
    if (!objs) continue;
    const visible = visSet.has(key);
    for (const obj of objs) {
      obj.visible = visible;
      obj.traverse(c => {
        if (c.isMesh) {
          c.visible = visible;
          for (const m of [c.material].flat()) if (m) m.visible = true;
        }
      });
    }
  }

  // Reset managed blendshapes before applying rules & sliders
  const managedSk = new Set();
  for (const rule of (manifest.fit_rules || [])) {
    for (const sk of Object.keys(rule.blendshapes || {})) managedSk.add(sk);
    for (const [mName, map] of Object.entries(rule.mesh_blendshapes || {})) {
      for (const sk of Object.keys(map || {})) setMeshShapeKey(mName, sk, 0);
    }
  }
  for (const ctrl of allControls) {
    if (ctrl.blendshape) managedSk.add(ctrl.blendshape);
    if (ctrl.blendshapes) for (const sk of Object.keys(ctrl.blendshapes)) managedSk.add(sk);
    if (ctrl.bipolar) for (const sk of ctrl.bipolar) managedSk.add(sk);
  }
  for (const sk of managedSk) setAllShapeKey(sk, 0);

  for (const rule of (manifest.fit_rules || [])) {
    if (evalFitWhen(rule, values)) {
      for (const [sk, w] of Object.entries(rule.blendshapes || {})) setAllShapeKey(sk, w);
      for (const [mName, map] of Object.entries(rule.mesh_blendshapes || {})) {
        for (const [sk, w] of Object.entries(map || {})) setMeshShapeKey(mName, sk, w);
      }
    }
  }
  const flatChest = values.flat_chest === true;
  const wetMeshes = new Set();
  const baseSkinTexQueue = [];
  const overlayTexQueue = [];

  for (const ctrl of allControls) {
    const val = values[ctrl.key];
    if (ctrl.type === 'toggle') {
      if (val === true && ctrl.blendshapes) {
        for (const [sk, w] of Object.entries(ctrl.blendshapes)) setAllShapeKey(sk, w);
      }
      if (val === true && ctrl.textures) {
        for (const t of ctrl.textures) if (t?.file) overlayTexQueue.push(t);
      }
      if (val === true && ctrl.wet_meshes) {
        for (const m of ctrl.wet_meshes) wetMeshes.add(m);
      }
    } else if (ctrl.type === 'slider') {
      const num = Number(val ?? 0);
      if (ctrl.blendshape) setAllShapeKey(ctrl.blendshape, num);
      if (ctrl.bipolar && ctrl.bipolar.length === 2) {
        const [negSk, posSk] = ctrl.bipolar;
        if (flatChest && ctrl.key === 'chest_size') {
          setAllShapeKey(negSk, 0);
          setAllShapeKey(posSk, 0);
        } else {
          setAllShapeKey(negSk, clamp((.5 - num) * 2, 0, 1));
          setAllShapeKey(posSk, clamp((num - .5) * 2, 0, 1));
        }
      }
      if (ctrl.hue_meshes) applyHueShift(ctrl.hue_meshes, ctrl.hue_slots || null, num);
    } else if (ctrl.type === 'select') {
      const opt = (ctrl.options || []).find(o => o.id === val);
      if (opt?.textures) {
        for (const t of opt.textures) {
          if (!t?.file) continue;
          baseSkinTexQueue.push(t);
        }
      }
      if (opt?.colors) {
        for (const c of opt.colors) applyMaterialColor(c.mesh, c.slot, c.color);
      }
      if (opt?.tint && opt.textures?.[0]) {
        applyMaterialColor(opt.textures[0].mesh, opt.textures[0].slot, null, opt.tint);
      }
    }
  }
  // Apply base textures first, then decal overlays deterministically
  for (const t of baseSkinTexQueue) {
    applyMaterialTexture(t.mesh, t.slot, `/avatar/assets/${encodeURIComponent(manifest.id)}/textures/${encodeURIComponent(t.file)}`);
  }
  for (const t of overlayTexQueue) {
    applyMaterialTexture(t.mesh, t.slot, `/avatar/assets/${encodeURIComponent(manifest.id)}/textures/${encodeURIComponent(t.file)}`);
  }
  // Reset wet roughness on any mesh controlled by wet_meshes when turned off
  const allWetTargets = new Set();
  for (const ctrl of allControls) {
    if (ctrl.wet_meshes) for (const m of ctrl.wet_meshes) allWetTargets.add(m);
  }
  for (const m of allWetTargets) applyWetness([m], wetMeshes.has(m));

  vrchatFaceOverride = typeof values.vrchat_face === 'string' ? values.vrchat_face : 'auto';
}

const bindings = new Map(), meshMorphs = new Map();
function install(model) {
  if (!vrm && !avatarLoad) loadedAvatarId = initialAvatarId;
  vrm = model;
  for (const m of [sceneMeshes, meshShapeKeys, baselineMaterials, bindings, meshMorphs]) m.clear();
  const push = (map, key, value) => { if (!map.has(key)) map.set(key, []); map.get(key).push(value); };
  for (const e of vrm.expressionManager?.expressions ?? []) e.overrideMouth = 'none';
  vrm.scene.traverse(obj => {
    const p = obj.parent;
    const part = Boolean(obj.isMesh && p?.name && !p.isScene && !p.isBone && p.type === 'Group' && (p.children?.length >= 2 || obj.name.startsWith(p.name + '_')) && p.children.every(c => c.isMesh));
    if (obj.name && !part) push(sceneMeshes, normMesh(obj.name), obj);
    if (!obj.isMesh) return;
    for (const mat of [obj.material].flat())
      if (mat && !baselineMaterials.has(mat.uuid)) baselineMaterials.set(mat.uuid, { map: mat.map || null, color: mat.color?.clone() ?? null, roughness: mat.roughness ?? 0.72, metalness: mat.metalness ?? 0.0 });
    if (!obj.morphTargetDictionary || !obj.morphTargetInfluences) return;
    const owner = normMesh(part ? obj.parent.name : obj.name);
    if (!meshShapeKeys.has(owner)) meshShapeKeys.set(owner, new Map());
    for (const [key, index] of Object.entries(obj.morphTargetDictionary)) {
      push(meshMorphs, key, { influences: obj.morphTargetInfluences, index });
      push(meshShapeKeys.get(owner), key, { influences: obj.morphTargetInfluences, index });
    }
  });
  const useDirectArkit = meshMorphs.size >= 24;
  for (const name of ARKIT_52) for (const n of [name, name[0].toUpperCase() + name.slice(1)]) {
    if (bindings.has(name)) break;
    if (useDirectArkit && meshMorphs.has(n)) bindings.set(name, v => { for (const { influences, index } of meshMorphs.get(n)) influences[index] = v; });
    else if (vrm.expressionManager?.getExpression?.(n)) bindings.set(name, v => vrm.expressionManager.setValue(n, v));
    else if (meshMorphs.has(n)) bindings.set(name, v => { for (const { influences, index } of meshMorphs.get(n)) influences[index] = v; });
  }
  faces = new FaceLayer(vrm);
  dangle(vrm);
  vrmEngine.applySpringBoneTuning?.(vrm);
  vrmEngine.settleSpringBones?.(vrm);
  applyWardrobe(currentManifest, currentValues);
  // Measure actual bind standing hip height so Sky/Nillie (~0.72m) never report a false 20cm crouch.
  {
    const h = vrm.humanoid;
    const nHips = h?.getNormalizedBoneNode?.('hips');
    const nLFoot = h?.getNormalizedBoneNode?.('leftFoot');
    const nRFoot = h?.getNormalizedBoneNode?.('rightFoot');
    if (nHips && nLFoot && nRFoot) {
      vrm.scene.updateMatrixWorld(true);
      const hp = new THREE.Vector3(), lf = new THREE.Vector3(), rf = new THREE.Vector3();
      nHips.getWorldPosition(hp); nLFoot.getWorldPosition(lf); nRFoot.getWorldPosition(rf);
      const measured = hp.y - Math.min(lf.y, rf.y);
      if (Number.isFinite(measured) && measured > 0.35 && measured < 1.3) bindStandHipY = measured;
    }
  }
  extraMorphSprings.clear();
  for (const name of meshMorphs.keys()) {
    if (/^(?:Mouth|Eye|Eyes|Brow|Tongue|Emote)\s-\s|^Fcl_/i.test(name)) {
      extraMorphSprings.set(name, { x: 0, v: 0 });
    }
  }
}

let bindStandHipY = 0.72;
const extraMorphSprings = new Map();
let activeFaceRecipe = null;
let faceRecipeUntil = 0;

// Built-in artist morph + ARKit fallback recipes so both Sky/Nillie and VRoid/ARKit rigs stay expressive.
const FACE_RECIPE_PARTS = {
  smile: { artist: { 'Mouth - Smile': 1.5, mouthSmileLeft: 0.75, mouthSmileRight: 0.75 }, arkit: { mouthSmileLeft: 0.85, mouthSmileRight: 0.85 }, zone: 'mouth' },
  grin: { artist: { 'Mouth - Smile Wide': 1.45, mouthSmileLeft: 0.8, mouthSmileRight: 0.8, jawOpen: 0.16 }, arkit: { mouthSmileLeft: 1, mouthSmileRight: 1, jawOpen: 0.2 }, zone: 'mouth' },
  smirk: { artist: { 'Mouth - Smirk': 1.5, mouthSmileLeft: 0.82, mouthLeft: 0.35 }, arkit: { mouthSmileLeft: 0.85, mouthSmileRight: 0.15, mouthLeft: 0.35 }, zone: 'mouth' },
  lipbite: { artist: { 'Mouth - Lipbite': 1.35 }, arkit: { mouthRollLower: 0.85, mouthSmileLeft: 0.35, mouthSmileRight: 0.2 }, zone: 'mouth' },
  pout: { artist: { 'Mouth - Frown': 1.2, 'Mouth - Pucker': 0.55 }, arkit: { mouthPucker: 0.65, mouthFrownLeft: 0.65, mouthFrownRight: 0.65 }, zone: 'mouth' },
  kiss: { artist: { 'Mouth - Pucker': 1.35 }, arkit: { mouthPucker: 0.95, mouthFunnel: 0.35 }, zone: 'mouth' },
  tongue: { artist: { 'Tongue - Out': 1.15, 'Mouth - Smile Wide': 0.7, jawOpen: 0.22 }, arkit: { tongueOut: 0.95, jawOpen: 0.3 }, zone: 'mouth' },
  cat_mouth: { artist: { 'Mouth - ▲': 1.3 }, arkit: { mouthSmileLeft: 0.5, mouthSmileRight: 0.5, mouthPucker: 0.35 }, zone: 'mouth' },
  disgust: { artist: { 'Mouth - Disgust': 1.3, noseSneerLeft: 0.5, noseSneerRight: 0.5 }, arkit: { noseSneerLeft: 0.85, noseSneerRight: 0.85, mouthFrownLeft: 0.55, mouthFrownRight: 0.55 }, zone: 'mouth' },
  worry_mouth: { artist: { 'Mouth - Worry': 1.25 }, arkit: { mouthFrownLeft: 0.6, mouthFrownRight: 0.6, mouthPressLeft: 0.35, mouthPressRight: 0.35 }, zone: 'mouth' },
  frown: { artist: { 'Mouth - Frown 2': 1.3 }, arkit: { mouthFrownLeft: 0.8, mouthFrownRight: 0.8 }, zone: 'mouth' },
  gasp: { artist: { Oh: 0.8, jawOpen: 0.42 }, arkit: { jawOpen: 0.55, mouthFunnel: 0.6 }, zone: 'mouth' },
  relax_mouth: { artist: { 'Mouth - Relax': 1.0 }, arkit: { mouthSmileLeft: 0.3, mouthSmileRight: 0.3 }, zone: 'mouth' },
  wink: { artist: { 'Eye - Blink Happy L': 1.0 }, arkit: { eyeBlinkLeft: 1.0, cheekSquintLeft: 0.5 }, zone: 'eyes' },
  wink_r: { artist: { 'Eye - Blink Happy R': 1.0 }, arkit: { eyeBlinkRight: 1.0, cheekSquintRight: 0.5 }, zone: 'eyes' },
  bedroom_eyes: { artist: { 'Eye - Blink Sleepy L': 0.58, 'Eye - Blink Sleepy R': 0.58 }, arkit: { eyeSquintLeft: 0.62, eyeSquintRight: 0.62, eyeBlinkLeft: 0.32, eyeBlinkRight: 0.32 }, zone: 'eyes' },
  happy_eyes: { artist: { 'Eye - Blink Happy L': 0.52, 'Eye - Blink Happy R': 0.52 }, arkit: { cheekSquintLeft: 0.72, cheekSquintRight: 0.72, eyeSquintLeft: 0.55, eyeSquintRight: 0.55 }, zone: 'eyes' },
  wide_eyes: { artist: { 'Eye - Surprise': 1.35 }, arkit: { eyeWideLeft: 0.9, eyeWideRight: 0.9 }, zone: 'eyes' },
  sad_eyes: { artist: { 'Eye - Sad': 1.1 }, arkit: { eyeSquintLeft: 0.25, eyeSquintRight: 0.25, eyeLookDownLeft: 0.35, eyeLookDownRight: 0.35 }, zone: 'eyes' },
  squint: { artist: { eyeSquintLeft: 0.72, eyeSquintRight: 0.72 }, arkit: { eyeSquintLeft: 0.72, eyeSquintRight: 0.72 }, zone: 'eyes' },
  shut: { artist: { 'Eye - Blink Happy L': 1.0, 'Eye - Blink Happy R': 1.0 }, arkit: { eyeBlinkLeft: 1.0, eyeBlinkRight: 1.0 }, zone: 'eyes' },
  eyeroll: { artist: { 'Eye - Blink Sleepy L': 0.38, 'Eye - Blink Sleepy R': 0.38, eyeLookUpLeft: 0.95, eyeLookUpRight: 0.95 }, arkit: { eyeLookUpLeft: 0.95, eyeLookUpRight: 0.95, eyeSquintLeft: 0.4, eyeSquintRight: 0.4 }, zone: 'eyes' },
  raise_brow: { artist: { 'Brow - Think': 1.45 }, arkit: { browOuterUpRight: 0.85, browInnerUp: 0.45 }, zone: 'brow' },
  angry_brow: { artist: { 'Brow - Anger': 1.35 }, arkit: { browDownLeft: 0.9, browDownRight: 0.9 }, zone: 'brow' },
  sad_brow: { artist: { 'Brow - Sad': 1.2 }, arkit: { browInnerUp: 0.9 }, zone: 'brow' },
  worry_brow: { artist: { 'Brow - Worry': 1.25 }, arkit: { browInnerUp: 0.75, browDownLeft: 0.25, browDownRight: 0.25 }, zone: 'brow' },
  serious_brow: { artist: { 'Brow - Serious': 1.2 }, arkit: { browDownLeft: 0.55, browDownRight: 0.55 }, zone: 'brow' },
  happy_brow: { artist: { 'Brow - Happy': 1.25 }, arkit: { browInnerUp: 0.42, browOuterUpLeft: 0.32, browOuterUpRight: 0.32 }, zone: 'brow' },
  surprise_brow: { artist: { 'Brow - Surprise': 1.35 }, arkit: { browInnerUp: 0.9, browOuterUpLeft: 0.9, browOuterUpRight: 0.9 }, zone: 'brow' },
  blush: { artist: { 'Emote - Blush': 1.0 }, arkit: { cheekSquintLeft: 0.38, cheekSquintRight: 0.38 }, zone: 'emote' },
  tears: { artist: { 'Emote - Tears': 1.0 }, arkit: {}, zone: 'emote' },
  angry_mark: { artist: { 'Emote - Angry': 1.0 }, arkit: {}, zone: 'emote' },
  sweat: { artist: { 'Emote - Sweat': 1.0 }, arkit: {}, zone: 'emote' },
};

const ARTIST_MOOD_RECIPES = {
  happy: { 'Mouth - Smile': 1.15, 'Eye - Blink Happy L': 0.24, 'Eye - Blink Happy R': 0.24, 'Brow - Happy': 0.9 },
  excited: { 'Mouth - Smile Wide': 1.25, 'Eye - Surprise': 0.55, 'Brow - Surprise': 0.75 },
  teasing: { 'Mouth - Smirk': 1.3, 'Eye - Blink Sleepy L': 0.32, 'Eye - Blink Sleepy R': 0.16, 'Brow - Think': 1.2 },
  sad: { 'Mouth - Frown 2': 1.0, 'Eye - Sad': 0.95, 'Brow - Sad': 1.05 },
  annoyed: { 'Mouth - Frown': 0.9, 'Brow - Serious': 1.0, 'Eye - Blink Sleepy L': 0.26, 'Eye - Blink Sleepy R': 0.26 },
  angry: { 'Mouth - Frown': 1.2, 'Brow - Anger': 1.25, 'Eye - Blink Sleepy L': 0.2, 'Eye - Blink Sleepy R': 0.2 },
  surprised: { 'Eye - Surprise': 1.25, 'Brow - Surprise': 1.25, Oh: 0.4 },
  shy: { 'Mouth - Smile': 0.75, 'Brow - Worry': 0.9, 'Emote - Blush': 0.8 },
  calm: { 'Mouth - Relax': 0.72, 'Brow - Happy': 0.35 },
};

export function applyFaceRecipe(recipeStr, holdMs = 5200) {
  const parts = String(recipeStr || '').toLowerCase().split(/[+,]/).map(s => s.trim()).filter(Boolean).slice(0, 6);
  const parsed = [];
  for (const tok of parts) {
    const [rawName, rawW] = tok.split(':').map(s => s.trim());
    const name = rawName.replace(/[-\s]+/g, '_');
    const w = rawW !== undefined && Number.isFinite(Number(rawW)) ? clamp(Number(rawW), 0.2, 1.6) : 1.0;
    if (name in FACE_RECIPE_PARTS) parsed.push({ name, w });
    else if (name in feel) expression(name, { explicit: true });
  }
  if (!parsed.length) return false;
  activeFaceRecipe = parsed;
  faceRecipeUntil = performance.now() + holdMs;
  faceUntil = Math.max(faceUntil, faceRecipeUntil);
  stageTel.faceActiveSet.add(`recipe:${parsed.map(p => p.name).join('+')}`);
  return true;
}

// Face
const morphTarget = new Float32Array(52), morphState = new Float32Array(52);
const mouth = { aa: 0, ih: 0, ou: 0, ee: 0, oh: 0 };
const affect = { happy: 0, sad: 0, angry: 0, surprised: 0, relaxed: 0 }, look = { tease: 0, annoy: 0, shy: 0, laugh: 0 };
// The face changes of the move that plays now, see moves/face.js.
let faces = null, looks = { list: null, url: '' }, preset = 'neutral';
const covers = n => /^(mouth|jaw|tongue)/.test(n) ? 'mouth' : /^brow/.test(n) ? 'brow' : 'eyes', PART_52 = ARKIT_52.map(covers);
let emotion = 'neutral', faceUntil = 0, viseme = '', weight = 0, faceAt = -1e9, eyeClose = 0;
const feel = {
  happy: { happy: .8 }, excited: { happy: 1, surprised: .3 }, teasing: { tease: 1 }, sad: { sad: .9 }, annoyed: { annoy: 1 },
  surprised: { surprised: .9 }, shy: { shy: 1 }, angry: { angry: .9 }, calm: { relaxed: .6 }, relaxed: { relaxed: .6 },
};
const presets = { happy: 'happy', excited: 'happy', teasing: 'playful', sad: 'sad', annoyed: 'angry', angry: 'angry', surprised: 'surprised', shy: 'shy', calm: 'relaxed' };
const ARTICULATORY_CHANNELS = new Set([
  'jawForward', 'jawLeft', 'jawRight', 'jawOpen',
  'mouthClose', 'mouthFunnel', 'mouthPucker', 'mouthLeft', 'mouthRight',
  'mouthStretchLeft', 'mouthStretchRight', 'mouthRollLower', 'mouthRollUpper',
  'mouthShrugLower', 'mouthShrugUpper', 'mouthPressLeft', 'mouthPressRight',
  'mouthLowerDownLeft', 'mouthLowerDownRight', 'mouthUpperUpLeft', 'mouthUpperUpRight',
]);
const PROSODY_WEIGHTS = {
  browInnerUp: 0.50, browOuterUpLeft: 0.46, browOuterUpRight: 0.46,
  browDownLeft: 0.34, browDownRight: 0.34,
  cheekSquintLeft: 0.45, cheekSquintRight: 0.45, cheekPuff: 0.40,
  noseSneerLeft: 0.26, noseSneerRight: 0.26,
  eyeWideLeft: 0.32, eyeWideRight: 0.32, eyeSquintLeft: 0.36, eyeSquintRight: 0.36,
  mouthSmileLeft: 0.36, mouthSmileRight: 0.36, mouthDimpleLeft: 0.40, mouthDimpleRight: 0.40,
  mouthFrownLeft: 0.25, mouthFrownRight: 0.25,
};
// 0 = owned by blink/gaze generators, 0.25..0.50 = live vocal prosody, 1.0 = speech articulation
const NEURO_SCALE = Float32Array.from(ARKIT_52, n => ARTICULATORY_CHANNELS.has(n) ? 1.0 : (PROSODY_WEIGHTS[n] ?? 0.0));
const morphSprings = Array.from({ length: 52 }, () => ({ x: 0, v: 0 }));
const affectSpring = { happy: { x: 0, v: 0 }, sad: { x: 0, v: 0 }, angry: { x: 0, v: 0 }, surprised: { x: 0, v: 0 }, relaxed: { x: 0, v: 0 } };
const lookSpring = { tease: { x: 0, v: 0 }, annoy: { x: 0, v: 0 }, shy: { x: 0, v: 0 }, laugh: { x: 0, v: 0 } };
const VRM_PRESET_CLEAR = ['happy', 'gentle_smile', 'playful', 'angry', 'sad', 'surprised', 'relaxed', 'aa', 'ou', 'blink', 'blinkLeft', 'blinkRight'];
let liveEnvelope = 0, lastExprChangeAt = 0, faceClock = 0, prevBlinkHigh = false;

function clearVrmPresetsForArkit() {
  if (bindings.size < 24 || !vrm?.expressionManager) return;
  for (const k of VRM_PRESET_CLEAR) vrm.expressionManager.setValue(k, 0);
}

function expression(name, opts = {}) {
  const next = String(name || 'neutral').toLowerCase();
  const now = performance.now();
  if (!opts.explicit && next !== emotion && emotion !== 'neutral' && now - lastExprChangeAt < 450) {
    return;
  }
  if (next !== emotion) lastExprChangeAt = now;
  emotion = next;
  faceUntil = now + 4800;
  if (vrm && bindings.size < 24) vrmEngine.setExpression(preset = presets[emotion] ?? 'neutral');
}
function moveFace(dt) {
  const now = performance.now();
  faceClock += Math.min(dt, 0.05);
  const lingering = !speaking && now > faceUntil;
  if (activeFaceRecipe && now > faceRecipeUntil) activeFaceRecipe = null;
  const goal = feel[emotion] ?? {};
  const moodScale = lingering ? 0.55 : 1.0;
  for (const k in affect) affect[k] = glide(affectSpring[k], (goal[k] ?? 0) * moodScale, 8.0, dt);
  for (const k in look) look[k] = glide(lookSpring[k], k === 'laugh' ? (head.laugh > 0 ? 1 : 0) : ((goal[k] ?? 0) * moodScale), 8.0, dt);

  const faceAge = now - faceAt;
  const liveTarget = speaking && faceAge < 480 ? (faceAge < 300 ? 1 : 1 - (faceAge - 300) / 180) : 0;
  liveEnvelope = damp(liveEnvelope, liveTarget, liveTarget > liveEnvelope ? 22 : 9, dt);

  const player = vrmEngine.motionPipeline.universalMotion;
  faces?.update(dt, looks?.list ?? null, player.getLastUrl() === (looks?.url ?? '') ? player.getPlayback()?.time ?? null : null, speaking, bindings.size >= 24);
  let neuroProsodyMax = 0;
  for (let i = 0; i < 52; i++) {
    const scale = NEURO_SCALE[i];
    if (scale === 0) {
      morphState[i] = 0;
      continue;
    }
    const tgt = morphTarget[i] * scale * liveEnvelope;
    if (scale < 0.8) {
      morphState[i] = glide(morphSprings[i], tgt, 6.8, dt);
      if (morphState[i] > neuroProsodyMax) neuroProsodyMax = morphState[i];
    } else {
      morphState[i] = damp(morphState[i], tgt, tgt > morphState[i] ? 22 : 14, dt);
    }
  }
  stageTel.neuroProsodyMax = Math.max(stageTel.neuroProsodyMax, neuroProsodyMax);
  for (const k in mouth) {
    const tgt = viseme === k ? weight * liveEnvelope : 0;
    mouth[k] = damp(mouth[k], tgt, tgt > mouth[k] ? 22 : 13, dt);
  }
  if (bindings.size < 24) {
    for (const k in mouth) vrm.expressionManager?.setValue(k, mouth[k]);
    // One mood shape moves this whole face, so it makes room while a move shows a face of its own, and goes when the mood is over.
    const wanted = Math.max(faces.over.mouth, faces.over.eyes) > .3 ? 'neutral' : presets[emotion] ?? 'neutral';
    if (wanted !== preset) vrmEngine.setExpression(preset = wanted);
    return;
  }
  {
    const rawBlink = clamp(vrmEngine.gazeController?.currentBlink ?? 0, 0, 1);
    const blinkHigh = rawBlink > 0.55;
    if (blinkHigh && !prevBlinkHigh) stageTel.blinkCount++;
    prevBlinkHigh = blinkHigh;
    eyeClose = rawBlink;

    const m = name => morphState[ARKIT_IDX[name]];
    const rawJaw = Math.max(m('jawOpen') * 1.25, weight * liveEnvelope * .85) * (1 - m('mouthClose') * .65);
    const openDuck = clamp(1 - .38 * clamp(rawJaw, 0, 1), 0, 1);
    const blinkDuck = clamp(1 - eyeClose, 0, 1);
    const { tease, annoy, shy, laugh } = look;
    const faceOv = vrchatFaceOverride;

    const add = new Float32Array(52);
    const bump = (n, v) => {
      const idx = ARKIT_IDX[n];
      if (idx !== undefined) add[idx] = Math.max(add[idx], clamp(v, 0, 1));
    };

    // Heuristic vowel fallback when NeuroSync morphs are inactive
    bump('jawOpen', Math.max(mouth.aa * .75, mouth.oh * .55, mouth.ee * .4, mouth.ih * .32, mouth.ou * .28));
    bump('mouthFunnel', mouth.oh * .8);
    bump('mouthPucker', mouth.ou * .85);
    bump('mouthStretchLeft', Math.max(mouth.ih * .65, mouth.ee * .45));
    bump('mouthStretchRight', Math.max(mouth.ih * .65, mouth.ee * .45));

    // The words are safe; from here on it is her mood.
    const said = add.slice();
    add.fill(0);

    // Subtle organic idle micro-life so her resting/listening face never looks frozen.
    const micro = 0.5 + 0.5 * Math.sin(faceClock * 0.9);
    const microBrow = 0.05 + 0.05 * Math.sin(faceClock * 0.62 + 1.1);
    bump('browInnerUp', microBrow);
    bump('mouthSmileLeft', 0.06 + 0.05 * micro * openDuck);
    bump('mouthSmileRight', 0.06 + 0.05 * micro * openDuck);

    if (affect.relaxed > .03) {
      bump('mouthSmileLeft', affect.relaxed * .24 * openDuck);
      bump('mouthSmileRight', affect.relaxed * .24 * openDuck);
      bump('eyeSquintLeft', affect.relaxed * .16 * blinkDuck);
      bump('eyeSquintRight', affect.relaxed * .16 * blinkDuck);
      bump('browInnerUp', affect.relaxed * .10);
    }
    if (affect.happy > .03 || laugh > .01) {
      const h = Math.max(affect.happy, .9 * laugh);
      bump('mouthSmileLeft', h * .82 * openDuck);
      bump('mouthSmileRight', h * .82 * openDuck);
      bump('cheekSquintLeft', h * .58 * blinkDuck);
      bump('cheekSquintRight', h * .58 * blinkDuck);
      bump('browInnerUp', h * .30);
    }
    if (tease > .01) {
      bump('mouthSmileLeft', .72 * tease * openDuck);
      bump('mouthSmileRight', .30 * tease * openDuck);
      bump('eyeSquintLeft', .40 * tease * blinkDuck);
      bump('browOuterUpRight', .48 * tease);
    }
    if (affect.sad > .03) {
      bump('browInnerUp', affect.sad * .78);
      bump('mouthFrownLeft', affect.sad * .62 * openDuck);
      bump('mouthFrownRight', affect.sad * .62 * openDuck);
    }
    if (affect.angry > .03 || annoy > .01) {
      const a = Math.max(affect.angry, .7 * annoy);
      bump('browDownLeft', a * .76);
      bump('browDownRight', a * .76);
      bump('eyeSquintLeft', a * .38 * blinkDuck);
      bump('eyeSquintRight', a * .38 * blinkDuck);
      bump('mouthFrownLeft', a * .44 * openDuck);
      bump('mouthFrownRight', a * .44 * openDuck);
    }
    if (affect.surprised > .03) {
      bump('eyeWideLeft', affect.surprised * .68 * blinkDuck);
      bump('eyeWideRight', affect.surprised * .68 * blinkDuck);
      bump('browInnerUp', affect.surprised * .68);
      bump('browOuterUpLeft', affect.surprised * .68);
      bump('browOuterUpRight', affect.surprised * .68);
      bump('jawOpen', affect.surprised * .28);
    }
    if (shy > .01) {
      bump('mouthSmileLeft', .48 * shy * openDuck);
      bump('mouthSmileRight', .48 * shy * openDuck);
      bump('browInnerUp', .46 * shy);
      bump('cheekSquintLeft', .28 * shy * blinkDuck);
      bump('cheekSquintRight', .28 * shy * blinkDuck);
    }

    // The face of a move takes the place of her mood, part by part.
    for (let i = 0; i < 52; i++) add[i] *= 1 - Math.max(faces.over[PART_52[i]], PART_52[i] === 'eyes' ? .6 * faces.over.mouth : 0);

    // VRChat hand-gesture face override (from VRChat tab)
    if (faceOv === 'fist') { bump('mouthSmileLeft', .72 * openDuck); bump('eyeSquintLeft', .5); }
    else if (faceOv === 'open') { bump('mouthSmileLeft', .9 * openDuck); bump('mouthSmileRight', .9 * openDuck); bump('cheekSquintLeft', .6); bump('cheekSquintRight', .6); }
    else if (faceOv === 'point') { bump('eyeWideLeft', .9); bump('eyeWideRight', .9); bump('browInnerUp', .8); bump('jawOpen', .35); }
    else if (faceOv === 'peace') { bump('eyeBlinkLeft', .95); bump('mouthSmileLeft', .65 * openDuck); bump('mouthSmileRight', .65 * openDuck); }
    else if (faceOv === 'rock') { bump('browDownLeft', .9); bump('browDownRight', .9); bump('mouthFrownLeft', .65 * openDuck); bump('mouthFrownRight', .65 * openDuck); }
    else if (faceOv === 'gun') { bump('browInnerUp', .85); bump('mouthFrownLeft', .72 * openDuck); bump('mouthFrownRight', .72 * openDuck); }
    else if (faceOv === 'thumbs_up') { bump('mouthSmileLeft', .95 * openDuck); bump('mouthSmileRight', .95 * openDuck); bump('jawOpen', .18); bump('cheekSquintLeft', .55 * blinkDuck); bump('cheekSquintRight', .55 * blinkDuck); }

    const moveOv = Math.max(faces.over.mouth, faces.over.eyes, faces.over.brow);
    if (moveOv > stageTel.faceMoveOverride) stageTel.faceMoveOverride = moveOv;

    // Layer composable custom/built-in facial recipe tokens on top of base mood.
    const recipeArtist = {};
    if (activeFaceRecipe) {
      for (const { name, w } of activeFaceRecipe) {
        const spec = FACE_RECIPE_PARTS[name];
        if (!spec) continue;
        for (const [k, v] of Object.entries(spec.arkit)) bump(k, v * w * (spec.zone === 'mouth' ? openDuck : 1));
        for (const [k, v] of Object.entries(spec.artist)) {
          if (ARKIT_IDX[k] !== undefined) bump(k, v * w * (spec.zone === 'mouth' ? openDuck : 1));
          else recipeArtist[k] = Math.max(recipeArtist[k] ?? 0, v * w);
        }
      }
    }

    // Drive Sky/Nillie hand-sculpted artist morphs directly alongside ARKit-52 via the canonical eyelid arbiter.
    const hasArtistRig = extraMorphSprings.has('Mouth - Smirk');
    const artistGoal = {};
    if (hasArtistRig) {
      const baseMood = ARTIST_MOOD_RECIPES[emotion];
      if (baseMood) {
        for (const [k, v] of Object.entries(baseMood)) {
          artistGoal[k] = Math.max(artistGoal[k] ?? 0, v * moodScale);
        }
      }
      for (const [k, v] of Object.entries(recipeArtist)) {
        artistGoal[k] = Math.max(artistGoal[k] ?? 0, v);
      }
    }
    const rawEyeBlinkL = Math.max(add[ARKIT_IDX.eyeBlinkLeft], (faces.standard.eyeBlinkLeft ?? 0) * .8, rawBlink * (1 - .8 * faces.over.eyes));
    const rawEyeBlinkR = Math.max(add[ARKIT_IDX.eyeBlinkRight], (faces.standard.eyeBlinkRight ?? 0) * .8, rawBlink * (1 - .8 * faces.over.eyes));
    const rawWideL = Math.max(add[ARKIT_IDX.eyeWideLeft], (faces.standard.eyeWideLeft ?? 0) * .8, artistGoal['Eye - Surprise'] ?? 0);
    const rawWideR = Math.max(add[ARKIT_IDX.eyeWideRight], (faces.standard.eyeWideRight ?? 0) * .8, artistGoal['Eye - Surprise'] ?? 0);
    const lids = arbitrateCanonicalEyelids({
      blinkL: rawEyeBlinkL,
      blinkR: rawEyeBlinkR,
      happyArchL: artistGoal['Eye - Blink Happy L'] ?? 0,
      happyArchR: artistGoal['Eye - Blink Happy R'] ?? 0,
      sleepyL: artistGoal['Eye - Blink Sleepy L'] ?? 0,
      sleepyR: artistGoal['Eye - Blink Sleepy R'] ?? 0,
      wideL: rawWideL,
      wideR: rawWideR,
      hasArtistRig,
    });
    if (hasArtistRig) {
      artistGoal['Eye - Blink L'] = lids.artistBlinkL;
      artistGoal['Eye - Blink R'] = lids.artistBlinkR;
      artistGoal['Eye - Blink Happy L'] = lids.artistHappyL;
      artistGoal['Eye - Blink Happy R'] = lids.artistHappyR;
      artistGoal['Eye - Blink Sleepy L'] = lids.artistSleepyL;
      artistGoal['Eye - Blink Sleepy R'] = lids.artistSleepyR;
      artistGoal['Eye - Surprise'] = lids.artistSurprise;
      for (const [name, sp] of extraMorphSprings) {
        const list = meshMorphs.get(name);
        if (!list) continue;
        let g = artistGoal[name] ?? 0;
        if (/^Mouth\s-|^Oh$/i.test(name)) g *= openDuck;
        const val = clamp(glide(sp, g, /Blink/i.test(name) ? 24 : 11, Math.min(dt, 0.05)), 0, 1.6);
        if (val > 0.04) stageTel.faceActiveSet.add(name);
        for (const { influences, index } of list) influences[index] = val;
      }
    }

    let smileMax = 0, browMax = 0;
    for (let i = 0; i < 52; i++) {
      const n = ARKIT_52[i];
      let val;
      if (n === 'eyeBlinkLeft') val = lids.arkitBlinkL;
      else if (n === 'eyeBlinkRight') val = lids.arkitBlinkR;
      else if (n === 'eyeWideLeft') val = lids.arkitWideL;
      else if (n === 'eyeWideRight') val = lids.arkitWideR;
      else val = Math.max(morphState[i], said[i], add[i], (faces.standard[n] ?? 0) * .8);
      val = clamp(val, 0, 1);
      if (val >= 0.05) stageTel.faceActiveSet.add(n);
      if (n === 'mouthSmileLeft' || n === 'mouthSmileRight') smileMax = Math.max(smileMax, val);
      if (PART_52[i] === 'brow') browMax = Math.max(browMax, val);
      const setter = bindings.get(n);
      if (setter) setter(val);
    }
    if (smileMax > stageTel.smileMax) stageTel.smileMax = smileMax;
    if (browMax > stageTel.browSpan) stageTel.browSpan = browMax;
  }
}

// Gestures and scripted mocap emotes. Head moves go on top of whatever the body does; the rest play full MOTION_CATALOG clips.
const CATALOG_BY_LOWER = new Map(Object.keys(MOTION_CATALOG).map(id => [id.toLowerCase(), id]));
const clips = {
  wave: ['singleHandWave', 'waving'], big_wave: ['waving'],
  present: ['detailNarrate', 'gentleEncourage'], narrate: ['detailNarrate'], encourage: ['gentleEncourage'],
  point: ['explainPoint'], think: ['fistThinking', 'thinking'],
  bow: ['bowSalute'], salute: ['bowSalute'],
  victory: ['cheerUp'], cheer: ['cheerUp', 'joyfulJump'], jump: ['joyfulJump'],
  dance: ['rumbaDance', 'bellyDanceWave', 'bellyDance'],
  rumba: ['rumbaDance'], belly_dance: ['bellyDanceWave', 'bellyDance'], model_pose: ['modelPose'],
  stretch: ['relaxStretch'], slump: ['sleepyNod'], sleepy: ['sleepyNod'], sway: ['swayIdle'], walk: ['casualWalk'],
  hug: ['handHeart'], heart: ['handHeart'],
  paws: ['catPaws', 'puppyPaws'], cat_paws: ['catPaws'], puppy_paws: ['puppyPaws'], cute_fists: ['fistCute'],
  dimple: ['pokeDimple'], fidget: ['pokeFingers'],
  pout: ['poutHum'], shh: ['shhLean'], impatient: ['impatientWait'], tantrum: ['angryJump'],
  showcase: ['showFullBody'], look_around: ['gazeObserve'], frame: ['fingerObserve'],
  check_time: ['checkTime'], airplane: ['airplaneGlide'], struggle: ['liftedStruggle'],
};
const CLIP_LOOKS = {
  shhLean: [{ t: .3, w: ['smirk', 'brow'], s: .85 }, { t: 4.1, w: ['wink', 'smile'], s: 1 }, { t: 5.1, w: ['smile'], s: .8 }],
  pokeDimple: [{ t: .55, w: ['wink', 'grin'], s: 1 }, { t: 1.45, w: ['grin'], s: .85 }],
  poutHum: [{ t: .2, w: ['pout', 'mad', 'away'], s: .95 }, { t: 2.2, w: ['pout', 'soft'], s: .7 }],
  catPaws: [{ t: .25, w: ['grin', 'wide'], s: .9 }, { t: 1.6, w: ['wink', 'grin'], s: .95 }],
  puppyPaws: [{ t: .25, w: ['grin', 'wide'], s: .9 }],
  fistCute: [{ t: .25, w: ['smile', 'wink'], s: .85 }, { t: 1.4, w: ['grin'], s: .85 }],
  handHeart: [{ t: .35, w: ['smile', 'soft'], s: .95 }, { t: 1.8, w: ['wink', 'smile'], s: .95 }],
  joyfulJump: [{ t: .2, w: ['grin', 'wide'], s: 1 }, { t: 1.9, w: ['grin', 'shut'], s: .9 }],
  cheerUp: [{ t: .2, w: ['grin', 'wide'], s: .95 }],
  angryJump: [{ t: .2, w: ['mad', 'pout'], s: .95 }],
  impatientWait: [{ t: .25, w: ['frown', 'half', 'brow'], s: .85 }],
  pokeFingers: [{ t: .2, w: ['soft', 'down', 'away'], s: .85 }],
  sleepyNod: [{ t: .7, w: ['shut', 'soft'], s: .95 }, { t: 2.5, w: ['wide', 'gasp'], s: .75 }, { t: 3.1, w: ['smile'], s: .7 }],
};
const UPPER_BODY_COMPAT_CLIPS = new Set([
  'singleHandWave', 'waving', 'detailNarrate', 'gentleEncourage', 'explainPoint',
  'fistThinking', 'thinking', 'bowSalute', 'cheerUp', 'relaxStretch', 'sleepyNod',
  'swayIdle', 'handHeart', 'catPaws', 'puppyPaws', 'fistCute', 'pokeDimple',
  'pokeFingers', 'poutHum', 'shhLean', 'impatientWait', 'gazeObserve',
  'fingerObserve', 'checkTime',
]);
const EMOTE_CONTACTS = {
  pokeDimple: [{ start: 0.35, end: 1.75, goal: { rh: 'cheek', rf: 'point' }, weight: 0.74 }],
  shhLean: [{ start: 0.45, end: 5.00, goal: { rh: 'lips', rf: 'point' }, weight: 0.78 }],
  fistThinking: [{ start: 0.35, end: 10.0, goal: { rh: 'chin', rf: 'fist' }, weight: 0.68 }],
  thinking: [{ start: 0.35, end: 10.0, goal: { rh: 'chin', rf: 'soft' }, weight: 0.65 }],
  catPaws: [{ start: 0.20, end: 2.35, goal: { lh: 'paws', rh: 'paws', lf: 'fist', rf: 'fist' }, weight: 0.54 }],
  puppyPaws: [{ start: 0.20, end: 2.35, goal: { lh: 'paws', rh: 'paws', lf: 'soft', rf: 'soft' }, weight: 0.52 }],
  fistCute: [{ start: 0.20, end: 2.20, goal: { lh: 'paws', rh: 'paws', lf: 'fist', rf: 'fist' }, weight: 0.50 }],
};
function isSeatedOrUprightGogo(poseId) {
  return Boolean(poseId) && !/^gogo_(lay|prone|all_fours|float$)/.test(poseId);
}
function clearGogoPoseRemote() {
  fetch('/avatar/stage', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify({ set: { gogo_pose: 'none' } }),
  }).catch(() => {});
}
const FILLER_CLIPS = new Set(['think', 'nod']);
const BACKEND_GESTURES = new Set([
  'present', 'dismiss', 'wave', 'big_wave', 'nod', 'shake', 'shrug', 'bow', 'salute', 'point',
  'laugh', 'think', 'sigh', 'scoff', 'gasp', 'stretch', 'laugh_hard', 'victory', 'cheer', 'slump',
  'dance', 'heart', 'hug', 'paws', 'cat_paws', 'puppy_paws', 'cute_fists', 'dimple', 'fidget',
  'pout', 'shh', 'look_around', 'frame', 'impatient', 'jump', 'tantrum', 'showcase', 'model_pose',
  'rumba', 'belly_dance', 'check_time', 'airplane', 'encourage', 'narrate', 'struggle',
]);
const head = { nod: 0, shake: 0, laugh: 0, shrug: 0, sigh: 0, scoff: 0, gasp: 0 };
const span = { nod: 1.35, shake: 1.5, laugh: 2.15, shrug: 1.85, sigh: 1.95, scoff: 1.25, gasp: 1.15 };
const alias = {
  laugh_hard: 'laugh', dismiss: 'shake',
  hand_heart: 'heart', handheart: 'heart', joyful_jump: 'jump', happy_jump: 'jump', hop: 'jump',
  catpaws: 'cat_paws', puppypaws: 'puppy_paws', cute: 'cat_paws', fist_cute: 'cute_fists',
  poke_cheek: 'dimple', poke_dimple: 'dimple', poke_fingers: 'fidget', shy_fidget: 'fidget', shy: 'fidget',
  pout_hum: 'pout', sulk: 'pout', shush: 'shh', shh_lean: 'shh', quiet: 'shh',
  impatient_wait: 'impatient', tap_foot: 'impatient', wait: 'impatient',
  angry_jump: 'tantrum', stomp: 'tantrum',
  show_off: 'showcase', show_full_body: 'showcase', full_body: 'showcase', outfit: 'showcase',
  twirl: 'showcase', spin: 'showcase', turn_around: 'showcase',
  groove: 'dance', boogie: 'dance', shimmy: 'dance', vibe: 'dance', bop: 'dance', bounce: 'dance', twerk: 'dance',
  salsa: 'rumba', latin: 'rumba', body_roll: 'belly_dance', hip_roll: 'belly_dance', whine: 'belly_dance',
  belly_wave: 'belly_dance', bellydance: 'belly_dance',
  pose: 'model_pose', catwalk: 'model_pose', curtsy: 'bow', flex: 'victory',
  wink: 'dimple', smirk: 'shh', kiss: 'heart', blow_kiss: 'heart',
  observe: 'look_around', gaze_observe: 'look_around', finger_observe: 'frame',
  watch: 'check_time', time: 'check_time', glide: 'airplane', airplane_glide: 'airplane',
  gentle_encourage: 'encourage', lifted_struggle: 'struggle', flail: 'struggle',
};
const HEAD_COOLDOWN_MS = 2800, CLIP_HOLD_MS = 3400, CLIP_COOLDOWN_MS = 9500, AUTO_MOVE_REST_MS = 10500, MOVE_TIME_SCALE = 1.0, CLIP_TIME_SCALE = 1.0;
let buildingMoveUntil = 0;
let headUntil = 0, nextAutoClipAt = 0, nextAutoMoveAt = 0;
let lastPlayedKey = '', lastPlayedAt = 0;
const explicitReplyCues = new Map();
let hasExplicitReplyEmote = false;
const replyTimers = [];
function addExplicitCue(name) {
  explicitReplyCues.set(name, (explicitReplyCues.get(name) ?? 0) + 1);
}
function takeExplicitCue(name) {
  const n = explicitReplyCues.get(name) ?? 0;
  if (n <= 0) return false;
  if (n === 1) explicitReplyCues.delete(name);
  else explicitReplyCues.set(name, n - 1);
  return true;
}
function clearReplyCues() {
  explicitReplyCues.clear();
  hasExplicitReplyEmote = false;
  while (replyTimers.length) clearTimeout(replyTimers.pop());
}
function lookupClipIds(name) {
  const key = alias[name] ?? name;
  if (clips[key]) return { key, list: clips[key] };
  const direct = CATALOG_BY_LOWER.get(name) ?? CATALOG_BY_LOWER.get(name.replace(/_/g, ''));
  if (direct) return { key: name, list: [direct] };
  return null;
}
let activeClipId = '', activeMoveName = '';
function playScriptedClip(clipId, label) {
  const now = performance.now();
  gestureUntil = now + CLIP_HOLD_MS;
  lastPlayedKey = label;
  lastPlayedAt = now;
  activeClipId = clipId;
  activeMoveName = '';
  stageTel.gesturesInWindow.add(label);
  const catItem = MOTION_CATALOG[clipId];
  const catUrl = catItem?.url ?? '';
  looks = CLIP_LOOKS[clipId] ? { list: CLIP_LOOKS[clipId], url: catUrl } : { list: null, url: '' };
  if (CLIP_LOOKS[clipId]) faceUntil = now + 4500;
  const contacts = EMOTE_CONTACTS[clipId] ?? null;

  const useSeatedOverlay = Boolean(activeGogoPose)
    && isSeatedOrUprightGogo(activeGogoPose)
    && (UPPER_BODY_COMPAT_CLIPS.has(clipId) || gogoStationary);
  if (useSeatedOverlay && vrmEngine.currentVRM && catItem && vrmEngine.mannequin?.playUpperBodyClip) {
    vrmEngine.mannequin?.clear?.(0.2);
    const vrmNow = vrmEngine.currentVRM;
    vrmEngine.motionPipeline.universalMotion.parseToClip(catItem.url, vrmNow, catItem)
      .then(clip => {
        if (!activeGogoPose || vrmEngine.currentVRM !== vrmNow) return;
        const { duration } = vrmEngine.mannequin.playUpperBodyClip(vrmNow, clip, {
          fadeDuration: 0.38,
          timeScale: CLIP_TIME_SCALE,
          contacts,
        });
        const wallMs = Math.max(2000, ((duration || 3.4) - .45) * 1000);
        gestureUntil = performance.now() + wallMs;
        if (comboQueue.length > 0 && !comboTimer) comboTimer = setTimeout(runNextComboStep, Math.max(400, wallMs - 450));
      })
      .catch(e => {
        console.warn('emote overlay', label, clipId, e);
        if (comboQueue.length > 0 && !comboTimer) comboTimer = setTimeout(runNextComboStep, 300);
      });
    return;
  }

  vrmEngine.mannequin?.stopUpperBodyClip?.(0.2);
  vrmEngine.mannequin?.clear?.(0.25);
  vrmEngine.mannequin?.setEmoteContacts?.(contacts, CLIP_TIME_SCALE);
  vrmEngine.playMotion(clipId, { loop: false, fadeDuration: .8, timeScale: CLIP_TIME_SCALE })
    .then(({ duration }) => {
      const wallMs = Math.max(2000, ((duration || 3.4) / CLIP_TIME_SCALE - .45) * 1000);
      gestureUntil = performance.now() + wallMs;
      if (comboQueue.length > 0 && !comboTimer) comboTimer = setTimeout(runNextComboStep, Math.max(400, wallMs - 450));
    })
    .catch(e => {
      console.warn('emote', label, clipId, e);
      if (comboQueue.length > 0 && !comboTimer) comboTimer = setTimeout(runNextComboStep, 300);
    });
}
const comboQueue = [];
let comboTimer = 0;
function clearCombo() {
  clearTimeout(comboTimer);
  comboTimer = 0;
  comboQueue.length = 0;
}
function runNextComboStep() {
  clearTimeout(comboTimer);
  comboTimer = 0;
  const next = comboQueue.shift();
  if (!next) return;
  if (next.kind === 'learned') return perform(next.move, { fromCombo: true, auto: next.auto });
  if (next.kind === 'head') {
    headUntil = performance.now() + HEAD_COOLDOWN_MS;
    if (head[next.name] <= span[next.name] * 0.15) head[next.name] = span[next.name];
    if (next.name === 'laugh') faceUntil = performance.now() + 2400;
    if (comboQueue.length > 0) comboTimer = setTimeout(runNextComboStep, Math.round(span[next.name] * 850));
    return;
  }
  playScriptedClip(next.clipId, next.name);
}
function resolveComboStep(raw, auto) {
  const clean = String(raw || '').trim().toLowerCase();
  const name = alias[clean] ?? clean;
  if (learned.has(clean)) return { kind: 'learned', move: learned.get(clean), auto };
  if (learned.has(name)) return { kind: 'learned', move: learned.get(name), auto };
  const found = lookupClipIds(clean) ?? lookupClipIds(name);
  if (found) return { kind: 'clip', name: found.key, clipId: found.list[Math.floor(Math.random() * found.list.length)] };
  if (name in head) return { kind: 'head', name };
  return null;
}
function performCombo(parts, opts = {}) {
  const isAuto = Boolean(opts.auto);
  const now = performance.now();
  const clipBusy = now < Math.max(ownUntil, gestureUntil)
    || Boolean(!activeGogoPose && vrmEngine.motionPipeline?.universalMotion?.isActive?.())
    || Boolean(vrmEngine.mannequin?.isUpperBodyClipActive?.());
  if (isAuto && ((activeGogoPose && !isSeatedOrUprightGogo(activeGogoPose)) || clipBusy || comboQueue.length > 0 || hasExplicitReplyEmote || now < buildingMoveUntil)) return;
  const steps = parts.slice(0, 4).map(p => resolveComboStep(p, isAuto)).filter(Boolean);
  if (!steps.length) return;
  if (!isAuto) clearCombo();
  for (const step of steps) {
    if (comboQueue.length < 4) comboQueue.push(step);
  }
  const wait = Math.max(ownUntil, gestureUntil) - 450 - now;
  if (wait <= 0) runNextComboStep();
  else if (!comboTimer) comboTimer = setTimeout(runNextComboStep, wait);
}
function scheduleExplicitFromReply(lines, cues = []) {
  clearReplyCues();
  const alreadySpokenMs = speaking && spokeSince > 0 ? Math.max(0, performance.now() - spokeSince) : 0;
  const parseCueText = (rawText, rawDelayMs = 0) => {
    const netDelayMs = rawDelayMs - alreadySpokenMs;
    const skipLateLocal = alreadySpokenMs > 400 && netDelayMs < -350;
    const delayMs = Math.max(0, netDelayMs);
    const inner = String(rawText || '').trim().replace(/^\{|\}$/g, '').trim().toLowerCase();
    if (!inner || inner === 'pause' || inner === 'beat') return;
    let rawCue = '';
    if (inner.includes(':')) {
      const [k, v] = inner.split(':', 2).map(s => s.trim());
      if (k === 'move') {
        hasExplicitReplyEmote = true;
        return;
      }
      if (k === 'face' || k === 'emotion') {
        if (!skipLateLocal) replyTimers.push(setTimeout(() => applyFaceRecipe(v, 5200), delayMs));
        return;
      }
      if (k === 'mannequin' || k === 'pose') {
        if (!skipLateLocal) replyTimers.push(setTimeout(() => {
          if (v === 'clear' || v === 'rest') vrmEngine.mannequin?.clear?.(0.35);
          else vrmEngine.mannequin?.setTarget?.({ rh: v, rf: 'soft' }, 4.0);
        }, delayMs));
        return;
      }
      if (k === 'gesture' || k === 'emote') rawCue = v;
      else return;
    } else {
      rawCue = inner;
    }
    if (!rawCue) return;
    const parts = rawCue.split(/\s*(?:\+|->|,)\s*/).map(s => s.trim()).filter(Boolean).slice(0, 4);
    if (!parts.length || !parts.every(p => resolveComboStep(p, false))) return;
    hasExplicitReplyEmote = true;
    const isBackendScheduled = p => {
      const mapped = alias[p] ?? p;
      return BACKEND_GESTURES.has(p) || BACKEND_GESTURES.has(mapped) || learned.has(p) || learned.has(mapped);
    };
    const backendParts = parts.filter(isBackendScheduled);
    const localOnlyParts = parts.filter(p => !isBackendScheduled(p));
    for (const p of backendParts) {
      addExplicitCue(p);
      const mapped = alias[p] ?? p;
      if (mapped !== p) addExplicitCue(mapped);
    }
    if (localOnlyParts.length && !skipLateLocal) {
      const localCue = localOnlyParts.join(' + ');
      replyTimers.push(setTimeout(() => gesture(localCue, 0, { auto: false }), delayMs));
    }
  };
  for (const cue of (cues ?? [])) parseCueText(cue, 0);
  let spokenChars = 0;
  for (const ln of (lines ?? [])) {
    const text = String(ln?.text ?? '');
    let rest = text;
    while (rest.length) {
      const m = rest.match(/[\{<\[]([^\}\>\]]*)[\}>\] ]?/);
      const pos = m?.index ?? -1;
      if (pos < 0) {
        spokenChars += rest.replace(/\s+/g, '').length;
        break;
      }
      spokenChars += rest.slice(0, pos).replace(/\s+/g, '').length;
      const open = rest[pos];
      const close = open === '{' ? '}' : open === '[' ? ']' : '>';
      const end = rest.indexOf(close, pos + 1);
      if (end < 0) break;
      const inner = rest.slice(pos + 1, end).trim().toLowerCase();
      rest = rest.slice(end + 1);
      if (open !== '{' || !inner) continue;
      parseCueText(inner, Math.min(5500, Math.round(spokenChars * 52)));
    }
  }
}
function gesture(raw, tries = 0, opts = {}) {
  const parts = String(raw || '').toLowerCase().split(/\s*(?:\+|->|,)\s*/).map(s => s.trim()).filter(Boolean).slice(0, 4);
  if (!parts.length) return;
  if (parts.length > 1) {
    const wait = line && !line.moving ? 250 : line ? Math.max(0, line.moving + 350 - performance.now()) : 0;
    if (wait > 0 && tries < 12) return void setTimeout(() => gesture(raw, tries + 1, opts), wait);
    return performCombo(parts, opts);
  }
  const clean = parts[0];
  const name = alias[clean] ?? clean;
  const now = performance.now();
  if (name in head) {
    if (opts.auto && now < headUntil) return;
    headUntil = now + HEAD_COOLDOWN_MS;
    if (head[name] <= span[name] * 0.15) head[name] = span[name];
    stageTel.gesturesInWindow.add(name);
    if (name === 'laugh') faceUntil = now + 2200;
    return;
  }
  const own = learned.get(clean) ?? learned.get(name);
  const found = own ? null : (lookupClipIds(clean) ?? lookupClipIds(name));
  // A new line clears the clip that is playing, so a gesture on its first words waits for the body to start.
  const wait = line && !line.moving ? 250 : line ? Math.max(0, line.moving + 350 - performance.now()) : 0;
  if ((found || own) && wait > 0 && tries < 12) return void setTimeout(() => gesture(raw, tries + 1, opts), wait);
  if (own) return perform(own, { auto: Boolean(opts.auto) && Boolean(own.auto) });
  if (!found) return;
  const pickedClipId = activeGogoPose
    ? (found.list.find(id => UPPER_BODY_COMPAT_CLIPS.has(id)) ?? found.list[0])
    : found.list[Math.floor(Math.random() * found.list.length)];
  if (activeGogoPose) {
    const canOverlay = isSeatedOrUprightGogo(activeGogoPose) && (UPPER_BODY_COMPAT_CLIPS.has(pickedClipId) || gogoStationary);
    if (!canOverlay) {
      if (opts.auto || gogoStationary) return;
      activeGogoPose = '';
      syncBodyTurn();
      clearGogoPoseRemote();
    }
  }
  const isAuto = Boolean(opts.auto);
  const clipBusy = now < Math.max(ownUntil, gestureUntil)
    || Boolean(!activeGogoPose && vrmEngine.motionPipeline?.universalMotion?.isActive?.())
    || Boolean(vrmEngine.mannequin?.isUpperBodyClipActive?.());
  if (found.key === lastPlayedKey && now - lastPlayedAt < 1600) return;
  if (isAuto) {
    if (clipBusy || comboQueue.length > 0 || hasExplicitReplyEmote || now < buildingMoveUntil) return;
    if (now < nextAutoClipAt) return;
    nextAutoClipAt = now + CLIP_COOLDOWN_MS;
  } else if (clipBusy) {
    if (comboQueue.length < 3) {
      comboQueue.push({ kind: 'clip', name: found.key, clipId: pickedClipId });
      if (!comboTimer) comboTimer = setTimeout(runNextComboStep, Math.max(100, Math.max(ownUntil, gestureUntil) - 450 - now));
    }
    return;
  }
  playScriptedClip(pickedClipId, found.key);
}
// Moves made from a description. Nova keeps the files; this is her list of them.
const learned = new Map();
let round = 0, ownUntil = 0, gestureUntil = 0, onStage = null;
const MOVES = '/avatar/animations/', GOGO_VER = 'v=5', fileOf = move => `${MOVES}${move.name}.vrma?v=${move.made}`;
function learn(moves) {
  learned.clear();
  for (const m of moves ?? []) learned.set(m.name, m);
  // Nearly every reply brings a new move. Files that Nova no longer has will not play again, so they
  // must not pile up here. The one that plays now goes with the next list.
  const player = vrmEngine.motionPipeline.universalMotion, keep = new Set([...learned.values()].map(fileOf));
  if (player.getLastUrl()) keep.add(player.getLastUrl());
  if (activeGogoPose) keep.add(`${MOVES}${encodeURIComponent(activeGogoPose)}.vrma?${GOGO_VER}`);
  player.release(motionAssetManager.forget(MOVES, keep));
}
async function catchUp() {
  const { moves, job } = await fetch('/avatar/moves', { cache: 'no-store' }).then(r => r.json());
  learn(moves);
  if (job?.step === 'building') await buildMove(job, vrm);
}
// GoGo Loco persistent pose state & Wholesome SPS SFX audio playback
let activeGogoPose = '';
let gogoHeight = 0;
let gogoHeightCur = 0;
let gogoSpeed = 1.0;
let gogoStationary = false;
let userTurnEnabled = true;
let hotdogClock = 0;

function syncBodyTurn() {
  vrmEngine.setEnableBodyTurn(Boolean(userTurnEnabled && !activeGogoPose && !gogoStationary));
}
function applyGogoPose(poseId) {
  if (!poseId || poseId === 'none') {
    stopGogoPose();
    return;
  }
  const encoded = encodeURIComponent(poseId);
  const player = vrmEngine.motionPipeline?.universalMotion;
  if (poseId === activeGogoPose && player?.isPlaying?.() && (player.getLastUrl?.() || '').includes(encoded)) {
    syncBodyTurn();
    return;
  }
  vrmEngine.mannequin?.stopUpperBodyClip?.(0.25);
  vrmEngine.mannequin?.setEmoteContacts?.(null);
  vrmEngine.mannequin?.clear?.(0.25);
  activeGogoPose = poseId;
  activeClipId = poseId;
  activeMoveName = '';
  clearCombo();
  syncBodyTurn();
  const url = `${MOVES}${encoded}.vrma?${GOGO_VER}`;
  const speed = clamp(gogoSpeed, 0.0, 2.5);
  const disableGaze = /^gogo_(lay|prone|all_fours|float|sit_layback|sit_back)/.test(poseId);
  vrmEngine.playMotion(url, {
    loop: true,
    fadeDuration: 0.45,
    timeScale: speed,
    enableFootIK: false,
    preserveHipsY: true,
    lockHipsXZ: gogoStationary,
    disableGaze,
  }).catch(e => console.warn('gogo pose', poseId, e));
}
function stopGogoPose() {
  if (!activeGogoPose) return;
  activeGogoPose = '';
  activeClipId = '';
  vrmEngine.mannequin?.stopUpperBodyClip?.(0.25);
  vrmEngine.mannequin?.setEmoteContacts?.(null);
  syncBodyTurn();
  vrmEngine.stopMotion?.(0.45);
}
function playSpsSfx(sfxId) {
  if (!sfxId || !currentAvatarId || currentValues.sps_sfx_enabled === false) return;
  const url = `/avatar/assets/${encodeURIComponent(currentAvatarId)}/sfx/${encodeURIComponent(sfxId)}.wav`;
  const audio = new Audio(url);
  audio.volume = 0.85;
  audio.play().catch(e => console.warn('sps_sfx', sfxId, e));
}
let hotdogWasAnimating = false;
function animateHotdog(dt) {
  const throb = currentValues.hotdog_throb === true;
  const climax = currentValues.hotdog_climax === true;
  const active = currentValues.hotdog && meshShapeKeys.has('8_hotdog') && (throb || climax);
  if (!active) {
    if (hotdogWasAnimating) {
      for (const sk of ['HeadThrob', 'ShaftPulse', 'Twitch', 'Ball Cumming 1', 'Balls Cumming 2']) {
        setMeshShapeKey('8 HOTDOG', sk, 0);
      }
      hotdogWasAnimating = false;
    }
    return;
  }
  hotdogWasAnimating = true;
  hotdogClock += Math.min(dt, 0.05);
  const pulse = climax
    ? 0.45 + 0.55 * Math.pow(Math.max(0, Math.sin(hotdogClock * 6.5)), 2)
    : 0.25 + 0.25 * Math.sin(hotdogClock * 2.8);
  const shaftPulse = climax
    ? 0.35 + 0.65 * Math.pow(Math.max(0, Math.sin(hotdogClock * 6.5 - 0.8)), 2)
    : 0.20 + 0.20 * Math.sin(hotdogClock * 2.8 - 0.6);
  const twitch = Math.pow(Math.max(0, Math.sin(hotdogClock * 3.1)), 14) * (climax ? 1.0 : 0.6);
  setMeshShapeKey('8 HOTDOG', 'HeadThrob', pulse);
  setMeshShapeKey('8 HOTDOG', 'ShaftPulse', shaftPulse);
  setMeshShapeKey('8 HOTDOG', 'Twitch', twitch);
  setMeshShapeKey('8 HOTDOG', 'Ball Cumming 1', climax ? pulse : 0);
  setMeshShapeKey('8 HOTDOG', 'Balls Cumming 2', climax ? shaftPulse : 0);
}
// Her voice starts and ends in the middle of a move or stock gesture, so let it finish unless interrupted.
vrmEngine.chatDirector.keepMotion = () => Boolean(activeGogoPose) || performance.now() < Math.max(ownUntil, gestureUntil) || Boolean(vrmEngine.motionPipeline?.universalMotion?.isActive?.());
/** Tells Nova whether the move that played reached its end, once for each time it plays. */
function ended(finished) {
  if (!onStage) return;
  const { name, timer } = onStage;
  clearTimeout(timer);
  onStage = null;
  if (activeMoveName === name) activeMoveName = '';
  if (clipsOnly) return window.parent.postMessage({ type: 'nova-clip-over', name, finished }, location.origin);
  fetch(`/avatar/moves/${encodeURIComponent(name)}/played`, { method: 'POST', body: JSON.stringify({ finished }), headers: { 'content-type': 'application/json', 'x-vtuber': '1' } }).catch(() => {});
}
function perform(move, opts = {}) {
  const isAuto = opts.auto ?? Boolean(move.auto);
  if (activeGogoPose) {
    if (isAuto || gogoStationary) return;
    activeGogoPose = '';
    syncBodyTurn();
    clearGogoPoseRemote();
  }
  const now = performance.now(), left = ownUntil - 550 - now;
  if (!opts.fromCombo) {
    if (!isAuto) {
      clearCombo();
    } else if (left > 0) {
      // Never cut an active move short for an auto move; queue up to two follow-ups so combos flow cleanly.
      if (comboQueue.length < 2 && (opts.combo || now < nextAutoMoveAt + 4000)) {
        comboQueue.push({ kind: 'learned', move, auto: true });
        if (!comboTimer) comboTimer = setTimeout(runNextComboStep, left);
      }
      return;
    } else if (isAuto && !opts.combo && now < nextAutoMoveAt) {
      return;
    }
  }
  ended(false);
  vrmEngine.mannequin?.clear?.(0.25);
  activeMoveName = move.name;
  activeClipId = '';
  stageTel.gesturesInWindow.add(`move:${move.name}`);
  const url = fileOf(move), mine = ++round;
  const timeScale = move.loop ? 1 : MOVE_TIME_SCALE;
  looks = { list: move.looks, url };
  ownUntil = now + (move.seconds / timeScale) * 1000;
  nextAutoMoveAt = ownUntil + AUTO_MOVE_REST_MS;
  // Custom .vrma moves already solve floor-planted foot IK and hip height; keep EMAGE footIK off so squats/jumps/kicks are never clamped.
  vrmEngine.playMotion(url, { loop: move.loop, fadeDuration: (left > 0 || opts.fromCombo) ? 1.15 : .75, timeScale, enableFootIK: false }).then(({ duration }) => {
    const wallDuration = (duration || move.seconds) / timeScale;
    // Fast parts get more time than was asked for, so the file knows best.
    if (mine === round && !move.loop) {
      ownUntil = performance.now() + wallDuration * 1000;
      nextAutoMoveAt = ownUntil + AUTO_MOVE_REST_MS;
    }
    // In the last part she only stands still, and the next move may begin there. Any other clip in between cut this one short.
    const long = move.loop ? move.seconds : Math.max(.2, wallDuration - .6);
    if (mine === round) onStage = { name: move.name, timer: setTimeout(() => {
      ended(vrmEngine.motionPipeline.universalMotion.getLastUrl() === url);
      if (mine === round && comboQueue.length > 0) runNextComboStep();
    }, long * 1000) };
    if (move.face) { expression(move.face); faceUntil = performance.now() + ((move.looks?.at(-1)?.t ?? move.seconds) / timeScale) * 1000; }
    // A repeating move goes on for a while, then she stands still again.
    const player = vrmEngine.motionPipeline.universalMotion;
    if (move.loop) setTimeout(() => { if (mine === round && player.isPlaying() && player.getLastUrl() === url) vrmEngine.stopMotion(); }, Math.max(12, move.seconds * 3) * 1000);
  }).catch(e => {
    console.warn('move', move.name, e);
    if (clipsOnly) window.parent.postMessage({ type: 'nova-clip-failed', name: move.name, error: String(e?.message ?? e) }, location.origin);
    else if (mine === round && comboQueue.length > 0) runNextComboStep();
  });
}
/** On the learning page a stage only shows single moves from their poses. It hears nothing and tells Nova nothing. */
const clipsOnly = location.hash === '#clips' && window.parent !== window;
function showClips() {
  window.addEventListener('message', ({ origin, source, data }) => {
    if (origin !== location.origin || source !== window.parent || data?.type !== 'nova-clip' || !vrm) return;
    try {
      const { file, looks, seconds } = makeClip(data.spec, vrm), move = { name: data.name, made: 0, seconds, looks, loop: false };
      motionAssetManager.setBuffer(fileOf(move), file, false);
      perform(move);
    } catch (e) { window.parent.postMessage({ type: 'nova-clip-failed', name: data.name, error: String(e?.message ?? e) }, location.origin); }
  });
  const ready = setInterval(() => { if (vrm) { clearInterval(ready); standInWindow(1.25); window.parent.postMessage({ type: 'nova-clip-ready' }, location.origin); } }, 200);
}
const turn = new THREE.Quaternion(), angle = new THREE.Euler();
function add(bone, x, y, z) {
  const node = vrm.humanoid?.getNormalizedBoneNode(bone);
  if (node) node.quaternion.multiply(turn.setFromEuler(angle.set(x, y, z)));
}
const headCur = { headX: 0, headY: 0, headZ: 0, neckX: 0, neckY: 0, chestX: 0, shUp: 0 };
function moveHead(dt) {
  const at = {};
  for (const k in head) { head[k] = Math.max(0, head[k] - dt); const u = 1 - head[k] / span[k]; at[k] = head[k] ? { u, e: Math.sin(Math.PI * u) } : { u: 0, e: 0 }; }
  const wave = (k, n) => Math.sin(at[k].u * Math.PI * 2 * n) * at[k].e;
  const k = 1 - Math.exp(-16 * Math.min(Math.max(dt, 0), 0.05));
  headCur.headX += (.24 * Math.abs(wave('nod', 1)) + .05 * wave('laugh', 5) - .1 * at.laugh.e + .16 * at.sigh.e - .12 * at.gasp.e - .04 * at.scoff.e - headCur.headX) * k;
  headCur.headY += (.3 * wave('shake', 2) + .24 * at.scoff.e - headCur.headY) * k;
  headCur.headZ += (.1 * at.shrug.e + .12 * at.scoff.e - headCur.headZ) * k;
  headCur.neckX += (.1 * Math.abs(wave('nod', 1)) + .06 * at.sigh.e - .06 * at.gasp.e - headCur.neckX) * k;
  headCur.neckY += (.12 * wave('shake', 2) + .08 * at.scoff.e - headCur.neckY) * k;
  headCur.chestX += (.035 * wave('laugh', 5) + .07 * at.sigh.e - .05 * at.gasp.e - headCur.chestX) * k;
  headCur.shUp += (.32 * at.shrug.e + .04 * Math.abs(wave('laugh', 5)) - headCur.shUp) * k;
  add('head', headCur.headX, headCur.headY, headCur.headZ);
  add('neck', headCur.neckX, headCur.neckY, 0);
  add('upperChest', headCur.chestX, 0, 0);
  add('leftShoulder', 0, 0, headCur.shUp); add('rightShoulder', 0, 0, -headCur.shUp);
}

// Voice. The sound arrives here as it downloads, ahead of the speakers; the body then follows the speakers' clock.
let line = null;
function stopLine(cut) {
  if (!line) return;
  clearInterval(line.timer);
  if (cut) { line.queue.abort(); vrmEngine.stopSpeaking(); }
  line = null;
}
function voice(m) {
  if (m.t === 'pcm') {
    if (line?.id !== m.id) {
      stopLine(false);
      line = { id: m.id, queue: new AsyncChunkQueue(), moving: 0, timer: 0 };
      vrmEngine.speakAudio({ sampleRate: m.rate, chunks: line.queue }, { motion: !activeGogoPose, lipsync: false, audible: false, hostClock: true, onAudibleStart: () => { stats.started = performance.now(); if (line) line.moving = stats.started; } })
        .catch(e => console.warn('voice', e));
      stats.lines++; stats.first = performance.now();
    }
    const raw = Uint8Array.from(atob(m.pcm), c => c.charCodeAt(0)), pcm = new Float32Array(raw.length >> 1), v = new DataView(raw.buffer);
    for (let i = 0; i < pcm.length; i++) pcm[i] = v.getInt16(i * 2, true) / 32768;
    line.queue.push(pcm);
  } else if (line?.id !== m.id) return;
  else if (m.t === 'end') line.queue.close();
  else if (m.t === 'play') {
    const { id } = line, tick = () => { if (line?.id === id) { const time = Date.now() / 1000 - m.at; vrmEngine.setHostClock({ time: Math.max(0, time), playing: time >= 0 }); } };
    stats.lead = Math.round(performance.now() - stats.first);
    tick(); line.timer = setInterval(tick, 100);
  } else if (m.t === 'stop') stopLine(true);
}
const stats = { lines: 0 };

function moodLabelToExpr(lbl) {
  const s = (lbl || '').trim().toLowerCase();
  if (/flirty|playful|cheeky|smug|sassy|sarcastic|wry|mischievous|bratty|showoff/.test(s)) return 'teasing';
  if (/amused|happy|glad|warm|joy|cheer|fond|pleased|delighted|hopeful/.test(s)) return 'happy';
  if (/hyped|excited|pumped|eager/.test(s)) return 'excited';
  if (/wistful|sad|melancholy|lonely|down|hurt/.test(s)) return 'sad';
  if (/salty|annoyed|unimpressed|skeptical|dry|deadpan|impatient/.test(s)) return 'annoyed';
  if (/angry|mad|furious|defensive|feisty/.test(s)) return 'angry';
  if (/curious|surprised|alert|shocked|intrigued|confused|caught/.test(s)) return 'surprised';
  if (/shy|flustered|awkward/.test(s)) return 'shy';
  if (/chill|calm|relaxed|attentive|ready|focused|determined|patient|easy|honest|candid|cooperative|opinionated/.test(s)) return 'calm';
  return null;
}

let thinkingSince = 0, spokeSince = 0, turnPhase = 'idle', stateTimer = 0, listenHoldTimer = 0;
function state(name) {
  turnPhase = name;
  if (name === 'thinking') thinkingSince = performance.now();
  clearTimeout(stateTimer);
  if (speaking || activeGogoPose) return;
  const isClipActive = () => Math.max(ownUntil, gestureUntil) - performance.now() > 0 || Boolean(vrmEngine.motionPipeline?.universalMotion?.isActive?.());
  if (name === 'listening' || name === 'thinking') {
    const attempt = () => {
      if (speaking || activeGogoPose || turnPhase !== name) return;
      const busyLeft = Math.max(ownUntil, gestureUntil) - performance.now();
      if (busyLeft > 0 || vrmEngine.motionPipeline?.universalMotion?.isActive?.()) {
        stateTimer = setTimeout(attempt, Math.min(1200, Math.max(150, busyLeft + 60)));
        return;
      }
      vrmEngine.setTurnState(name);
    };
    stateTimer = setTimeout(attempt, name === 'listening' ? 700 : 1500);
    return;
  }
  if (name === 'idle') {
    const busyLeft = Math.max(ownUntil, gestureUntil) - performance.now();
    if (busyLeft > 0 || isClipActive()) {
      stateTimer = setTimeout(() => {
        if (!speaking && !activeGogoPose && turnPhase === 'idle') vrmEngine.setTurnState('idle');
      }, Math.min(2500, Math.max(120, busyLeft + 60)));
      return;
    }
  }
  vrmEngine.setTurnState(name);
}
let endTimer = 0, laterMood = null;
let talkMotionTimer = 0, talkClipIdx = 0;
const TALK_FALLBACK_BY_MOOD = {
  teasing: ['shh', 'narrate', 'dimple', 'present'],
  shy: ['fidget', 'narrate', 'encourage'],
  happy: ['encourage', 'present', 'wave', 'narrate'],
  excited: ['cheer', 'present', 'encourage', 'big_wave'],
  annoyed: ['impatient', 'narrate', 'pout'],
  angry: ['impatient', 'present', 'narrate'],
  calm: ['narrate', 'present', 'encourage', 'look_around'],
};
function scheduleTalkMotionCheck(delayMs = 1600) {
  clearTimeout(talkMotionTimer);
  talkMotionTimer = setTimeout(() => {
    if (!speaking) return;
    const now = performance.now();
    const pendingExplicit = hasExplicitReplyEmote || replyTimers.length > 0 || comboQueue.length > 0 || now < buildingMoveUntil;
    const motionObj = vrmEngine.motionPipeline?.universalMotion;
    const clipBusy = now < Math.max(ownUntil, gestureUntil)
      || Boolean(!activeGogoPose && (motionObj?.isActive?.() ?? motionObj?.isPlaying?.()))
      || Boolean(vrmEngine.mannequin?.isUpperBodyClipActive?.());
    const emageBusy = Boolean(vrmEngine.motionPipeline?.emage?.isPlaying?.());
    const canGesture = !activeGogoPose || isSeatedOrUprightGogo(activeGogoPose);
    if (!pendingExplicit && !clipBusy && !emageBusy && canGesture && now - lastPlayedAt >= 5500) {
      const pool = TALK_FALLBACK_BY_MOOD[emotion] ?? TALK_FALLBACK_BY_MOOD.calm;
      const pick = pool[talkClipIdx++ % pool.length];
      gesture(pick, 0, { auto: true });
    }
    if (speaking) scheduleTalkMotionCheck(3800);
  }, delayMs);
}
// In the full app her words also show in the bubble, so a muted voice does not look like no answer.
let bubbleTimer;
function bubble(key, text = '', isError = false) {
  clearTimeout(bubbleTimer);
  vrmEngine.setBubbleStatus(key, undefined, isError, text);
  if (key !== 'thinking') bubbleTimer = setTimeout(() => vrmEngine.hideBubble(), Math.min(15000, 4000 + text.length * 60));
}
function receive({ type, data, wall }) {
  if (location.pathname.startsWith('/theater')) {
    if (type === 'user_turn') bubble('thinking');
    if (type === 'reply') bubble('speaking', (data?.lines ?? []).map(l => withoutCues(l.text)).filter(Boolean).join(' '));
    if (type === 'llm_error') bubble('speaking', /tcp connect|refused/.test(data?.error ?? '') ? 'My AI model is switched off right now.' : 'I could not think of a reply.', true);
  }
  switch (type) {
    case 'reply': scheduleExplicitFromReply(data?.lines, data?.cues); break;
    case 'voice_start': clearTimeout(listenHoldTimer); listenHoldTimer = 0; clearReplyCues(); endPageReply(); if (!speaking) stopLine(false); state('listening'); break;
    case 'voice_end': case 'voice_discard':
      if (turnPhase === 'listening') {
        clearTimeout(listenHoldTimer);
        listenHoldTimer = setTimeout(() => {
          listenHoldTimer = 0;
          if (turnPhase === 'listening' && !speaking) state('idle');
        }, 2200);
      }
      break;
    case 'user_turn': clearTimeout(listenHoldTimer); listenHoldTimer = 0; clearReplyCues(); endPageReply(); state('thinking'); break;
    case 'llm_error': state('idle'); break;
    case 'thought': laterMood = data?.mood?.label ? moodLabelToExpr(data.mood.label) : null; break;
    case 'speech_start':
      spokeSince = performance.now();
      clearTimeout(endTimer);
      speaking = true;
      if (!data?.filler) scheduleTalkMotionCheck(1600);
      break;
    case 'speech_viseme': {
      if (Date.now() / 1000 - wall > .95) { stageTel.visemesDroppedStale++; break; }
      if (!speaking) stageTel.visemesDroppedNotSpeaking++;
      else stageTel.visemesOk++;
      faceAt = performance.now();
      viseme = data.viseme in mouth ? data.viseme : '';
      weight = viseme ? clamp(data.weight, 0, 1) : 0;
      if (weight > stageTel.jawOpenMax) stageTel.jawOpenMax = weight;
      if (data.morphs?.length === 52) for (let i = 0; i < 52; i++) morphTarget[i] = clamp(data.morphs[i], 0, 1);
      else morphTarget.fill(0);
      break;
    }
    case 'speech_end':
      speaking = false;
      clearTimeout(talkMotionTimer);
      stopLine(false);
      // A line without sound, for example while her voice is off, never moves the body, so nothing else ends the turn.
      if (!vrmEngine.chatDirector.speaking && thinkingSince < spokeSince) state('idle');
      faceUntil = performance.now() + 4000;
      clearTimeout(endTimer);
      endTimer = setTimeout(() => { if (laterMood) expression(laterMood, { explicit: false }); }, 4000);
      break;
    case 'speech_cancel': case 'turn_cancel':
      clearTimeout(listenHoldTimer); listenHoldTimer = 0;
      if (data?.reason === 'input_mute_changed' && (data?.silent === true || !speaking)) {
        if (turnPhase === 'listening' || turnPhase === 'thinking') state('idle');
        break;
      }
      if (!speaking) {
        if (turnPhase === 'listening' || turnPhase === 'thinking') state('idle');
        break;
      }
      speaking = false;
      clearTimeout(talkMotionTimer);
      clearReplyCues();
      clearTimeout(stateTimer);
      stopLine(true);
      if (!activeGogoPose) {
        vrmEngine.stopMotion?.(.65);
        state('idle');
      }
      break;
    case 'session_end':
      speaking = false;
      clearTimeout(listenHoldTimer); listenHoldTimer = 0;
      clearTimeout(talkMotionTimer);
      clearReplyCues();
      clearCombo();
      clearTimeout(stateTimer);
      ownUntil = 0;
      gestureUntil = 0;
      activeClipId = '';
      activeMoveName = '';
      looks = { list: null, url: '' };
      faceUntil = 0;
      ended(false);
      stopLine(true);
      if (!activeGogoPose) {
        vrmEngine.stopMotion?.(.28);
        state('idle');
      }
      break;
    case 'avatar_state': {
      if (data.allowed !== true || !data.cmd) break;
      if (data.cmd.op === 'expression') expression(data.cmd.emotion, { explicit: true });
      else if (data.cmd.op === 'gesture') {
        const rawName = String(data.cmd.name || '').toLowerCase();
        const mapped = alias[rawName] ?? rawName;
        const explicit = takeExplicitCue(rawName) || (mapped !== rawName && takeExplicitCue(mapped));
        if (!explicit && hasExplicitReplyEmote && (FILLER_CLIPS.has(mapped) || mapped in head)) break;
        const wordSynced = speaking && performance.now() >= ownUntil;
        gesture(rawName, 0, { auto: !explicit && !wordSynced });
      }
      break;
    }
    case 'avatar_changed':
      if (typeof data?.active_id === 'string') {
        wardrobeVersion++;
        void wear(data).catch(e => console.warn('wardrobe', e));
      }
      break;
    case 'avatar_options':
      if (data?.values && (!data.active_id || data.active_id === currentAvatarId)) {
        wardrobeVersion++;
        currentValues = { ...currentValues, ...data.values };
        shareLook();
        applyWardrobe(currentManifest, currentValues);
      }
      break;
  }
}
async function wear(c, { initial = false, firstOpen = false } = {}) {
  currentAvatarId = c.active_id;
  currentManifest = c.manifest ?? null;
  currentValues = { ...(currentManifest?.defaults || {}), ...(c.values || {}) };
  shareLook();
  adoptOldBody();
  if (initial) initialAvatarId = c.active_id;
  const starting = firstOpen && loadedAvatarId === null && initialAvatarId === c.active_id;
  if (initial || (!avatarLoad && (starting || loadedAvatarId === c.active_id))) {
    applyWardrobe(currentManifest, currentValues);
    return;
  }
  const request = {};
  avatarLoad = request;
  const url = c.active_id ? `/avatar/model.vrm?id=${encodeURIComponent(c.active_id)}` : '/avatar/model.vrm';
  try {
    if (await vrmEngine.swapOutfit(url, 'custom.vrm')) {
      loadedAvatarId = c.active_id;
      if (activeGogoPose) applyGogoPose(activeGogoPose);
    }
  } finally {
    if (avatarLoad === request) avatarLoad = null;
  }
}
async function dress(options) {
  const version = wardrobeVersion;
  const response = await fetch('/avatar/catalog', { cache: 'no-store' });
  if (!response.ok) throw new Error(`Could not load the avatar catalog (${response.status})`);
  const catalog = await response.json();
  if (version === wardrobeVersion) await wear(catalog, options);
}

// All of her, ears to feet, with her feet near the bottom edge.
function standInWindow(room = 1) {
  const { camera, controls, currentVRM } = vrmEngine;
  const head = currentVRM?.humanoid?.getNormalizedBoneNode('head')?.getWorldPosition(new THREE.Vector3());
  if (!head || !camera || !controls) return;
  const top = head.y + .32, bottom = -.08;
  camera.fov = 30;
  controls.target.set(head.x, (top + bottom) / 2, head.z);
  camera.position.set(head.x, controls.target.y, head.z + room * (top - bottom) / 2 / Math.tan(camera.fov * Math.PI / 360));
  camera.updateProjectionMatrix();
  controls.update();
}

let autoCamResetTimer = null;
let currentFacingDeg = 0;
let currentCameraShot = 'default';
let currentCameraMovement = 'none';
let wantSnapshot = false;
let lastAutoSnapshotMs = 0;

function clearAutoCamReset() {
  if (autoCamResetTimer !== null) {
    clearTimeout(autoCamResetTimer);
    autoCamResetTimer = null;
  }
}

function setBodyFacingDeg(deg) {
  const numeric = Number(deg);
  if (!Number.isFinite(numeric)) return;
  const clamped = Math.max(-180, Math.min(180, numeric));
  currentFacingDeg = clamped;
  userTurnEnabled = true;
  syncBodyTurn();
  if (vrmEngine.motionPipeline) {
    vrmEngine.motionPipeline.targetYawOffset = (clamped * Math.PI) / 180;
  }
}

function runStreamerCamera(cam) {
  if (isNovaDesktop() || !cam || typeof cam.shot !== 'string') return;
  clearAutoCamReset();
  currentCameraShot = cam.shot;
  currentCameraMovement = typeof cam.movement === 'string' && cam.movement ? cam.movement : 'none';
  if (cam.shot === 'default') {
    currentCameraMovement = 'none';
    void vrmEngine.resetCamera();
    return;
  }
  const movement = typeof cam.movement === 'string' && cam.movement && cam.movement !== 'none'
    ? cam.movement
    : undefined;
  void vrmEngine.transitionCamera({
    shot: cam.shot,
    ...(movement ? { movement } : {}),
    durationSec: movement ? 3.2 : 1.4,
  });
  autoCamResetTimer = setTimeout(() => {
    autoCamResetTimer = null;
    currentCameraShot = 'default';
    currentCameraMovement = 'none';
    void vrmEngine.resetCamera();
  }, 22000);
}

// Settings and moves from the control page. Every open stage gets the same ones.
function setBowRoomLights(set) {
  const { bow_night: night, bow_key: key, bow_fill: fill, bow_practical: practical } = set;
  if ([night, key, fill, practical].some(Number.isFinite)) vrmEngine.setBowRoomLighting({ night, key, fill, practical });
}

const lockedScene = new URLSearchParams(location.search).get('sceneLock') === '1'
  ? embedSceneFromSearch(location.search)
  : null;

const isCameraStream = new URLSearchParams(location.hash.slice(1)).has('camera');
let lastLocalCamPushAt = 0;
let lastLocalTurnPushAt = 0;

function control({ set = {}, do: act = {} }, first) {
  // On the desktop she has no scene behind her, and the user frames her with the window and the wheel.
  const desktop = isNovaDesktop();
  if (desktop) {
    set = { ...set, scene: null, shot: null };
    act = { ...act, move: null, cam: null };
    if (first) standInWindow();
  }
  if (!desktop) {
    const scene = lockedScene ? (first ? lockedScene : null) : set.scene;
    if (scene) void sceneManager.setScene(scene, false);
  }
  if (set.time) vrmEngine.setEnvironmentTime(set.time);
  if (set.light) vrmEngine.setGlobalLight(set.light);
  setBowRoomLights(set);
  if ('wind' in set) vrmEngine.setStoryWind(set.wind);
  if ('gaze' in set) vrmEngine.setEnableGaze(set.gaze);
  if ('turn' in set) {
    userTurnEnabled = Boolean(set.turn);
    syncBodyTurn();
  }
  if (typeof set.turn_deg === 'number' && typeof act.turn_deg !== 'number' && (first || performance.now() - lastLocalTurnPushAt >= 900)) {
    setBodyFacingDeg(set.turn_deg);
  }
  const hasManualCam = [set.cam_pitch, set.cam_dist, set.cam_y].some(Number.isFinite);
  if (set.shot && set.shot !== 'custom') {
    clearAutoCamReset();
    currentCameraShot = set.shot;
    currentCameraMovement = 'none';
    if (set.shot === 'default') {
      vrmEngine.setCameraYOffset?.(0, false);
      void vrmEngine.resetCamera();
    } else {
      void vrmEngine.transitionCamera({ shot: set.shot, durationSec: first ? .3 : 1.2 });
    }
  } else if (hasManualCam && (first || performance.now() - lastLocalCamPushAt >= 900)) {
    clearAutoCamReset();
    currentCameraShot = 'custom';
    currentCameraMovement = 'none';
    vrmEngine.applyRemoteCameraPose?.({
      pitch: set.cam_pitch,
      distance: set.cam_dist,
      yOffset: set.cam_y,
    });
  }
  if (act.move) {
    clearAutoCamReset();
    currentCameraShot = 'medium';
    currentCameraMovement = act.move;
    void vrmEngine.transitionCamera({ shot: 'medium', movement: act.move, durationSec: 5 }).then(() => {
      currentCameraShot = 'default';
      currentCameraMovement = 'none';
      return vrmEngine.resetCamera();
    });
  }
  if (typeof act.turn_deg === 'number') setBodyFacingDeg(act.turn_deg);
  if (act.cam) runStreamerCamera(act.cam);
  if (act.face) applyFaceRecipe(act.face, 5200);
  if (act.expression) expression(act.expression, { explicit: true });
  if (act.gesture) gesture(act.gesture, 0, { auto: false });
  if (typeof set.gogo_height === 'number') {
    gogoHeight = clamp(set.gogo_height, -1.5, 1.5);
  }
  if (typeof set.gogo_speed === 'number') {
    gogoSpeed = clamp(set.gogo_speed, 0.0, 2.5);
    if (activeGogoPose) vrmEngine.setMotionTimeScale?.(gogoSpeed);
  }
  if (typeof set.gogo_stationary === 'boolean') {
    gogoStationary = set.gogo_stationary;
    syncBodyTurn();
  }
  if ('gogo_pose' in set) {
    if (set.gogo_pose && set.gogo_pose !== 'none') applyGogoPose(set.gogo_pose);
    else stopGogoPose();
  }
  if (act.gogo_stop) stopGogoPose();
  if (act.sps_sfx) playSpsSfx(act.sps_sfx);
  if (act.mannequin) {
    if (act.mannequin === 'clear') vrmEngine.mannequin?.clear?.(0.35);
    else vrmEngine.mannequin?.setTarget?.(act.mannequin, act.mannequin.hold ?? 4.5);
  }
  if (learned.has(act.clip)) perform(learned.get(act.clip), { auto: false });
  else if (act.clip) playScriptedClip(act.clip, act.clip);
}

async function camera_for(token) {
  if (!token || !window.VideoEncoder) return null;
  const width = 1280, height = 720, fps = 30;
  const picture = document.createElement('canvas');
  Object.assign(picture, { width, height });
  const ink = picture.getContext('2d', { alpha: false });
  const wall = ink.createRadialGradient(width / 2, height * .45, 60, width / 2, height * .5, width * .7);
  wall.addColorStop(0, '#333e52');
  wall.addColorStop(1, '#14171d');
  let wantKey = true, waiting = 0, queue = Promise.resolve(), due = 0, count = 0, ended = false;
  let lastTsUs = -1, lastDrawMs = 0, hasFrame = false, encoder = null;
  const post = chunk => {
    const body = new Uint8Array(chunk.byteLength);
    chunk.copyTo(body);
    waiting++;
    // In order: each picture builds on the one before it.
    queue = queue.then(async () => {
      if (ended) return;
      const r = await fetch('/avatar/picture', { method: 'POST', body, signal: AbortSignal.timeout(2500), headers: {
        'content-type': 'application/octet-stream', 'x-vtuber': '1', 'x-camera': token, 'x-keyframe': chunk.type === 'key' ? '1' : '0' } });
      if (r.status === 410) ended = true;
      else if (!r.ok || (await r.json()).keyframe) wantKey = true;
    }).catch(() => { wantKey = true; }).finally(() => { waiting--; });
  };
  const makeEncoder = () => {
    if (ended) return null;
    try {
      const enc = new VideoEncoder({
        output: post,
        error: e => {
          console.warn('camera encoder reset', e);
          try { enc.close(); } catch {}
          if (encoder === enc) encoder = null;
          wantKey = true;
        },
      });
      enc.configure({ codec: 'vp8', width, height, bitrate: 2_500_000, framerate: fps, latencyMode: 'realtime' });
      wantKey = true;
      return enc;
    } catch {
      return null;
    }
  };
  encoder = makeEncoder();
  const encodeCurrent = (tsMs, keyFrame) => {
    if (ended) return;
    if (!encoder || encoder.state === 'closed') encoder = makeEncoder();
    if (!encoder || encoder.state !== 'configured' || encoder.encodeQueueSize > 2) return;
    const rawUs = Math.round(tsMs * 1000);
    const tsUs = rawUs > lastTsUs ? rawUs : lastTsUs + Math.round(1_000_000 / fps);
    lastTsUs = tsUs;
    try {
      const frame = new VideoFrame(picture, { timestamp: tsUs });
      encoder.encode(frame, { keyFrame: keyFrame || wantKey });
      frame.close();
      wantKey = false;
      count++;
    } catch {
      wantKey = true;
      try { encoder.close(); } catch {}
      encoder = null;
    }
  };
  const keepalive = setInterval(() => {
    if (ended) { clearInterval(keepalive); return; }
    if (!hasFrame || waiting > 4) return;
    const now = performance.now();
    if (now - lastDrawMs > 180) {
      const src = vrmEngine.getCanvas();
      if (src && src.width > 0 && src.height > 0) {
        ink.fillStyle = wall;
        ink.fillRect(0, 0, width, height);
        ink.drawImage(src, 0, 0, width, height);
        lastDrawMs = now;
        encodeCurrent(now, wantKey || count % (fps * 2) === 0);
      }
    }
  }, 100);
  return ms => {
    if (ended || ms + 1 < due) return;
    if (waiting > 4 || (encoder && encoder.encodeQueueSize > 2)) return;
    const src = vrmEngine.getCanvas();
    if (!src || src.width <= 0 || src.height <= 0) return;
    due = Math.max(due + 1000 / fps, ms);
    ink.fillStyle = wall;
    ink.fillRect(0, 0, width, height);
    ink.drawImage(src, 0, 0, width, height);
    hasFrame = true;
    lastDrawMs = performance.now();
    encodeCurrent(lastDrawMs, wantKey || count % (fps * 2) === 0);
  };
}

let visibilityListening = false;
function listenForStudioVisibility() {
  if (visibilityListening || window.parent === window) return;
  visibilityListening = true;
  let pausedByStudio = false, previousHostPaused = false, pauseGuard = null;
  window.addEventListener('message', event => {
    if (event.origin !== location.origin || event.source !== window.parent) return;
    if (event.data?.type === 'nova-bow-room-light-preview' && event.data.set) {
      setBowRoomLights(event.data.set);
      return;
    }
    if (event.data?.type !== 'nova-stage-visibility' || typeof event.data.active !== 'boolean') return;
    if (!event.data.active && !pausedByStudio) {
      pausedByStudio = true;
      previousHostPaused = vrmEngine.hostPaused;
      vrmEngine.hostPaused = true;
      vrmEngine.suspendRendering();
      // Model initialization can start a render loop after an early pause.
      pauseGuard = setInterval(() => vrmEngine.suspendRendering(), 250);
    } else if (event.data.active && pausedByStudio) {
      pausedByStudio = false;
      clearInterval(pauseGuard);
      pauseGuard = null;
      vrmEngine.hostPaused = previousHostPaused;
      resetStageTelemetry();
      if (!document.hidden) vrmEngine.resumeRendering();
    }
  });
  // The parent may have sent the initial state before this module loaded.
  window.parent.postMessage({ type: 'nova-stage-request-visibility' }, location.origin);
}

const TEL_BONES = [
  'head', 'neck', 'spine', 'chest', 'upperChest',
  'leftUpperArm', 'leftLowerArm', 'rightUpperArm', 'rightLowerArm',
  'hips', 'leftUpperLeg', 'rightUpperLeg',
];
const TEL_FINGER_BONES = [
  'leftThumbProximal', 'leftIndexProximal', 'leftIndexIntermediate', 'leftMiddleProximal',
  'rightThumbProximal', 'rightIndexProximal', 'rightIndexIntermediate', 'rightMiddleProximal',
];
const telHeadW = new THREE.Vector3(), telMouthW = new THREE.Vector3(), telHandW = new THREE.Vector3();
const pHips = new THREE.Vector3(), pChest = new THREE.Vector3(), pHead = new THREE.Vector3();
const pLFoot = new THREE.Vector3(), pRFoot = new THREE.Vector3(), pLHand = new THREE.Vector3(), pRHand = new THREE.Vector3();
const pMid = new THREE.Vector3(), pDelta = new THREE.Vector3(), pFwd = new THREE.Vector3();
const qHips = new THREE.Quaternion(), qHead = new THREE.Quaternion(), qYawInv = new THREE.Quaternion();
const eYaw = new THREE.Euler();
const telBaseQ = new Map(), telPrevQ = new Map(), telFingerBaseQ = new Map();

function wrap180(deg) {
  let d = deg % 360;
  if (d > 180) d -= 360;
  if (d < -180) d += 360;
  return d;
}

function classifyHandZone(handPos, hipsPos, chestPos, headPos, yawInv) {
  if (handPos.y > headPos.y + 0.06) return 'raised overhead';
  if (handPos.distanceTo(headPos) < 0.24) return 'near face/hair';
  pDelta.copy(handPos).sub(hipsPos).applyQuaternion(yawInv);
  if (pDelta.z < -0.10 && handPos.y < chestPos.y + 0.06) return 'behind back';
  if (Math.abs(handPos.y - (hipsPos.y + 0.07)) < 0.12 && Math.abs(pDelta.x) < 0.27) return 'on hip/waist';
  if (handPos.y > hipsPos.y + 0.15 && Math.abs(pDelta.x) < 0.16 && pDelta.z > 0.07) return 'at chest';
  if (Math.hypot(pDelta.x, pDelta.z) > 0.34) return 'extended out';
  return 'at side';
}

function sampleBodyPosture(model) {
  const h = model?.humanoid;
  if (!h) return { posture_summary: '', posture: null };
  const nHips = h.getNormalizedBoneNode('hips');
  const nChest = h.getNormalizedBoneNode('chest') || h.getNormalizedBoneNode('spine');
  const nHead = h.getNormalizedBoneNode('head');
  const nLFoot = h.getNormalizedBoneNode('leftFoot');
  const nRFoot = h.getNormalizedBoneNode('rightFoot');
  const nLHand = h.getNormalizedBoneNode('leftHand');
  const nRHand = h.getNormalizedBoneNode('rightHand');
  if (!nHips || !nChest || !nHead || !nLFoot || !nRFoot) return { posture_summary: '', posture: null };

  nHips.getWorldPosition(pHips);
  nChest.getWorldPosition(pChest);
  nHead.getWorldPosition(pHead);
  nLFoot.getWorldPosition(pLFoot);
  nRFoot.getWorldPosition(pRFoot);
  nHips.getWorldQuaternion(qHips);
  nHead.getWorldQuaternion(qHead);

  const restHipY = bindStandHipY || h.normalizedRestPose?.hips?.position?.[1] || 0.72;
  const floorY = Math.min(pLFoot.y, pRFoot.y);
  const crouchCm = Math.round((restHipY - (pHips.y - floorY)) * 100);
  const stance = crouchCm > 26
    ? 'deep squat'
    : crouchCm > 12
      ? 'crouched / knees bent'
      : crouchCm > 4
        ? 'knees soft'
        : crouchCm < -4
          ? 'up on toes / mid-hop'
          : 'standing upright';

  const footWidthCm = Math.round(Math.hypot(pLFoot.x - pRFoot.x, pLFoot.z - pRFoot.z) * 100);
  const footLiftCm = (pLFoot.y - pRFoot.y) * 100;
  const feet = footLiftCm > 4.5
    ? 'left foot lifted'
    : footLiftCm < -4.5
      ? 'right foot lifted'
      : footWidthCm > 32
        ? `wide stance (${footWidthCm} cm)`
        : footWidthCm < 14
          ? `feet together (${footWidthCm} cm)`
          : `natural stance (${footWidthCm} cm)`;

  pFwd.set(0, 0, 1).applyQuaternion(qHips);
  const bodyYawDeg = Math.round(Math.atan2(pFwd.x, pFwd.z) * 180 / Math.PI);
  pFwd.set(0, 0, 1).applyQuaternion(qHead);
  const headYawDeg = Math.round(Math.atan2(pFwd.x, pFwd.z) * 180 / Math.PI);
  const headRelDeg = Math.round(wrap180(headYawDeg - bodyYawDeg));
  const overShoulder = Math.abs(bodyYawDeg) > 105 && Math.abs(headYawDeg) < 75;
  const facingText = overShoulder
    ? `facing ${bodyYawDeg} deg (turned away, looking back over shoulder)`
    : Math.abs(bodyYawDeg) > 125
      ? `facing ${bodyYawDeg} deg (away from camera)`
      : Math.abs(bodyYawDeg) < 18
        ? `facing ${bodyYawDeg} deg (camera)`
        : `facing ${bodyYawDeg} deg`;

  qYawInv.setFromEuler(eYaw.set(0, -bodyYawDeg * Math.PI / 180, 0));

  pMid.copy(pLFoot).add(pRFoot).multiplyScalar(0.5);
  pDelta.copy(pHips).sub(pMid).applyQuaternion(qYawInv);
  const latCm = pDelta.x * 100;
  const weight = latCm > 3.5
    ? 'weight on left leg'
    : latCm < -3.5
      ? 'weight on right leg'
      : 'weight centered';

  pDelta.copy(pChest).sub(pHips).applyQuaternion(qYawInv);
  const torsoPitchDeg = Math.round(Math.atan2(pDelta.z, Math.max(0.1, pDelta.y)) * 180 / Math.PI);
  const torsoRollDeg = Math.round(Math.atan2(pDelta.x, Math.max(0.1, pDelta.y)) * 180 / Math.PI);
  const leanText = torsoPitchDeg > 12
    ? `leaning forward (${torsoPitchDeg} deg)`
    : torsoPitchDeg < -8
      ? `leaning back (${torsoPitchDeg} deg)`
      : Math.abs(torsoRollDeg) > 10
        ? `leaning sideways (${torsoRollDeg} deg)`
        : 'torso upright';

  let leftHand = 'at side';
  let rightHand = 'at side';
  if (nLHand) {
    nLHand.getWorldPosition(pLHand);
    leftHand = classifyHandZone(pLHand, pHips, pChest, pHead, qYawInv);
  }
  if (nRHand) {
    nRHand.getWorldPosition(pRHand);
    rightHand = classifyHandZone(pRHand, pHips, pChest, pHead, qYawInv);
  }

  const posture_summary = `${stance}, ${feet}, ${weight}, ${facingText}, ${leanText}, left hand ${leftHand}, right hand ${rightHand}`;
  return {
    posture_summary,
    posture: {
      stance,
      crouch_cm: crouchCm,
      foot_width_cm: footWidthCm,
      foot_lift_cm: Math.round(footLiftCm * 10) / 10,
      weight,
      body_yaw_deg: bodyYawDeg,
      head_yaw_deg: headYawDeg,
      head_rel_deg: headRelDeg,
      over_shoulder: overShoulder,
      torso_pitch_deg: torsoPitchDeg,
      torso_roll_deg: torsoRollDeg,
      left_hand: leftHand,
      right_hand: rightHand,
    },
  };
}
const stageTel = {
  lastPost: performance.now(),
  frames: 0,
  dtSum: 0,
  dtMax: 0,
  hitches: 0,
  maxStepDeg: 0,
  peakVelDegS: 0,
  snapCount: 0,
  worstBone: '',
  spanMin: new Map(),
  spanMax: new Map(),
  fingerMin: new Map(),
  fingerMax: new Map(),
  gesturesInWindow: new Set(),
  faceOccludedFrames: 0,
  hipsMin: [Infinity, Infinity, Infinity],
  hipsMax: [-Infinity, -Infinity, -Infinity],
  minHandMouthCm: Infinity,
  jawOpenMax: 0,
  visemesOk: 0,
  visemesDroppedStale: 0,
  visemesDroppedNotSpeaking: 0,
  kneeBendDeg: 0,
  pelvisTiltDeg: 0,
  footSlideCm: 0,
  prevPlantedFoot: null,
  prevPlantedSide: '',
  faceActiveSet: new Set(),
  smileMax: 0,
  browSpan: 0,
  blinkCount: 0,
  neuroProsodyMax: 0,
  faceMoveOverride: 0,
};
function resetStageTelemetry(clearPrev = true) {
  stageTel.lastPost = performance.now();
  stageTel.frames = 0;
  stageTel.dtSum = 0;
  stageTel.dtMax = 0;
  stageTel.hitches = 0;
  stageTel.maxStepDeg = 0;
  stageTel.peakVelDegS = 0;
  stageTel.snapCount = 0;
  stageTel.worstBone = '';
  stageTel.spanMin.clear();
  stageTel.spanMax.clear();
  stageTel.fingerMin.clear();
  stageTel.fingerMax.clear();
  stageTel.gesturesInWindow.clear();
  stageTel.faceOccludedFrames = 0;
  stageTel.hipsMin = [Infinity, Infinity, Infinity];
  stageTel.hipsMax = [-Infinity, -Infinity, -Infinity];
  stageTel.minHandMouthCm = Infinity;
  stageTel.jawOpenMax = 0;
  stageTel.visemesOk = 0;
  stageTel.visemesDroppedStale = 0;
  stageTel.visemesDroppedNotSpeaking = 0;
  stageTel.kneeBendDeg = 0;
  stageTel.pelvisTiltDeg = 0;
  stageTel.footSlideCm = 0;
  stageTel.prevPlantedFoot = null;
  stageTel.prevPlantedSide = '';
  stageTel.faceActiveSet.clear();
  stageTel.smileMax = 0;
  stageTel.browSpan = 0;
  stageTel.blinkCount = 0;
  stageTel.neuroProsodyMax = 0;
  stageTel.faceMoveOverride = 0;
  telBaseQ.clear();
  telFingerBaseQ.clear();
  if (clearPrev) telPrevQ.clear();
}
function recordStageTelemetry(model, dt) {
  if (clipsOnly || vrmEngine.hostPaused || !model?.humanoid || !(dt > 0 && dt < 1)) return;
  stageTel.frames++;
  stageTel.dtSum += dt;
  if (dt > stageTel.dtMax) stageTel.dtMax = dt;
  if (dt > 0.045) stageTel.hitches++;
  for (const name of TEL_BONES) {
    const node = model.humanoid.getNormalizedBoneNode(name);
    if (!node) continue;
    const qNow = node.quaternion;
    let qBase = telBaseQ.get(name);
    if (!qBase) {
      qBase = qNow.clone();
      telBaseQ.set(name, qBase);
    }
    const baseDeg = 2 * Math.acos(Math.min(1, Math.abs(qBase.dot(qNow)))) * 180 / Math.PI;
    const lo = stageTel.spanMin.get(name);
    const hi = stageTel.spanMax.get(name);
    if (lo === undefined || baseDeg < lo) stageTel.spanMin.set(name, baseDeg);
    if (hi === undefined || baseDeg > hi) stageTel.spanMax.set(name, baseDeg);
    const qPrev = telPrevQ.get(name);
    if (qPrev) {
      const stepDeg = 2 * Math.acos(Math.min(1, Math.abs(qPrev.dot(qNow)))) * 180 / Math.PI;
      const vel = stepDeg / dt;
      if (stepDeg > stageTel.maxStepDeg) {
        stageTel.maxStepDeg = stepDeg;
        stageTel.worstBone = name;
      }
      if (vel > stageTel.peakVelDegS) stageTel.peakVelDegS = vel;
      if (stepDeg > 7.5 && vel > 450 && dt < 0.05) stageTel.snapCount++;
      qPrev.copy(qNow);
    } else {
      telPrevQ.set(name, qNow.clone());
    }
  }
  const hipsNode = model.humanoid.getNormalizedBoneNode('hips');
  if (hipsNode) {
    const arr = [hipsNode.position.x, hipsNode.position.y, hipsNode.position.z];
    for (let k = 0; k < 3; k++) {
      if (arr[k] < stageTel.hipsMin[k]) stageTel.hipsMin[k] = arr[k];
      if (arr[k] > stageTel.hipsMax[k]) stageTel.hipsMax[k] = arr[k];
    }
  }
  const lKnee = model.humanoid.getNormalizedBoneNode('leftLowerLeg');
  const rKnee = model.humanoid.getNormalizedBoneNode('rightLowerLeg');
  if (lKnee || rKnee) {
    const deg = n => n ? Math.abs(2 * Math.acos(Math.min(1, Math.abs(n.quaternion.w))) * 180 / Math.PI) : 0;
    const kb = Math.max(deg(lKnee), deg(rKnee));
    if (kb > stageTel.kneeBendDeg) stageTel.kneeBendDeg = kb;
  }
  const lfN = model.humanoid.getNormalizedBoneNode('leftFoot');
  const rfN = model.humanoid.getNormalizedBoneNode('rightFoot');
  if (lfN && rfN) {
    lfN.getWorldPosition(pLFoot);
    rfN.getWorldPosition(pRFoot);
    const side = pLFoot.y <= pRFoot.y ? 'left' : 'right';
    const footPos = side === 'left' ? pLFoot : pRFoot;
    if (stageTel.prevPlantedFoot && stageTel.prevPlantedSide === side && footPos.y < 0.16) {
      const driftCm = Math.hypot(footPos.x - stageTel.prevPlantedFoot.x, footPos.z - stageTel.prevPlantedFoot.z) * 100;
      if (driftCm > stageTel.footSlideCm && driftCm < 35) stageTel.footSlideCm = driftCm;
    }
    stageTel.prevPlantedSide = side;
    stageTel.prevPlantedFoot = footPos.clone();
  }
  for (const name of TEL_FINGER_BONES) {
    const node = model.humanoid.getNormalizedBoneNode(name);
    if (!node) continue;
    const qNow = node.quaternion;
    let qBase = telFingerBaseQ.get(name);
    if (!qBase) {
      qBase = qNow.clone();
      telFingerBaseQ.set(name, qBase);
    }
    const baseDeg = 2 * Math.acos(Math.min(1, Math.abs(qBase.dot(qNow)))) * 180 / Math.PI;
    const lo = stageTel.fingerMin.get(name);
    const hi = stageTel.fingerMax.get(name);
    if (lo === undefined || baseDeg < lo) stageTel.fingerMin.set(name, baseDeg);
    if (hi === undefined || baseDeg > hi) stageTel.fingerMax.set(name, baseDeg);
  }
  const headNode = model.humanoid.getNormalizedBoneNode('head');
  if (headNode) {
    headNode.getWorldPosition(telHeadW);
    telMouthW.set(telHeadW.x, telHeadW.y - 0.06, telHeadW.z + 0.1);
    let minD = Infinity;
    for (const side of ['left', 'right']) {
      const handNode = model.humanoid.getNormalizedBoneNode(side + 'Hand');
      if (!handNode) continue;
      handNode.getWorldPosition(telHandW);
      const distCm = telHandW.distanceTo(telMouthW) * 100;
      if (distCm < minD) minD = distCm;
      if (distCm < stageTel.minHandMouthCm) stageTel.minHandMouthCm = distCm;
    }
    if (speaking && minD < 8.5) stageTel.faceOccludedFrames++;
  }
  if (performance.now() - stageTel.lastPost < 2000) return;
  const span = name => Math.max(0, (stageTel.spanMax.get(name) ?? 0) - (stageTel.spanMin.get(name) ?? 0));
  const fSpan = name => Math.max(0, (stageTel.fingerMax.get(name) ?? 0) - (stageTel.fingerMin.get(name) ?? 0));
  const now = performance.now();
  const player = vrmEngine.motionPipeline.universalMotion;
  const playingUrl = player?.isPlaying?.() ? (player.getLastUrl?.() || '') : '';
  const urlName = playingUrl ? playingUrl.split('/').pop().split('?')[0].replace(/\.vrma$/i, '') : '';
  const liveVrma = (now < ownUntil && activeMoveName) ? activeMoveName : (now < gestureUntil && activeClipId) ? activeClipId : urlName;
  const liveGestures = new Set(stageTel.gesturesInWindow);
  for (const k in head) if (head[k] > 0) liveGestures.add(k);
  if (now < gestureUntil && lastPlayedKey) liveGestures.add(lastPlayedKey);
  if (now < ownUntil && activeMoveName) liveGestures.add(`move:${activeMoveName}`);
  for (const step of comboQueue) {
    const label = step.name || step.move?.name;
    if (label) liveGestures.add(label);
  }
  const dtAvg = stageTel.frames ? stageTel.dtSum / stageTel.frames : 0;
  const hipsShiftCm = stageTel.hipsMax[0] > -Infinity
    ? Math.hypot(
        stageTel.hipsMax[0] - stageTel.hipsMin[0],
        stageTel.hipsMax[1] - stageTel.hipsMin[1],
        stageTel.hipsMax[2] - stageTel.hipsMin[2],
      ) * 100
    : 0;
  const { posture_summary, posture } = sampleBodyPosture(model);
  const stageKind = isNovaDesktop() ? 'desktop' : isCameraStream ? 'camera' : location.pathname.startsWith('/theater') ? 'theater' : 'studio';
  const payload = {
    fps: dtAvg > 0 ? 1 / dtAvg : 0,
    dt_avg_ms: dtAvg * 1000,
    dt_max_ms: stageTel.dtMax * 1000,
    hitches: stageTel.hitches,
    rig_tier: bindings.size >= 24 ? 'arkit52' : 'stage-3d',
    stage_kind: stageKind,
    motion_writer: vrmEngine.motionPipeline?.getLiveWriter?.() || 'idle',
    foot_ik_weight: vrmEngine.motionPipeline?.footIK?.weight ?? 0,
    locomotion_weight: vrmEngine.motionPipeline?.locomotionWeight ?? 0,
    knee_bend_deg: stageTel.kneeBendDeg,
    pelvis_tilt_deg: span('hips'),
    foot_slide_cm: stageTel.footSlideCm,
    move_queue_depth: comboQueue.length + replyTimers.length,
    face_rig_bindings: bindings.size,
    face_active_channels: stageTel.faceActiveSet.size,
    smile_max: stageTel.smileMax,
    brow_span: stageTel.browSpan,
    blink_count: stageTel.blinkCount,
    neuro_prosody_max: stageTel.neuroProsodyMax,
    face_move_override: stageTel.faceMoveOverride,
    phase: speaking ? 'speaking' : turnPhase,
    emotion: emotion || 'neutral',
    active_gestures: [...liveGestures],
    active_vrma: liveVrma,
    vrma_weight: liveVrma ? 1 : 0,
    head_span_deg: span('head') + 0.5 * span('neck'),
    torso_span_deg: span('spine') + span('chest') + span('upperChest'),
    arms_span_deg: Math.max(span('leftUpperArm') + span('leftLowerArm'), span('rightUpperArm') + span('rightLowerArm')),
    fingers_span_deg: Math.max(
      fSpan('leftThumbProximal') + fSpan('leftIndexProximal') + fSpan('leftIndexIntermediate') + fSpan('leftMiddleProximal'),
      fSpan('rightThumbProximal') + fSpan('rightIndexProximal') + fSpan('rightIndexIntermediate') + fSpan('rightMiddleProximal'),
    ),
    hips_legs_span_deg: Math.max(span('hips'), span('leftUpperLeg'), span('rightUpperLeg')),
    hips_shift_cm: hipsShiftCm,
    max_step_deg: stageTel.maxStepDeg,
    peak_vel_deg_s: stageTel.peakVelDegS,
    snap_count: stageTel.snapCount,
    worst_bone: stageTel.worstBone,
    min_hand_mouth_cm: Number.isFinite(stageTel.minHandMouthCm) ? stageTel.minHandMouthCm : 0,
    face_occluded_frames: stageTel.faceOccludedFrames,
    jaw_open_max: stageTel.jawOpenMax,
    visemes_ok: stageTel.visemesOk,
    visemes_dropped_stale: stageTel.visemesDroppedStale,
    visemes_dropped_not_speaking: stageTel.visemesDroppedNotSpeaking,
    scene: sceneManager.getCurrentSceneId?.() || '',
    camera_shot: currentCameraShot,
    camera_movement: currentCameraMovement,
    facing_deg: currentFacingDeg,
    posture_summary,
    posture,
  };
  resetStageTelemetry(false);
  fetch('/avatar/telemetry', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify(payload),
  }).catch(() => {});
}

export async function startNova() {
  if (!clipsOnly) vrmEngine.pauseOnHidden = false;
  vrmEngine.setEnableIdleFlavor?.(false);
  listenForStudioVisibility();
  if (isNovaDesktop()) {
    window.addEventListener('resize', () => standInWindow());
  }
  if (!clipsOnly) setHeavyPreloadOverride('motion');
  // The empty scene belongs to the story and hides the chat box.
  if (location.pathname.startsWith('/theater') && sceneManager.getCurrentSceneId() === 'void') void sceneManager.setScene('dark', false);
  await dress({ initial: true }).catch(e => console.warn('wardrobe', e));
  const film = await camera_for(new URLSearchParams(location.hash.slice(1)).get('camera'));
  if (!clipsOnly) setInterval(() => vrmEngine.stepIfStalled?.(110), 50);
  vrmEngine.novaPose = (model, dt) => {
    if (model !== vrm) install(model);
    clearVrmPresetsForArkit();
    moveHead(dt);
    const targetH = activeGogoPose ? gogoHeight : 0;
    const nextH = damp(gogoHeightCur, targetH, 10, dt);
    const maxStep = 1.1 * Math.min(dt, 0.05);
    gogoHeightCur += clamp(nextH - gogoHeightCur, -maxStep, maxStep);
    if (Math.abs(gogoHeightCur) > 1e-4 && model?.scene) {
      model.scene.position.y += gogoHeightCur;
    }
  };
  vrmEngine.novaAfterUpdate = (model, dt) => {
    if (model !== vrm) install(model);
    animateHotdog(dt);
    moveFace(dt);
    recordStageTelemetry(model, dt);
  };
  if (clipsOnly) return showClips();
  const snapCanvas = document.createElement('canvas');
  Object.assign(snapCanvas, { width: 512, height: 288 });
  const snapCtx = snapCanvas.getContext('2d', { alpha: false });
  let snapshotBusy = false;
  let lastIdleFlavorMs = performance.now();
  const IDLE_FLAVOR_CLIPS = ['sway', 'look_around', 'stretch'];
  let idleFlavorIdx = 0;
  const uploadSnapshot = () => {
    if (snapshotBusy) return;
    const srcCanvas = vrmEngine.getCanvas?.();
    if (!srcCanvas || !snapCtx) return;
    snapshotBusy = true;
    try {
      const grad = snapCtx.createRadialGradient(256, 128, 24, 256, 144, 304);
      grad.addColorStop(0, '#2a3342');
      grad.addColorStop(1, '#12151b');
      snapCtx.fillStyle = grad;
      snapCtx.fillRect(0, 0, 512, 288);
      snapCtx.drawImage(srcCanvas, 0, 0, 512, 288);
      snapCanvas.toBlob(blob => {
        if (!blob) { snapshotBusy = false; return; }
        const reader = new FileReader();
        reader.onloadend = () => {
          const data_url = typeof reader.result === 'string' ? reader.result : '';
          if (!data_url) { snapshotBusy = false; return; }
          fetch('/avatar/snapshot', {
            method: 'POST',
            headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
            body: JSON.stringify({
              data_url,
              width: 512,
              height: 288,
              scene: sceneManager.getCurrentSceneId?.() || '',
              facing_deg: currentFacingDeg,
              camera_shot: currentCameraShot,
              phase: speaking ? 'speaking' : turnPhase,
              emotion: emotion || 'neutral',
              active_clip: activeMoveName || activeClipId || '',
            }),
          }).catch(() => {}).finally(() => { snapshotBusy = false; });
        };
        reader.onerror = () => { snapshotBusy = false; };
        reader.readAsDataURL(blob);
      }, 'image/jpeg', 0.68);
    } catch {
      snapshotBusy = false;
    }
  };
  let pendingLook = null, initialLook = true;
  vrmEngine.novaFrame = ms => {
    if (pendingLook && vrmEngine.currentVRM) {
      control({ set: pendingLook }, initialLook);
      pendingLook = null;
      initialLook = false;
    }
    if (film) film(ms);
    const streamDue = ms - lastAutoSnapshotMs >= 100;
    if (vrmEngine.currentVRM && (wantSnapshot || streamDue)) {
      wantSnapshot = false;
      lastAutoSnapshotMs = ms;
      uploadSnapshot();
    }
    if (!speaking && turnPhase === 'idle' && !activeGogoPose && !gogoStationary && comboQueue.length === 0 && !vrmEngine.motionPipeline?.universalMotion?.isActive?.() && vrmEngine.currentVRM && ms - Math.max(ownUntil, gestureUntil, lastPlayedAt) > 12000 && ms - lastIdleFlavorMs > 26000) {
      lastIdleFlavorMs = ms;
      const pick = IDLE_FLAVOR_CLIPS[idleFlavorIdx++ % IDLE_FLAVOR_CLIPS.length];
      gesture(pick, 0, { auto: true });
    }
  };
  // All Nova pages share one set of live connections.
  await new Promise(done => {
    const script = document.createElement('script');
    script.src = '/feed.js';
    script.onload = script.onerror = done;
    document.head.append(script);
  });
  const feed = new EventSource('/events');
  feed.onmessage = e => receive(JSON.parse(e.data));
  // After a lost connection, catch up on look changes that were missed.
  let firstOpen = true;
  feed.onerror = () => { firstOpen = false; trouble('offline', true); };
  feed.onopen = () => {
    trouble('offline', false);
    void dress({ firstOpen }).catch(e => console.warn('wardrobe', e));
    firstOpen = false;
  };
  const scheduleBuildMove = (job) => {
    buildingMoveUntil = performance.now() + 6500;
    const started = performance.now();
    const attempt = () => {
      if (turnPhase === 'listening' && performance.now() - started < 250) {
        setTimeout(attempt, 120);
        return;
      }
      const run = () => buildMove(job, vrm).catch(e => console.warn('new move', e)).finally(() => { buildingMoveUntil = 0; });
      if (typeof requestIdleCallback === 'function') requestIdleCallback(run, { timeout: 400 });
      else setTimeout(run, 0);
    };
    attempt();
  };
  const heard = new EventSource('/avatar/voice');
  heard.onmessage = e => {
    const m = JSON.parse(e.data);
    if (m.t === 'stage') {
      const settings = m.set ?? {};
      if (m.snapshot || Object.keys(settings).length) {
        if (window.parent !== window) window.parent.postMessage({
          type: 'nova-stage-look', settings, snapshot: m.snapshot === true,
        }, location.origin);
        pendingLook = m.snapshot ? settings : { ...pendingLook, ...settings };
      }
      if (pendingLook && vrmEngine.currentVRM) {
        control({ set: pendingLook, do: m.do }, initialLook);
        pendingLook = null;
        initialLook = false;
      } else if (m.do) control({ do: m.do });
    }
    else if (m.t === 'snapshot') wantSnapshot = true;
    else if (m.t === 'moves') learn(m.moves);
    else if (m.t === 'build') {
      if (m.spec?.poses && !m.trial && !activeGogoPose && !vrmEngine.motionPipeline?.universalMotion?.isActive?.()) {
        vrmEngine.mannequin?.playPoseSequence?.(m.spec);
      }
      if (isCameraStream) setTimeout(() => scheduleBuildMove(m), 400);
      else scheduleBuildMove(m);
    }
    else voice(m);
  };
  heard.onopen = () => { catchUp().catch(e => console.warn('moves', e)); };
  if (!isCameraStream && !isNovaDesktop() && !clipsOnly) {
    let pendingCamSet = {};
    let camPushTimer = null;
    const queueCamPush = patch => {
      Object.assign(pendingCamSet, patch);
      if (camPushTimer !== null) clearTimeout(camPushTimer);
      camPushTimer = setTimeout(() => {
        const setPayload = pendingCamSet;
        pendingCamSet = {};
        camPushTimer = null;
        lastLocalCamPushAt = performance.now();
        fetch('/avatar/stage', {
          method: 'POST',
          headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
          body: JSON.stringify({ set: setPayload }),
        }).catch(() => {});
      }, 120);
    };
    window.addEventListener('nova-camera-pitch-saved', ev => {
      const { pitch, distance } = ev?.detail || {};
      const patch = {};
      if (Number.isFinite(pitch)) patch.cam_pitch = Math.round(pitch * 1000) / 1000;
      if (Number.isFinite(distance)) patch.cam_dist = Math.round(distance * 1000) / 1000;
      if (Object.keys(patch).length) queueCamPush(patch);
    });
    window.addEventListener('camera-y-offset-change', ev => {
      if (ev?.detail?.persist === false) return;
      const y = Number(ev?.detail?.offset);
      if (Number.isFinite(y)) queueCamPush({ cam_y: Math.round(y * 1000) / 1000 });
    });
    let turnPushTimer = null;
    window.addEventListener('nova-body-yaw-saved', ev => {
      const yawRad = Number(ev?.detail?.yawRad);
      if (!Number.isFinite(yawRad)) return;
      const deg = Math.max(-180, Math.min(180, Math.round((yawRad * 180) / Math.PI)));
      if (turnPushTimer !== null) clearTimeout(turnPushTimer);
      turnPushTimer = setTimeout(() => {
        turnPushTimer = null;
        lastLocalTurnPushAt = performance.now();
        fetch('/avatar/stage', {
          method: 'POST',
          headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
          body: JSON.stringify({ set: { turn_deg: deg }, do: { turn_deg: deg } }),
        }).catch(() => {});
      }, 120);
    });
  }
  const look = await fetch('/avatar/stage', { cache: 'no-store' }).then(r => r.json()).catch(() => ({}));
  const settle = setInterval(() => { if (vrmEngine.currentVRM) { clearInterval(settle); control({ set: look }, true); } }, 200);
  vrmEngine.onOutfitChange(() => { bodyNow = ''; if (vrm) applyBody(); });
  window.nova = { receive, voice, stats, gesture, expression, faceRecipe: applyFaceRecipe, control, mannequin: vrmEngine.mannequin, vrmEngine, makeMove, visible: () => (currentManifest?.all_meshes ?? []).filter(n => sceneMeshes.get(normMesh(n))?.some(x => x.visible)), get face() { return bindings.size; } };
}
