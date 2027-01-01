// Nova's driver for this stage. It listens to Nova's events and gives the engine her voice, clothes,
// face and gestures. The wardrobe, face and camera parts come from Nova's own avatar page.
import { buildMove, makeClip, makeMove } from './moves';
import { withoutCues } from './cues';
import { FaceLayer } from './moves/faceLayer.js';
import * as THREE from 'three';
import { vrmEngine } from '@/core/vrmEngine';
import { sceneManager } from '@/core/scene/sceneManager';
import { setHeavyPreloadOverride } from '@/lib/heavyPreload';
import { AsyncChunkQueue } from '@/director/hostAudio';
import { APP_CONFIG } from '@/config';
import { loadDevDrawerSettings, storeDevDrawerSettings } from '@/components/dev-drawer/storage';
import { saveLook, setLook } from './look';
import { isNovaDesktop } from './mode';
import { dangle } from './dangle';
import { motionAssetManager } from '@/motion/pipeline/motionAssetManager';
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
  for (const mName of (manifest.all_meshes || [])) {
    const key = normMesh(mName);
    const objs = sceneMeshes.get(key);
    if (!objs) continue;
    const visible = visSet.has(key);
    for (const obj of objs) obj.visible = visible;
  }

  // Reset managed blendshapes before applying rules & sliders
  const managedSk = new Set();
  for (const rule of (manifest.fit_rules || [])) {
    for (const sk of Object.keys(rule.blendshapes || {})) managedSk.add(sk);
  }
  for (const ctrl of allControls) {
    if (ctrl.blendshape) managedSk.add(ctrl.blendshape);
    if (ctrl.blendshapes) for (const sk of Object.keys(ctrl.blendshapes)) managedSk.add(sk);
    if (ctrl.bipolar) for (const sk of ctrl.bipolar) managedSk.add(sk);
  }
  for (const sk of managedSk) setAllShapeKey(sk, 0);

  for (const rule of (manifest.fit_rules || [])) {
    if (values[rule.when_key] === rule.equals) {
      for (const [sk, w] of Object.entries(rule.blendshapes || {})) setAllShapeKey(sk, w);
    }
  }
  for (const ctrl of allControls) {
    const val = values[ctrl.key];
    if (ctrl.type === 'toggle' && val === true && ctrl.blendshapes) {
      for (const [sk, w] of Object.entries(ctrl.blendshapes)) setAllShapeKey(sk, w);
    } else if (ctrl.type === 'slider') {
      const num = Number(val ?? 0);
      if (ctrl.blendshape) setAllShapeKey(ctrl.blendshape, num);
      if (ctrl.bipolar && ctrl.bipolar.length === 2) {
        const [negSk, posSk] = ctrl.bipolar;
        setAllShapeKey(negSk, clamp((.5 - num) * 2, 0, 1));
        setAllShapeKey(posSk, clamp((num - .5) * 2, 0, 1));
      }
      if (ctrl.hue_meshes) applyHueShift(ctrl.hue_meshes, ctrl.hue_slots || null, num);
    } else if (ctrl.type === 'select') {
      const opt = (ctrl.options || []).find(o => o.id === val);
      if (opt?.textures) {
        for (const t of opt.textures) {
          if (!t?.file) continue;
          applyMaterialTexture(t.mesh, t.slot, `/avatar/assets/${encodeURIComponent(manifest.id)}/textures/${encodeURIComponent(t.file)}`);
        }
      }
    }
  }

  vrchatFaceOverride = typeof values.vrchat_face === 'string' ? values.vrchat_face : 'auto';
}

const bindings = new Map(), meshMorphs = new Map();
function install(model) {
  vrm = model;
  for (const m of [sceneMeshes, meshShapeKeys, baselineMaterials, bindings, meshMorphs]) m.clear();
  const push = (map, key, value) => { if (!map.has(key)) map.set(key, []); map.get(key).push(value); };
  for (const e of vrm.expressionManager?.expressions ?? []) e.overrideMouth = 'none';
  vrm.scene.traverse(obj => {
    const part = obj.isMesh && obj.parent?.name && !obj.parent.isScene && obj.name.startsWith(obj.parent.name + '_');
    if (obj.name && !part) push(sceneMeshes, normMesh(obj.name), obj);
    if (!obj.isMesh) return;
    for (const mat of [obj.material].flat())
      if (mat && !baselineMaterials.has(mat.uuid)) baselineMaterials.set(mat.uuid, { map: mat.map || null, color: mat.color?.clone() ?? null });
    if (!obj.morphTargetDictionary || !obj.morphTargetInfluences) return;
    const owner = normMesh(part ? obj.parent.name : obj.name);
    if (!meshShapeKeys.has(owner)) meshShapeKeys.set(owner, new Map());
    for (const [key, index] of Object.entries(obj.morphTargetDictionary)) {
      push(meshMorphs, key, { influences: obj.morphTargetInfluences, index });
      push(meshShapeKeys.get(owner), key, { influences: obj.morphTargetInfluences, index });
    }
  });
  for (const name of ARKIT_52) for (const n of [name, name[0].toUpperCase() + name.slice(1)]) {
    if (bindings.has(name)) break;
    if (vrm.expressionManager?.getExpression?.(n)) bindings.set(name, v => vrm.expressionManager.setValue(n, v));
    else if (meshMorphs.has(n)) bindings.set(name, v => { for (const { influences, index } of meshMorphs.get(n)) influences[index] = v; });
  }
  faces = new FaceLayer(vrm);
  dangle(vrm);
  applyWardrobe(currentManifest, currentValues);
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
function expression(name) {
  emotion = String(name || 'neutral').toLowerCase();
  faceUntil = performance.now() + 4000;
  if (vrm && bindings.size < 24) vrmEngine.setExpression(preset = presets[emotion] ?? 'neutral');
}
function moveFace(dt) {
  if (!speaking && performance.now() > faceUntil) emotion = 'neutral';
  const goal = feel[emotion] ?? {};
  for (const k in affect) affect[k] = damp(affect[k], goal[k] ?? 0, 6, dt);
  for (const k in look) look[k] = damp(look[k], goal[k] ?? 0, 6, dt);
  look.laugh = damp(look.laugh, head.laugh > 0 ? 1 : 0, 7, dt);
  const live = speaking && performance.now() - faceAt < 200;
  const player = vrmEngine.motionPipeline.universalMotion;
  faces.update(dt, looks.list, player.getLastUrl() === looks.url ? player.getPlayback()?.time ?? null : null, speaking);
  for (let i = 0; i < 52; i++) morphState[i] = damp(morphState[i], live ? morphTarget[i] : 0, 26, dt);
  for (const k in mouth) mouth[k] = damp(mouth[k], live && viseme === k ? weight : 0, 24, dt);
  if (bindings.size < 24) {
    for (const k in mouth) vrm.expressionManager?.setValue(k, mouth[k]);
    // One mood shape moves this whole face, so it makes room while a move shows a face of its own, and goes when the mood is over.
    const wanted = Math.max(faces.over.mouth, faces.over.eyes) > .3 ? 'neutral' : presets[emotion] ?? 'neutral';
    if (wanted !== preset) vrmEngine.setExpression(preset = wanted);
    return;
  }
  {
    const m = name => morphState[ARKIT_IDX[name]];
    const rawJaw = Math.max(m('jawOpen') * 1.35, weight * .9) * (1 - m('mouthClose') * .65);
    const openDuck = clamp(1 - .55 * clamp(rawJaw, 0, 1), 0, 1);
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

    // Conversational emotion expressions
    if (affect.happy > .05 || laugh > .01) {
      const h = Math.max(affect.happy, .85 * laugh);
      bump('mouthSmileLeft', h * .78 * openDuck);
      bump('mouthSmileRight', h * .78 * openDuck);
      bump('cheekSquintLeft', h * .65 * blinkDuck);
      bump('cheekSquintRight', h * .65 * blinkDuck);
      bump('browInnerUp', h * .28);
    }
    if (tease > .01) {
      bump('mouthSmileLeft', .68 * tease * openDuck);
      bump('mouthSmileRight', .32 * tease * openDuck);
      bump('eyeSquintLeft', .55 * tease * blinkDuck);
      bump('browOuterUpRight', .45 * tease);
    }
    if (affect.sad > .05) {
      bump('browInnerUp', affect.sad * .82);
      bump('mouthFrownLeft', affect.sad * .65 * openDuck);
      bump('mouthFrownRight', affect.sad * .65 * openDuck);
    }
    if (affect.angry > .05 || annoy > .01) {
      const a = Math.max(affect.angry, .65 * annoy);
      bump('browDownLeft', a * .8);
      bump('browDownRight', a * .8);
      bump('eyeSquintLeft', a * .45 * blinkDuck);
      bump('eyeSquintRight', a * .45 * blinkDuck);
      bump('mouthFrownLeft', a * .4 * openDuck);
      bump('mouthFrownRight', a * .4 * openDuck);
    }
    if (affect.surprised > .05) {
      bump('eyeWideLeft', affect.surprised * .85 * blinkDuck);
      bump('eyeWideRight', affect.surprised * .85 * blinkDuck);
      bump('browInnerUp', affect.surprised * .75);
      bump('browOuterUpLeft', affect.surprised * .75);
      bump('browOuterUpRight', affect.surprised * .75);
      bump('jawOpen', affect.surprised * .32);
    }
    if (shy > .01) {
      bump('mouthSmileLeft', .38 * shy * openDuck);
      bump('mouthSmileRight', .38 * shy * openDuck);
      bump('browInnerUp', .42 * shy);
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

    for (let i = 0; i < 52; i++) {
      const n = ARKIT_52[i];
      const val = (n === 'eyeBlinkLeft' || n === 'eyeBlinkRight')
        ? add[i]
        : Math.max(morphState[i], said[i], add[i], faces.standard[n] ?? 0);
      const setter = bindings.get(n);
      if (setter) setter(clamp(val, 0, 1));
    }
  }
}

// Gestures. Head moves go on top of whatever the body does; the rest are clips for the upper body.
const clips = {
  wave: ['singleHandWave', 'waving'], present: ['explainPoint', 'detailNarrate'], point: ['explainPoint'], think: ['fistThinking', 'thinking'],
  bow: ['bowSalute'], victory: ['cheerUp'], cheer: ['cheerUp'], dance: ['rumbaDance'], stretch: ['relaxStretch'], slump: ['sleepyNod'], hug: ['handHeart'], heart: ['handHeart'],
};
const whole = new Set(['bow', 'dance', 'stretch', 'slump']);
const head = { nod: 0, shake: 0, laugh: 0, shrug: 0, sigh: 0 };
const span = { nod: 1.1, shake: 1.2, laugh: 1.8, shrug: 1.5, sigh: 1.6 };
const alias = { laugh_hard: 'laugh', scoff: 'laugh', gasp: 'sigh', dismiss: 'shake' };
function gesture(raw, tries = 0) {
  const name = alias[raw] ?? raw;
  if (name in head) { head[name] = span[name]; if (name === 'laugh') faceUntil = performance.now() + 2200; return; }
  const list = clips[name], own = learned.get(name);
  // A new line clears the clip that is playing, so a gesture on its first words waits for the body to start.
  const wait = line && !line.moving ? 250 : line ? Math.max(0, line.moving + 350 - performance.now()) : 0;
  if ((list || own) && wait > 0 && tries < 12) return void setTimeout(() => gesture(raw, tries + 1), wait);
  if (own) return perform(own);
  // Her own move says it all; a stock gesture would cut it off.
  if (performance.now() < ownUntil) return;
  if (list) {
    gestureUntil = performance.now() + 1400;
    vrmEngine.playMotion(list[Math.floor(Math.random() * list.length)], { loop: false, fadeDuration: .45, mask: whole.has(name) ? 'all' : 'upperBody' })
      .catch(e => console.warn('gesture', name, e));
  }
}
// Moves made from a description. Nova keeps the files; this is her list of them.
const learned = new Map();
let round = 0, ownUntil = 0, gestureUntil = 0, upNext = 0, onStage = null;
const MOVES = '/avatar/animations/', fileOf = move => `${MOVES}${move.name}.vrma?v=${move.made}`;
function learn(moves) {
  learned.clear();
  for (const m of moves ?? []) learned.set(m.name, m);
  // Nearly every reply brings a new move. Files that Nova no longer has will not play again, so they
  // must not pile up here. The one that plays now goes with the next list.
  const player = vrmEngine.motionPipeline.universalMotion, keep = new Set([...learned.values()].map(fileOf));
  if (player.getLastUrl()) keep.add(player.getLastUrl());
  player.release(motionAssetManager.forget(MOVES, keep));
}
async function catchUp() {
  const { moves, job } = await fetch('/avatar/moves', { cache: 'no-store' }).then(r => r.json());
  learn(moves);
  if (job?.step === 'building') await buildMove(job, vrm);
}
// Her voice starts and ends in the middle of a move or stock gesture, so let it finish unless interrupted.
vrmEngine.chatDirector.keepMotion = () => performance.now() < Math.max(ownUntil, gestureUntil);
/** Tells Nova whether the move that played reached its end, once for each time it plays. */
function ended(finished) {
  if (!onStage) return;
  const { name, timer } = onStage;
  clearTimeout(timer);
  onStage = null;
  if (clipsOnly) return window.parent.postMessage({ type: 'nova-clip-over', name, finished }, location.origin);
  fetch(`/avatar/moves/${encodeURIComponent(name)}/played`, { method: 'POST', body: JSON.stringify({ finished }), headers: { 'content-type': 'application/json', 'x-vtuber': '1' } }).catch(() => {});
}
function perform(move) {
  clearTimeout(upNext);
  // Every line she says brings a move of its own. One that is still going finishes first, and flows into the next.
  const left = ownUntil - 500 - performance.now();
  if (move.auto && left > 0 && left < 4000) { upNext = setTimeout(() => { ownUntil = 0; perform(move); }, left); return; }
  ended(false);
  const url = fileOf(move), mine = ++round;
  looks = { list: move.looks, url };
  ownUntil = performance.now() + move.seconds * 1000;
  vrmEngine.playMotion(url, { loop: move.loop, fadeDuration: left > 0 ? 1.1 : .5, enableFootIK: true }).then(({ duration }) => {
    // Fast parts get more time than was asked for, so the file knows best.
    if (mine === round && !move.loop) ownUntil = performance.now() + (duration || move.seconds) * 1000;
    // In the last part she only stands still, and the next move may begin there. Any other clip in between cut this one short.
    const long = move.loop ? move.seconds : (duration || move.seconds) - .65;
    if (mine === round) onStage = { name: move.name, timer: setTimeout(() => ended(vrmEngine.motionPipeline.universalMotion.getLastUrl() === url), long * 1000) };
    if (move.face) { expression(move.face); faceUntil = performance.now() + (move.looks?.at(-1)?.t ?? move.seconds) * 1000; }
    // A repeating move goes on for a while, then she stands still again.
    const player = vrmEngine.motionPipeline.universalMotion;
    if (move.loop) setTimeout(() => { if (mine === round && player.isPlaying() && player.getLastUrl() === url) vrmEngine.stopMotion(); }, Math.max(12, move.seconds * 3) * 1000);
  }).catch(e => {
    console.warn('move', move.name, e);
    if (clipsOnly) window.parent.postMessage({ type: 'nova-clip-failed', name: move.name, error: String(e?.message ?? e) }, location.origin);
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
function moveHead(dt) {
  const at = {};
  for (const k in head) { head[k] = Math.max(0, head[k] - dt); const u = 1 - head[k] / span[k]; at[k] = head[k] ? { u, e: Math.sin(Math.PI * u) } : { u: 0, e: 0 }; }
  const wave = (k, n) => Math.sin(at[k].u * Math.PI * 2 * n) * at[k].e;
  add('head', .24 * Math.abs(wave('nod', 1)) + .05 * wave('laugh', 5) - .1 * at.laugh.e + .16 * at.sigh.e, .3 * wave('shake', 2), .1 * at.shrug.e);
  add('neck', .1 * Math.abs(wave('nod', 1)) + .06 * at.sigh.e, .12 * wave('shake', 2), 0);
  add('upperChest', .035 * wave('laugh', 5) + .07 * at.sigh.e, 0, 0);
  const up = .32 * at.shrug.e + .04 * Math.abs(wave('laugh', 5));
  add('leftShoulder', 0, 0, up); add('rightShoulder', 0, 0, -up);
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
      vrmEngine.speakAudio({ sampleRate: m.rate, chunks: line.queue }, { motion: true, lipsync: false, audible: false, hostClock: true, onAudibleStart: () => { stats.started = performance.now(); if (line) line.moving = stats.started; } })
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
  if (/playful|cheeky|smug|sassy|sarcastic|wry|mischievous/.test(s)) return 'teasing';
  if (/amused|happy|glad|warm|joy|cheer/.test(s)) return 'happy';
  if (/hyped|excited|pumped|eager/.test(s)) return 'excited';
  if (/wistful|sad|melancholy|lonely|down|hurt/.test(s)) return 'sad';
  if (/salty|annoyed|unimpressed|skeptical|dry|deadpan/.test(s)) return 'annoyed';
  if (/angry|mad|furious|defensive/.test(s)) return 'angry';
  if (/curious|surprised|alert|shocked|intrigued/.test(s)) return 'surprised';
  if (/shy|flustered|awkward/.test(s)) return 'shy';
  if (/chill|calm|relaxed|attentive|ready/.test(s)) return 'calm';
  return null;
}

let thinkingSince = 0, spokeSince = 0;
function state(name) { if (name === 'thinking') thinkingSince = performance.now(); if (!speaking) vrmEngine.setTurnState(name); }
let endTimer = 0, laterMood = null;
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
    case 'voice_start': endPageReply(); state('listening'); break;
    case 'voice_end': case 'voice_discard': state('idle'); break;
    case 'user_turn': endPageReply(); state('thinking'); break;
    case 'llm_error': state('idle'); break;
    case 'thought': laterMood = data?.mood?.label ? moodLabelToExpr(data.mood.label) : null; break;
    case 'speech_start': spokeSince = performance.now(); clearTimeout(endTimer); speaking = true; break;
    case 'speech_viseme': {
      if (Date.now() / 1000 - wall > .95) break;
      faceAt = performance.now();
      viseme = data.viseme in mouth ? data.viseme : '';
      weight = viseme ? clamp(data.weight, 0, 1) : 0;
      if (data.morphs?.length === 52) for (let i = 0; i < 52; i++) morphTarget[i] = clamp(data.morphs[i], 0, 1);
      else morphTarget.fill(0);
      break;
    }
    case 'speech_end':
      speaking = false;
      // A line without sound, for example while her voice is off, never moves the body, so nothing else ends the turn.
      if (!line && !vrmEngine.chatDirector.speaking && thinkingSince < spokeSince) state('idle');
      faceUntil = performance.now() + 4000;
      clearTimeout(endTimer);
      endTimer = setTimeout(() => { if (laterMood) expression(laterMood); }, 4000);
      break;
    case 'speech_cancel': case 'turn_cancel': case 'session_end':
      speaking = false;
      clearTimeout(upNext);
      ownUntil = 0;
      gestureUntil = 0;
      looks = null;
      faceUntil = 0;
      ended(false);
      stopLine(true);
      vrmEngine.stopMotion?.(.28);
      state('idle');
      break;
    case 'avatar_state':
      if (data.allowed !== true || !data.cmd) break;
      if (data.cmd.op === 'expression') expression(data.cmd.emotion);
      else if (data.cmd.op === 'gesture') gesture(data.cmd.name.toLowerCase());
      break;
    case 'avatar_changed': if (data?.manifest) void dress(data.active_id !== currentAvatarId); break;
    case 'avatar_options':
      if (data?.values && (!data.active_id || data.active_id === currentAvatarId)) {
        currentValues = { ...currentValues, ...data.values };
        shareLook();
        applyWardrobe(currentManifest, currentValues);
      }
      break;
  }
}
async function dress(reload) {
  const c = await (await fetch('/avatar/catalog', { cache: 'no-store' })).json();
  currentAvatarId = c.active_id;
  currentManifest = c.manifest ?? null;
  currentValues = { ...(currentManifest?.defaults || {}), ...(c.values || {}) };
  shareLook();
  adoptOldBody();
  if (reload) await vrmEngine.swapOutfit(`/avatar/model.vrm?id=${encodeURIComponent(c.active_id)}`, 'custom.vrm');
  else applyWardrobe(currentManifest, currentValues);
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

// Settings and moves from the control page. Every open stage gets the same ones.
function control({ set = {}, do: act = {} }, first) {
  // On the desktop she has no scene behind her, and the user frames her with the window and the wheel.
  if (isNovaDesktop()) {
    set = { ...set, scene: null, shot: null };
    act = { ...act, move: null };
    if (first) standInWindow();
  }
  if (set.scene) void sceneManager.setScene(set.scene, false);
  if (set.time) vrmEngine.setEnvironmentTime(set.time);
  if (set.light) vrmEngine.setGlobalLight(set.light);
  if ('wind' in set) vrmEngine.setStoryWind(set.wind);
  if ('gaze' in set) vrmEngine.setEnableGaze(set.gaze);
  if ('turn' in set) vrmEngine.setEnableBodyTurn(set.turn);
  if (set.shot) void (set.shot === 'default' ? vrmEngine.resetCamera() : vrmEngine.transitionCamera({ shot: set.shot, durationSec: first ? .3 : 1.2 }));
  if (act.move) void vrmEngine.transitionCamera({ shot: 'medium', movement: act.move, durationSec: 5 }).then(() => vrmEngine.resetCamera());
  if (act.expression) expression(act.expression);
  if (act.gesture) gesture(act.gesture);
  if (learned.has(act.clip)) perform(learned.get(act.clip));
  else if (act.clip) vrmEngine.playMotion(act.clip, { loop: false, fadeDuration: .45 }).catch(e => console.warn('clip', act.clip, e));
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
  const post = chunk => {
    const body = new Uint8Array(chunk.byteLength);
    chunk.copyTo(body);
    waiting++;
    // In order: each picture builds on the one before it.
    queue = queue.then(async () => {
      if (ended) return;
      const r = await fetch('/avatar/picture', { method: 'POST', body, headers: {
        'content-type': 'application/octet-stream', 'x-vtuber': '1', 'x-camera': token, 'x-keyframe': chunk.type === 'key' ? '1' : '0' } });
      if (r.status === 410) ended = true;
      else if (!r.ok || (await r.json()).keyframe) wantKey = true;
    }).catch(() => { wantKey = true; }).finally(() => { waiting--; });
  };
  const encoder = new VideoEncoder({ output: post, error: e => { console.error(e); ended = true; } });
  encoder.configure({ codec: 'vp8', width, height, bitrate: 2_500_000, framerate: fps, latencyMode: 'realtime' });
  return ms => {
    if (ended || ms + 1 < due) return;
    // Skip a picture before encoding when sending falls behind; later ones never miss their base.
    if (waiting > 4 || encoder.encodeQueueSize > 2) return;
    due = Math.max(due + 1000 / fps, ms);
    ink.fillStyle = wall;
    ink.fillRect(0, 0, width, height);
    ink.drawImage(vrmEngine.getCanvas(), 0, 0, width, height);
    const frame = new VideoFrame(picture, { timestamp: Math.round(ms * 1000) });
    encoder.encode(frame, { keyFrame: wantKey || count % (fps * 10) === 0 });
    frame.close();
    wantKey = false;
    count++;
  };
}

let visibilityListening = false;
function listenForStudioVisibility() {
  if (visibilityListening || window.parent === window) return;
  visibilityListening = true;
  let pausedByStudio = false, previousHostPaused = false, pauseGuard = null;
  window.addEventListener('message', event => {
    if (event.origin !== location.origin || event.source !== window.parent || event.data?.type !== 'nova-stage-visibility' || typeof event.data.active !== 'boolean') return;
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
      if (!document.hidden) vrmEngine.resumeRendering();
    }
  });
  // The parent may have sent the initial state before this module loaded.
  window.parent.postMessage({ type: 'nova-stage-request-visibility' }, location.origin);
}

export async function startNova() {
  listenForStudioVisibility();
  if (!clipsOnly) setHeavyPreloadOverride('motion');
  // The empty scene belongs to the story and hides the chat box.
  if (location.pathname.startsWith('/theater') && sceneManager.getCurrentSceneId() === 'void') void sceneManager.setScene('dark', false);
  await dress(false).catch(e => console.warn('wardrobe', e));
  const film = await camera_for(new URLSearchParams(location.hash.slice(1)).get('camera'));
  vrmEngine.novaPose = (model, dt) => {
    if (model !== vrm) install(model);
    moveFace(dt);
    moveHead(dt);
  };
  if (clipsOnly) return showClips();
  if (film) vrmEngine.novaFrame = film;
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
  let lost = false;
  feed.onerror = () => { lost = true; trouble('offline', true); };
  feed.onopen = () => { trouble('offline', false); if (lost) { lost = false; const was = currentAvatarId; void dress(false).then(() => { if (currentAvatarId !== was) return dress(true); }).catch(() => {}); } };
  const heard = new EventSource('/avatar/voice');
  heard.onmessage = e => {
    const m = JSON.parse(e.data);
    if (m.t === 'stage') control(m);
    else if (m.t === 'moves') learn(m.moves);
    else if (m.t === 'build') buildMove(m, vrm).catch(e => console.warn('new move', e));
    else voice(m);
  };
  heard.onopen = () => { catchUp().catch(e => console.warn('moves', e)); };
  const look = await fetch('/avatar/stage', { cache: 'no-store' }).then(r => r.json()).catch(() => ({}));
  const settle = setInterval(() => { if (vrmEngine.currentVRM) { clearInterval(settle); control({ set: look }, true); } }, 200);
  vrmEngine.onOutfitChange(() => { bodyNow = ''; if (vrm) applyBody(); });
  window.nova = { receive, voice, stats, gesture, expression, vrmEngine, makeMove, visible: () => (currentManifest?.all_meshes ?? []).filter(n => sceneMeshes.get(normMesh(n))?.some(x => x.visible)), get face() { return bindings.size; } };
}
