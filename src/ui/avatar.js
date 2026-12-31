import * as THREE from '/avatar/vendor.js';
const { OrbitControls, GLTFLoader, VRMLoaderPlugin, VRMUtils, VRMAnimationLoaderPlugin, createVRMAnimationClip } = THREE;

const $ = id => document.getElementById(id);
const studio = document.documentElement.classList.contains('studio');
const now = () => performance.now() / 1000;
const { clamp, damp, smoothstep } = THREE.MathUtils;
const { sin, PI } = Math;
const canvas = document.querySelector('canvas');
const renderer = new THREE.WebGLRenderer({ canvas, alpha: true, antialias: true });
renderer.setClearColor(0, 0);
renderer.setPixelRatio(Math.min(devicePixelRatio, 1.5));
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(29, 1, 0.01, 100);
const controls = studio ? new OrbitControls(camera, canvas) : null;
const key = new THREE.DirectionalLight(0xfff4ed, 1.25);
key.position.set(-1.8, 2.6, 3.8);
const rim = new THREE.DirectionalLight(0xc3deff, 0.7);
rim.position.set(2, 2, -3);
scene.add(key, rim, new THREE.HemisphereLight(0xffffff, 0xdbdbea, 0.92));
const gaze = new THREE.Object3D();
scene.add(gaze);
let vrm, modelName, height, head, floor, facing;
const presets = { bust: 0.38, half: 0.76, full: 1.13 };
let preset = new URLSearchParams(location.search).get('cam');
if (!Object.hasOwn(presets, preset)) preset = 'half';

const tuning = { spring_stiffness: 1, talk_amplitude: 1, gesture_amplitude: 1, idle_sway: 1 };
const tuningPresets = {
  calm: { spring_stiffness: 0.7, talk_amplitude: 0.65, gesture_amplitude: 0.75, idle_sway: 0.75 },
  balanced: { spring_stiffness: 1, talk_amplitude: 1, gesture_amplitude: 1, idle_sway: 1 },
  lively: { spring_stiffness: 1.25, talk_amplitude: 1.35, gesture_amplitude: 1.25, idle_sway: 1.2 },
  snappy: { spring_stiffness: 1.6, talk_amplitude: 1.25, gesture_amplitude: 1.2, idle_sway: 1 },
};
let tunePostTimer = null;
function applyTuning(data) {
  if (!data) return;
  if (Number.isFinite(data.spring_stiffness)) tuning.spring_stiffness = clamp(data.spring_stiffness, .35, 2.5);
  if (Number.isFinite(data.talk_amplitude)) tuning.talk_amplitude = clamp(data.talk_amplitude, 0, 2.2);
  if (Number.isFinite(data.gesture_amplitude)) tuning.gesture_amplitude = clamp(data.gesture_amplitude, .2, 2);
  if (Number.isFinite(data.idle_sway)) tuning.idle_sway = clamp(data.idle_sway, 0, 2);
  if (!studio) return;
  const map = [
    ['tune-spring', 'val-spring', tuning.spring_stiffness],
    ['tune-talk', 'val-talk', tuning.talk_amplitude],
    ['tune-gesture', 'val-gesture', tuning.gesture_amplitude],
    ['tune-sway', 'val-sway', tuning.idle_sway],
  ];
  for (const [inId, outId, val] of map) {
    const inp = $(inId);
    const out = $(outId);
    if (inp) inp.value = String(val);
    if (out) out.textContent = `${val.toFixed(2)}x`;
  }
  const presetsEl = $('tune-presets');
  if (presetsEl) {
    for (const btn of presetsEl.children) {
      const p = tuningPresets[btn.textContent];
      const match = p && Math.abs(p.spring_stiffness - tuning.spring_stiffness) < .03
        && Math.abs(p.talk_amplitude - tuning.talk_amplitude) < .03
        && Math.abs(p.gesture_amplitude - tuning.gesture_amplitude) < .03
        && Math.abs(p.idle_sway - tuning.idle_sway) < .03;
      btn.setAttribute('aria-pressed', Boolean(match));
    }
  }
}
function pushTuning(patch) {
  applyTuning(patch);
  clearTimeout(tunePostTimer);
  tunePostTimer = setTimeout(() => {
    fetch('/avatar/tuning', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
      body: JSON.stringify(tuning),
    }).catch(() => {});
  }, 80);
}

function frame(name) {
  preset = name;
  highlight('cameras', name);
  if (!vrm) return;
  const span = height * presets[name];
  const y = name === 'full' ? floor + height / 2 : floor + height * 1.035 - span / 2;
  const distance = Math.max(span, height * (name === 'full' ? 0.5 : 0.32) / camera.aspect)
    / (2 * Math.tan(camera.fov * PI / 360));
  camera.position.set(head.x, y, head.z + distance);
  camera.lookAt(head.x, y, head.z);
  controls?.target.set(head.x, y, head.z);
  controls?.update();
}
const resize = new ResizeObserver(() => {
  const { clientWidth: w, clientHeight: h } = canvas;
  if (!w || !h) return;
  renderer.setSize(w, h, false);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
  frame(preset);
});
resize.observe(canvas);

// Only animate normalized bones. Accumulate targets per frame and advance a critically-damped
// 2nd-order spring so switching poses, gestures, or speech phrases never snaps or jerks.
const bones = new Map();
const delta = new THREE.Quaternion(), angles = new THREE.Euler();
const frameTargets = new Map();
const springPose = new Map();
const hipsTarget = { x: 0, y: 0, z: 0 };
const hipsSpring = { x: 0, y: 0, z: 0, vx: 0, vy: 0, vz: 0 };

function rotate(name, x, y, z) {
  let tgt = frameTargets.get(name);
  if (!tgt) {
    tgt = { x: 0, y: 0, z: 0 };
    frameTargets.set(name, tgt);
  }
  tgt.x += x;
  tgt.y += y;
  tgt.z += z;
}
function addHipsOffset(x, y, z) {
  hipsTarget.x += x;
  hipsTarget.y += y;
  hipsTarget.z += z;
}
function stepSpring1D(val, vel, target, omega, dt) {
  const f = 1 + 2 * dt * omega;
  const oo = omega * omega;
  const hoo = dt * oo;
  const hhoo = dt * hoo;
  const detInv = 1 / (f + hhoo);
  const nextVal = (f * val + dt * vel + hhoo * target) * detInv;
  const nextVel = (vel + hoo * (target - val)) * detInv;
  return [nextVal, nextVel];
}
function boneOmega(name) {
  if (name === 'head' || name === 'neck') return 9.5;
  if (name.includes('Thumb') || name.includes('Index') || name.includes('Middle') || name.includes('Ring') || name.includes('Little')) return 11;
  if (name.includes('Arm') || name.includes('Hand') || name.includes('Shoulder')) return 7.2;
  return 6.2;
}
const clipQ = new THREE.Quaternion(), clipP = new THREE.Vector3();
const vrmaRaw = new Map(), vrmaLibrary = new Map(), clipLayers = [];
function stepClips(dt) {
  for (let i = clipLayers.length - 1; i >= 0; i--) {
    const layer = clipLayers[i];
    layer.elapsed += dt;
    const dur = layer.compiled.duration;
    let tgt = 0;
    if (!layer.stopping) {
      if (layer.loop) tgt = 1;
      else tgt = layer.elapsed < dur - .48 ? 1 : 0;
    }
    const [nextW, nextVel] = stepSpring1D(layer.weight, layer.vel, tgt, 7.5, dt);
    layer.weight = clamp(nextW, 0, 1);
    layer.vel = nextVel;
    if ((layer.stopping || (!layer.loop && layer.elapsed >= dur)) && layer.weight <= .005 && Math.abs(layer.vel) < .05) {
      clipLayers.splice(i, 1);
      if (studio && clipLayers.length === 0) {
        highlight('emotes', '');
        $('stop').hidden = true;
      }
    }
  }
}
function applySpringRig(dt) {
  for (const name of bones.keys()) {
    const tgt = frameTargets.get(name) ?? { x: 0, y: 0, z: 0 };
    let st = springPose.get(name);
    if (!st) {
      st = { x: tgt.x, y: tgt.y, z: tgt.z, vx: 0, vy: 0, vz: 0 };
      springPose.set(name, st);
    } else {
      // Preserve short speech beats even at soft spring settings.
      const base = boneOmega(name);
      const w = base * ((base >= 7 || name === 'chest' || name === 'upperChest') && (speaking || active.size)
        ? .85 + .65 * tuning.spring_stiffness : tuning.spring_stiffness);
      [st.x, st.vx] = stepSpring1D(st.x, st.vx, tgt.x, w, dt);
      [st.y, st.vy] = stepSpring1D(st.y, st.vy, tgt.y, w, dt);
      [st.z, st.vz] = stepSpring1D(st.z, st.vz, tgt.z, w, dt);
    }
    const bone = bones.get(name)?.node;
    if (bone) bone.quaternion.multiply(delta.setFromEuler(angles.set(st.x * facing, st.y, st.z * facing, 'ZXY')));
  }
  const hips = bones.get('hips')?.node;
  if (hips) {
    const hw = 6.2 * tuning.spring_stiffness;
    const hwy = 6.8 * tuning.spring_stiffness;
    [hipsSpring.x, hipsSpring.vx] = stepSpring1D(hipsSpring.x, hipsSpring.vx, hipsTarget.x, hw, dt);
    [hipsSpring.y, hipsSpring.vy] = stepSpring1D(hipsSpring.y, hipsSpring.vy, hipsTarget.y, hwy, dt);
    [hipsSpring.z, hipsSpring.vz] = stepSpring1D(hipsSpring.z, hipsSpring.vz, hipsTarget.z, hw, dt);
    hips.position.x += hipsSpring.x;
    hips.position.y += hipsSpring.y;
    hips.position.z += hipsSpring.z;
  }
  for (const layer of clipLayers) {
    if (layer.weight <= .001) continue;
    const effW = clamp(layer.weight * (layer.loop ? 1 : Math.min(1.15, tuning.gesture_amplitude)), 0, 1);
    const dur = layer.compiled.duration;
    const sampleT = layer.loop ? (layer.elapsed % dur) : Math.min(layer.elapsed, dur);
    for (const [boneKey, interp] of layer.compiled.rotTracks) {
      const bone = bones.get(boneKey)?.node;
      if (!bone) continue;
      const arr = interp.evaluate(sampleT);
      clipQ.set(arr[0], arr[1], arr[2], arr[3]).normalize();
      bone.quaternion.slerp(clipQ, effW);
      if (speaking && boneKey === 'head') {
        bone.quaternion.multiply(delta.setFromEuler(angles.set(headDelta[1] * .45 * effW * facing, headDelta[0] * .45 * effW, headDelta[2] * .45 * effW * facing, 'ZXY')));
      }
    }
    if (layer.compiled.hipsTrack && hips) {
      const hp = layer.compiled.hipsTrack.evaluate(sampleT);
      clipP.set(hp[0], hp[1], hp[2]);
      hips.position.lerp(clipP, effW);
    }
  }
}
function resetFrameTargets() {
  for (const tgt of frameTargets.values()) tgt.x = tgt.y = tgt.z = 0;
  hipsTarget.x = hipsTarget.y = hipsTarget.z = 0;
}
function restorePose() {
  for (const { node, q, p } of bones.values()) {
    node.quaternion.copy(q);
    node.position.copy(p);
  }
  for (const b of earBones) if (!b.isSpring) b.node.quaternion.copy(b.q);
  for (const b of tailBones) if (!b.isSpring) b.node.quaternion.copy(b.q);
}
function basePose() {
  restorePose();
}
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
let rigTier = 'preset';
const meshMorphs = new Map();
const arkitBindings = new Map();
const morphState = new Float32Array(52);
const morphTarget = new Float32Array(52);
const neuroEm = new Float32Array(7);
const neuroEmTarget = new Float32Array(7);
const headDelta = [0, 0, 0];
const headTarget = [0, 0, 0];
let afterglowUntil = -Infinity, bargeFlashUntil = -Infinity;

function setRawMorph(name, value) {
  const list = meshMorphs.get(name);
  if (!list) return;
  const v = clamp(value, 0, 1);
  for (const { influences, index } of list) influences[index] = v;
}

const emotions = {
  neutral: {}, happy: { happy: .83, relaxed: .1 }, excited: { happy: .72, surprised: .28 },
  teasing: { happy: .5, angry: .18 }, sad: { sad: .87, relaxed: .09 },
  annoyed: { angry: .46, sad: .18 }, surprised: { surprised: .93 },
  shy: { happy: .32, sad: .25, relaxed: .18 }, angry: { angry: .94 }, calm: { relaxed: .7, happy: .09 },
};
const affect = { happy: 0, sad: 0, relaxed: 0, angry: 0, surprised: 0 };
const mouth = { aa: 0, ih: 0, ou: 0, ee: 0, oh: 0 };
let emotion = 'neutral', viseme = '', weight = 0, rms = 0, frameTime = -Infinity;
let speaking = false, listening = false, thinking = false, energy = .55, valence = 0;
let awaitingSpeechStart = false;
let listen = 0, ponder = 0, pauseAt = -Infinity;
let lookX = 0, lookY = 0, squint = 0, smile = 0, surprise = 0;
let blinkAt = 2, glanceAt = 0, glanceX = 0, glanceY = 0, gazeX = 0, gazeY = 0;
function expression(name) {
  if (!Object.hasOwn(emotions, name)) return;
  emotion = name;
  highlight('expressions', name);
}
function silence() {
  frameTime = -Infinity;
  viseme = '';
  weight = rms = 0;
  morphTarget.fill(0);
  headTarget[0] = headTarget[1] = headTarget[2] = 0;
  for (const vowel in mouth) {
    mouth[vowel] = 0;
    vrm?.expressionManager?.setValue(vowel, 0);
  }
  if (rigTier === 'vroid-fcl') {
    for (const m of ['Fcl_MTH_A', 'Fcl_MTH_I', 'Fcl_MTH_U', 'Fcl_MTH_E', 'Fcl_MTH_O', 'Fcl_MTH_Large', 'Fcl_MTH_Small']) {
      setRawMorph(m, 0);
    }
  }
}
let eyeClose = 0;
function updateFaceState(t, dt) {
  const manager = vrm.expressionManager;
  if (t > blinkAt + .155) blinkAt = t + 2 + Math.random() * 4;
  const blink = autoBlinksOn ? (t < blinkAt ? 0 : sin((t - blinkAt) * PI / .155)) : 0;
  let clipBlink = 0;
  const clipExpr = { happy: 0, sad: 0, relaxed: 0, angry: 0, surprised: 0 };
  for (const layer of clipLayers) {
    if (layer.weight <= .001) continue;
    const effW = clamp(layer.weight * (layer.loop ? 1 : Math.min(1.15, tuning.gesture_amplitude)), 0, 1);
    const dur = layer.compiled.duration;
    const sampleT = layer.loop ? (layer.elapsed % dur) : Math.min(layer.elapsed, dur);
    for (const [presetName, interp] of layer.compiled.exprTracks) {
      const val = clamp(interp.evaluate(sampleT)[0], 0, 1) * effW;
      if (presetName === 'blink') clipBlink = Math.max(clipBlink, val);
      else if (Object.hasOwn(clipExpr, presetName)) clipExpr[presetName] = Math.max(clipExpr[presetName], val);
    }
  }
  eyeClose = Math.max(blink, squint, clipBlink);
  const inAfterglow = !speaking && t < afterglowUntil;
  const restScale = (!speaking && !inAfterglow && emotion === 'neutral') ? .65 : 1;
  const bargeFlash = t < bargeFlashUntil ? clamp((bargeFlashUntil - t) / .45, 0, 1) : 0;

  for (let i = 0; i < 52; i++) {
    const tgt = speaking ? morphTarget[i] : 0;
    morphState[i] = damp(morphState[i], tgt, tgt > morphState[i] ? 44 : 30, dt);
  }
  for (let i = 0; i < 7; i++) {
    const tgt = speaking ? neuroEmTarget[i] : inAfterglow ? neuroEmTarget[i] * .65 : 0;
    neuroEm[i] = damp(neuroEm[i], tgt, 10, dt);
  }
  for (let k = 0; k < 3; k++) {
    headDelta[k] = damp(headDelta[k], speaking ? headTarget[k] : 0, 14, dt);
  }

  for (const channel in affect) {
    let target = Math.max((emotions[emotion][channel] ?? 0) * restScale, clipExpr[channel] ?? 0);
    const emGain = emotion === 'neutral' ? .85 : .55;
    if (channel === 'happy') target += smile + .16 * Math.max(0, valence) + neuroEm[3] * emGain;
    if (channel === 'sad') target += .16 * Math.max(0, -valence) + neuroEm[5] * emGain;
    if (channel === 'angry') target += neuroEm[0] * emGain;
    if (channel === 'surprised') target += surprise + neuroEm[6] * emGain + bargeFlash * .65;
    affect[channel] = damp(affect[channel], Math.min(1, target), 9, dt);
  }
  for (const vowel in mouth) {
    const tgt = vowel === viseme ? weight : 0;
    mouth[vowel] = damp(mouth[vowel], tgt, tgt > mouth[vowel] ? 48 : 34, dt);
  }

  if (rigTier === 'vroid-fcl' || rigTier === 'arkit52') {
    for (const c of ['happy', 'sad', 'relaxed', 'angry', 'surprised', 'blink', 'aa', 'ih', 'ou', 'ee', 'oh']) {
      manager?.setValue(c, 0);
    }
    return;
  }

  manager?.setValue('blink', eyeClose);
  const mouthOpen = Math.max(mouth.aa, mouth.oh, mouth.ee, mouth.ih, mouth.ou, weight);
  const mouthDuck = clamp(1 - .42 * mouthOpen, 0, 1);
  for (const channel in affect) {
    const v = (channel === 'happy' || channel === 'sad' || channel === 'angry') ? affect[channel] * mouthDuck : affect[channel];
    manager?.setValue(channel, v);
  }
  for (const vowel in mouth) manager?.setValue(vowel, mouth[vowel]);
}

function applyDirectMorphs() {
  if (rigTier === 'vroid-fcl') {
    const m = name => morphState[ARKIT_IDX[name]];
    const rawJaw = Math.max(m('jawOpen') * 1.85, weight * 1.15) * (1 - m('mouthClose') * .65);
    const jaw = clamp(rawJaw, 0, 1);
    const openDuck = clamp(1 - .55 * jaw, 0, 1);
    const blinkDuck = clamp(1 - eyeClose, 0, 1);
    const isTeasing = emotion === 'teasing';
    const isAnnoyed = emotion === 'annoyed' || emotion === 'angry';
    const isShy = emotion === 'shy';
    const isLaughing = active.has('laugh') || active.has('laugh_hard');

    setRawMorph('Fcl_EYE_Close_L', isTeasing ? Math.max(eyeClose, .18) : isAnnoyed ? Math.max(eyeClose, .16) : eyeClose);
    setRawMorph('Fcl_EYE_Close_R', isAnnoyed ? Math.max(eyeClose, .16) : eyeClose);
    setRawMorph('Fcl_EYE_Fun', (isTeasing ? .38 : Math.max(affect.happy * .42, affect.relaxed * .45)) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_L', Math.max(isLaughing ? affect.happy * .75 : affect.happy * .32, affect.relaxed * .45, m('cheekSquintLeft') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_R', Math.max(isLaughing ? affect.happy * .75 : affect.happy * .32, affect.relaxed * .45, m('cheekSquintRight') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Angry', Math.max(affect.angry * .92, isAnnoyed ? .65 : 0));
    setRawMorph('Fcl_EYE_Sorrow', Math.max(affect.sad * .92, isShy ? .55 : 0));
    setRawMorph('Fcl_EYE_Surprised', Math.max(affect.surprised * .95, m('eyeWideLeft') * 1.2, m('eyeWideRight') * 1.2) * blinkDuck);
    setRawMorph('Fcl_EYE_Spread', affect.surprised * .68 * blinkDuck);

    setRawMorph('Fcl_BRW_Surprised', Math.max(pulse * .65, affect.surprised * .95, m('browInnerUp') * 1.1, (m('browOuterUpLeft') + m('browOuterUpRight')) * .65));
    setRawMorph('Fcl_BRW_Angry', Math.max(affect.angry * .95, (m('browDownLeft') + m('browDownRight')) * .7, isAnnoyed ? .6 : 0));
    setRawMorph('Fcl_BRW_Sorrow', Math.max(affect.sad * .95, neuroEm[2] * .7, m('browInnerUp') * .5 * (1 - affect.surprised)));
    setRawMorph('Fcl_BRW_Fun', Math.max(affect.happy * .75, affect.relaxed * .42, isTeasing ? .72 : 0));
    setRawMorph('Fcl_BRW_Joy', affect.happy * .55);

    const aW = clamp(Math.max(mouth.aa, jaw * .92 * (1 - m('mouthPucker') * .45)), 0, 1);
    const iW = clamp(Math.max(mouth.ih, (m('mouthStretchLeft') + m('mouthStretchRight')) * .65), 0, 1);
    const uW = clamp(Math.max(mouth.ou, m('mouthPucker') * 1.15), 0, 1);
    const eW = clamp(Math.max(mouth.ee, (m('mouthStretchLeft') + m('mouthStretchRight')) * .45 * clamp(jaw * 1.5, 0, 1)), 0, 1);
    const oW = clamp(Math.max(mouth.oh, m('mouthFunnel') * 1.1), 0, 1);
    setRawMorph('Fcl_MTH_A', aW);
    setRawMorph('Fcl_MTH_I', iW);
    setRawMorph('Fcl_MTH_U', uW);
    setRawMorph('Fcl_MTH_E', eW);
    setRawMorph('Fcl_MTH_O', oW);
    setRawMorph('Fcl_MTH_Large', clamp((jaw - .38) * 1.2, 0, .85));
    setRawMorph('Fcl_MTH_Small', Math.max(m('mouthClose') * .55, isShy ? .45 * openDuck : 0));
    setRawMorph('Fcl_MTH_Fun', Math.max(affect.happy * .7, isTeasing ? .6 : 0, (m('mouthSmileLeft') + m('mouthSmileRight')) * .6) * openDuck);
    setRawMorph('Fcl_MTH_Joy', affect.happy * .58 * openDuck);
    setRawMorph('Fcl_MTH_SkinFung_L', isTeasing ? .65 * openDuck : 0);
    setRawMorph('Fcl_MTH_Up', (m('mouthSmileLeft') + m('mouthSmileRight')) * .45 * openDuck);
    setRawMorph('Fcl_MTH_Down', Math.max(affect.sad * .7, (m('mouthFrownLeft') + m('mouthFrownRight')) * .65) * openDuck);
    setRawMorph('Fcl_MTH_Angry', Math.max(affect.angry * .72, (m('mouthPressLeft') + m('mouthPressRight')) * .5) * openDuck);
    setRawMorph('Fcl_MTH_Sorrow', affect.sad * .75 * openDuck);
    setRawMorph('Fcl_MTH_Surprised', affect.surprised * .55 * openDuck);
  } else if (rigTier === 'arkit52') {
    const m = name => morphState[ARKIT_IDX[name]];
    const rawJaw = Math.max(m('jawOpen') * 1.35, weight * .9) * (1 - m('mouthClose') * .65);
    const openDuck = clamp(1 - .55 * clamp(rawJaw, 0, 1), 0, 1);
    const blinkDuck = clamp(1 - eyeClose, 0, 1);
    const isTeasing = emotion === 'teasing';
    const isAnnoyed = emotion === 'annoyed' || emotion === 'angry';
    const isShy = emotion === 'shy';
    const isLaughing = active.has('laugh') || active.has('laugh_hard');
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

    // Conversational emotion expressions
    if (affect.happy > .05 || isLaughing) {
      const h = Math.max(affect.happy, isLaughing ? .85 : 0);
      bump('mouthSmileLeft', h * .78 * openDuck);
      bump('mouthSmileRight', h * .78 * openDuck);
      bump('cheekSquintLeft', h * .65 * blinkDuck);
      bump('cheekSquintRight', h * .65 * blinkDuck);
      bump('browInnerUp', h * .28);
    }
    if (isTeasing) {
      bump('mouthSmileLeft', .68 * openDuck);
      bump('mouthSmileRight', .32 * openDuck);
      bump('eyeSquintLeft', .55 * blinkDuck);
      bump('browOuterUpRight', .45);
    }
    if (affect.sad > .05) {
      bump('browInnerUp', affect.sad * .82);
      bump('mouthFrownLeft', affect.sad * .65 * openDuck);
      bump('mouthFrownRight', affect.sad * .65 * openDuck);
    }
    if (affect.angry > .05 || isAnnoyed) {
      const a = Math.max(affect.angry, isAnnoyed ? .65 : 0);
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
    if (isShy) {
      bump('mouthSmileLeft', .38 * openDuck);
      bump('mouthSmileRight', .38 * openDuck);
      bump('browInnerUp', .42);
    }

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
        ? Math.max(eyeClose, add[i])
        : Math.max(morphState[i], add[i]);
      const setter = arkitBindings.get(n);
      if (setter) setter(clamp(val, 0, 1));
    }
    // Drive optional blush emote shape keys on Body when shy/happy
    const blush = isShy ? .85 : clamp(affect.happy * .35, 0, .5);
    setMeshShapeKey('Body', 'Emote - Blush Transparent', blush);
    setMeshShapeKey('Body', 'Emote - Blush', blush * .7);
  }
}
let stance = 0, stanceTarget = .55, nextStanceAt = 2.5, hipBounce = 0;
const fingerProfiles = {
  relaxed: { thumb: [.16, .22, .12], curl: [.18, .25, .32, .39] },
  splay_open: { thumb: [-.1, .04, .02], curl: [.02, .04, .06, .08] },
  index_lead: { thumb: [.32, .45, .35], curl: [.02, 1.05, 1.15, 1.22] },
  cupped: { thumb: [.12, .22, .18], curl: [.34, .38, .44, .5] },
  pinch_talk: { thumb: [.35, .48, .38], curl: [.42, .52, .72, .85] },
  hip_rest: { thumb: [.25, .35, .2], curl: [.55, .62, .68, .75] },
};
const handFingers = {
  left: { thumb: [.16, .22, .12], curl: [.18, .25, .32, .39], override: null },
  right: { thumb: [.16, .22, .12], curl: [.18, .25, .32, .39], override: null },
};

function animateFingers(t, dt) {
  const fNames = ['Index', 'Middle', 'Ring', 'Little'];
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const hf = handFingers[side];
    const h = hands[side === 'left' ? 0 : 1];
    let profName = 'relaxed';
    if (hf.override) {
      profName = hf.override;
    } else if (h.lift > .2) {
      const phrase = phrases[phraseArch];
      profName = (sign === lead ? phrase.leadPose : phrase.otherPose)
        ?? (h.turn > .5 ? 'cupped' : 'pinch_talk');
    } else if (ponder > .3 && side === 'right') {
      profName = 'pinch_talk';
    }
    const tgt = fingerProfiles[profName] ?? fingerProfiles.relaxed;
    const beat = h.lift > .15 ? pulse * .24 : 0;
    for (let j = 0; j < 3; j++) {
      hf.thumb[j] = damp(hf.thumb[j], tgt.thumb[j] + beat * .4, 14, dt);
    }
    rotate(side + 'ThumbMetacarpal', 0, sign * hf.thumb[0], -sign * hf.thumb[0] * .45);
    rotate(side + 'ThumbProximal', 0, sign * hf.thumb[1], -sign * hf.thumb[1] * .2);
    rotate(side + 'ThumbDistal', 0, sign * hf.thumb[2], 0);
    for (let i = 0; i < 4; i++) {
      const drift = .075 * sin(t * 1.35 + i * .85 + (sign > 0 ? 0 : 1.7));
      const c = clamp(tgt.curl[i] + drift + beat * (i === 0 ? .5 : 1), 0, 1.35);
      hf.curl[i] = damp(hf.curl[i], c, 15, dt);
      const val = hf.curl[i];
      rotate(side + fNames[i] + 'Proximal', 0, 0, sign * val);
      rotate(side + fNames[i] + 'Intermediate', 0, 0, sign * val * .85);
      rotate(side + fNames[i] + 'Distal', 0, 0, sign * val * .6);
    }
    hf.override = null;
  }
}

function hipsAndLegs(t, dt, breath, sway) {
  if (!speaking && t >= nextStanceAt) {
    nextStanceAt = t + 2.4 + Math.random() * 2.4;
    stanceTarget = (stanceTarget >= 0 ? -1 : 1) * (.55 + Math.random() * .4);
  }
  const swayAmp = tuning.idle_sway;
  const attBias = (emotion === 'teasing' || emotion === 'annoyed') ? 1.15 : 1;
  const target = clamp(stanceTarget * attBias * swayAmp, -1, 1);
  stance = damp(stance, target, speaking ? 3.8 : 2.3, dt);
  // Soften both knees as the weight crosses the midline, then settle on the
  // supporting leg. Use the distance to the target so a still pose stays still.
  const transfer = Math.min(1, Math.abs(target - stance));
  const bounceTgt = -.017 * pulse - .015 * transfer + .005 * affect.happy * sin(t * 5.2) * swayAmp;
  hipBounce = damp(hipBounce, bounceTgt, 12, dt);

  addHipsOffset(
    facing * height * (.052 * stance + .016 * sway),
    height * (-.012 * Math.abs(stance) + .005 * breath + hipBounce),
    facing * height * (.014 * listen - .01 * affect.surprised),
  );
  const pelvisRoll = -.115 * stance - .03 * sway;
  const pelvisYaw = .135 * stance + .045 * sin(t * .85) * swayAmp;
  const pelvisPitch = .035 * listen - .025 * Math.abs(stance);
  rotate('hips', pelvisPitch, pelvisYaw, pelvisRoll);

  // Counter the root displacement to keep the supporting foot under its
  // original position. The legs span roughly half of a humanoid's height.
  const legZ = -2 * (.052 * stance + .016 * sway);
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const free = clamp(sign * stance, 0, 1);
    const knee = .055 + .22 * free + Math.max(0, -hipBounce * 6);
    rotate(side + 'UpperLeg', -knee, -pelvisYaw * .55, legZ - pelvisRoll);
    rotate(side + 'LowerLeg', 1.85 * knee, 0, 0);
    rotate(side + 'Foot', -.85 * knee, -pelvisYaw * .45, -legZ);
  }
}

function idle(t, dt) {
  if (t > glanceAt) {
    glanceAt = t + .65 + Math.random() * 2.3;
    glanceX = (Math.random() - .5) * .16;
    glanceY = (Math.random() - .5) * .09;
  }
  const x = (1 - listen) * gazeX * .45 + glanceX - ponder * .24;
  const y = (1 - listen) * gazeY * .35 + glanceY + ponder * .12;
  lookX = damp(lookX, x, 7, dt);
  lookY = damp(lookY, y, 7, dt);
  gaze.position.x = damp(gaze.position.x, camera.position.x + height * x, 24, dt);
  gaze.position.y = damp(gaze.position.y, head.y + height * y, 24, dt);
  gaze.position.z = camera.position.z;
  gaze.updateMatrixWorld();
  const swayAmp = tuning.idle_sway;
  const breath = (sin(t * 1.9) + .25 * sin(t * 3.5)) * swayAmp;
  const sway = sin(t * .92) * swayAmp;
  hipsAndLegs(t, dt, breath, sway);
  rotate('spine', -.034 * breath + .075 * listen, .055 * sin(t * .67) * swayAmp - .032 * sway, .058 * stance + .032 * sway);
  rotate('chest', -.042 * breath, .035 * sin(t * .53) * swayAmp, .048 * stance - .016 * sway);
  rotate('upperChest', -.032 * breath, -.024 * stance, .038 * stance);
  rotate('neck', -.10 * lookY + .04 * sin(t * 1.1) * swayAmp, .14 * lookX, .022 * sin(t * .77) * swayAmp);
  rotate('head', .065 * sin(t * 1.25) * swayAmp - .16 * lookY, .22 * lookX + .05 * sin(t * .61) * swayAmp, .055 * sin(t * .9) * swayAmp + .12 * listen - .18 * ponder - .05 * stance);
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const armShift = side === 'right' ? ponder * .32 : 0;
    rotate(side + 'Shoulder', 0, 0, -sign * (.04 + .028 * breath));
    // Natural relaxed arms down by her sides, never jutting forward like a zombie.
    rotate(side + 'UpperArm', -.05, sign * (.07 + .045 * sway + armShift * .35), sign * (1.24 + .04 * breath - armShift * .22));
    rotate(side + 'LowerArm', 0, sign * (.18 + .04 * breath + armShift * .75), -sign * .06);
    rotate(side + 'Hand', -.04, sign * .07, sign * .07);
  }
}
// Smooth conversational hand poses kept below mid-chest and clear of the face.
const hands = ['left', 'right'].map((side, i) => ({
  side, sign: i ? 1 : -1, lift: 0, bend: 0, wrist: 0, turn: 0,
}));
// A change of phrase moves the weight first. Hands follow with a short
// emphasis and a release, including quiet phrases led by the torso alone.
const phrases = [
  // Upper arm spread, elbow flexion and forearm lift vary independently.
  { lead: .96, other: .12, open: true, spread: .82, bend: .48, rise: .52 },
  { lead: .92, other: .45, open: false, spread: .25, bend: 1.02, rise: .42, otherPose: 'hip_rest' },
  { lead: .98, other: .16, open: false, spread: .58, bend: .45, rise: .7, leadPose: 'index_lead' },
  { lead: .82, other: .77, open: true, spread: .48, bend: .84, rise: .84, leadPose: 'splay_open', otherPose: 'splay_open' },
  { lead: .18, other: 0, open: false, spread: .25, bend: .6, rise: .2 },
  { lead: .84, other: .24, open: true, spread: .34, bend: .7, rise: .95, leadPose: 'splay_open' },
];
let lead = 1, phraseArch = 0, phraseStart = -1, nextPhrase = 0;
let lastSound = -Infinity, lastAccent = -Infinity, envelope = 0, accent = 0, pulse = 0;
function speechMotion(t, dt) {
  const volume = speaking ? clamp(Math.max(rms * 9.5, weight * 1.1), 0, 1) : 0;
  const onset = volume > .02 && t - lastSound > .32;
  if (volume > .02) lastSound = t;
  const stressed = volume > envelope + .12;
  if (volume > .02 && (onset || (t >= nextPhrase && (stressed || t > nextPhrase + .45)))) {
    // Choose another shape without locking each one to the same hand.
    phraseArch = (phraseArch + 1 + Math.floor(Math.random() * (phrases.length - 1))) % phrases.length;
    if (Math.random() < .58) lead = -lead;
    phraseStart = t;
    nextPhrase = t + 1.15 + Math.random() * .95 - .28 * energy;
    if (onset || Math.random() < .5) stanceTarget = lead * (.28 + .35 * energy);
    nextStanceAt = nextPhrase + 1;
  }
  if (volume > envelope + .09 && t - lastAccent > .38 - .12 * energy) {
    accent = volume;
    lastAccent = t;
  }
  envelope = damp(envelope, volume, volume > envelope ? 12 : 5, dt);
  pulse = damp(pulse, accent, 12, dt);
  accent = damp(accent, 0, 5, dt);
  const voice = speaking ? 1 - smoothstep(t - lastSound, .18, .58) : 0;
  const phase = (t - phraseStart) / (nextPhrase - phraseStart);
  const stroke = speaking
    ? smoothstep(phase, 0, .15) * (1 - smoothstep(phase, .59, .95)) : 0;
  const phrase = phrases[phraseArch];
  const emphasis = (.55 + energy * .55) * (envelope * .65 + pulse);
  const talkAmp = tuning.talk_amplitude;
  // Compress high gain before smoothing so accents still vary at 2×.
  const amplitude = (.82 + energy * .16 + emphasis * .17)
    * (talkAmp > 1 ? 1 + .25 * (talkAmp - 1) : talkAmp);
  let vrmaCover = 0;
  for (const layer of clipLayers) vrmaCover = Math.max(vrmaCover, layer.weight);
  const yieldScale = clamp(1 - .85 * vrmaCover, .1, 1);
  const occupied = active.has('shrug') || active.has('bow') || active.has('stretch')
    || active.has('cheer') || active.has('dance');
  for (const hand of hands) {
    const { side, sign } = hand;
    const busy = occupied || (sign === 1 && (active.has('present') || active.has('dismiss') || active.has('wave') || active.has('point')
      || active.has('think') || active.has('victory')));
    const strength = sign === lead ? phrase.lead : phrase.other;
    const target = busy ? 0 : voice * strength * stroke * Math.min(amplitude * (.91 + .33 * pulse), 1.12) * yieldScale;
    const speed = sign === lead ? 10 + energy * 3 : 7;
    hand.lift = damp(hand.lift, target, busy ? 10 : speed, dt);
    hand.bend = damp(hand.bend, hand.lift, busy ? 12 : 9, dt);
    hand.wrist = damp(hand.wrist, hand.bend, busy ? 14 : 8, dt);
    hand.turn = damp(hand.turn, phrase.open ? 1 : 0, 4, dt);
    if (hand.wrist + hand.lift < .002) continue;
    const { lift, bend, wrist, turn } = hand;
    const isOffHip = phrase.otherPose === 'hip_rest' && sign !== lead;
    if (isOffHip) {
      rotate(side + 'Shoulder', 0, 0, -sign * .07 * lift);
      rotate(side + 'UpperArm', -.05 * lift, -sign * .14 * lift, -sign * .28 * lift);
      rotate(side + 'LowerArm', 0, sign * clamp(.74 * bend, 0, .88), -sign * .16 * bend);
      rotate(side + 'Hand', .18 * wrist, -sign * .2 * wrist, -sign * .22 * wrist);
    } else {
      const sweep = phrase.open ? .2 * smoothstep(phase, .18, .64) : 0;
      rotate(side + 'Shoulder', 0, sign * .1 * lift, -sign * .12 * lift);
      rotate(side + 'UpperArm', (.22 - .12 * turn) * lift, sign * .26 * lift, -sign * (phrase.spread + sweep) * lift);
      rotate(side + 'LowerArm', -.32 * turn * wrist, sign * phrase.bend * bend, -sign * (phrase.rise + .15 * pulse) * bend);
      // Turn the palm mainly through the forearm. Keep the wrist near its
      // resting alignment even with the Talk hands slider at maximum.
      rotate(side + 'Hand', -(.11 + .14 * turn) * wrist, sign * .15 * wrist, sign * (.12 - .12 * emphasis) * wrist);
    }
  }
  // Rotate toward the speaking side independently of whether the hands
  // are occupied or resting. Counter the shift with the upper body.
  const lean = voice * yieldScale * (stance * .75 + lead * stroke * .45);
  // Follow a raised finger with a lean in, open up for two palms, then
  // settle back. Keep the head oriented toward the camera through the turn.
  const pitch = phrase.leadPose === 'index_lead' ? .16 : phrase.otherPose === 'splay_open' ? -.13 : .045;
  const talkHead = Math.min(1.4, talkAmp) * yieldScale;
  rotate('spine', (.065 * envelope + .09 * pulse) * talkHead, .11 * lean, -.06 * lean);
  const reach = stroke * voice * talkHead;
  rotate('chest', pitch * reach - .075 * emphasis * talkHead, .14 * lean, -.06 * lean);
  rotate('upperChest', -.055 * emphasis * talkHead, .065 * lean, -.025 * lean);
  rotate('head', (.09 * emphasis + .18 * pulse - .06 * envelope * valence) * talkHead, -.18 * lean, .095 * lean + .14 * lead * reach);
  rotate('neck', -.55 * pitch * reach, 0, 0);
}
function conversation(t, dt) {
  listen = damp(listen, +listening, 6, dt);
  ponder = damp(ponder, +thinking, 5, dt);
  speechMotion(t, dt);
  const nod = t - pauseAt;
  const micro = nod >= 0 && nod < .52 ? .105 * sin(nod * PI / .52) ** 2 : 0;
  // Posture carries the same affect on rigs that only have vowels and blink.
  const { happy, sad, angry, relaxed, surprised } = affect;
  rotate('neck', headDelta[1] * .35, headDelta[0] * .35, headDelta[2] * .35);
  rotate('head', .24 * sad + .12 * angry - .09 * happy - .23 * surprised + headDelta[1] * .65,
    -.18 * angry + .08 * relaxed + headDelta[0] * .65, .14 * happy - .15 * sad - .08 * relaxed + headDelta[2] * .65);
  rotate('spine', .14 * sad - .11 * surprised + .07 * angry, 0, -.05 * happy);
  rotate('upperChest', -.08 * surprised + .06 * sad - .05 * happy, 0, -.03 * happy);
  rotate('head', micro, 0, 0);
}

// Each gesture engages torso, shoulders, arms, and fingers while keeping hands clear of the face.
const gestures = {
  present: [1.35, (a, u) => {
    handFingers.right.override = 'splay_open';
    const sweep = smoothstep(u, .18, .61);
    rotate('upperChest', .06 * a, -.13 * sweep * a, 0);
    rotate('rightUpperArm', .12 * a, .24 * a, -(.34 + .55 * sweep) * a);
    rotate('rightLowerArm', -.45 * a, (.95 - .45 * sweep) * a, -.62 * a);
  }],
  dismiss: [1.05, (a, u) => {
    handFingers.right.override = 'splay_open';
    const flick = smoothstep(u, .23, .48);
    rotate('head', -.08 * a, .22 * a, -.1 * a);
    rotate('rightUpperArm', 0, .14 * a, -(.54 + .36 * flick) * a);
    rotate('rightLowerArm', 0, .3 * a, -(1.4 - .6 * flick) * a);
    rotate('rightHand', 0, 0, (.26 - .65 * flick) * a);
  }],
  wave: [1.9, (a, u) => {
    handFingers.right.override = 'splay_open';
    rotate('upperChest', -.04 * a, .08 * a, -.06 * a);
    rotate('rightShoulder', 0, 0, -.16 * a);
    rotate('rightUpperArm', 0, .15 * a, -1.05 * a);
    rotate('rightLowerArm', 0, -.15 * a, -1.45 * a);
    rotate('rightHand', 0, 0, .65 * a * sin(u * 6 * PI));
  }],
  nod: [.86, (a, u) => {
    rotate('upperChest', .07 * a * sin(u * 3 * PI), 0, 0);
    rotate('head', .26 * a * sin(u * 3 * PI), 0, 0);
  }],
  shake: [1, (a, u) => {
    rotate('upperChest', 0, .09 * a * sin(u * 4 * PI), 0);
    rotate('head', 0, .36 * a * sin(u * 4 * PI), 0);
  }],
  shrug: [1.2, a => {
    handFingers.left.override = 'splay_open';
    handFingers.right.override = 'splay_open';
    rotate('hips', 0, .06 * a, -.05 * a);
    rotate('upperChest', -.06 * a, 0, .04 * a);
    rotate('head', .08 * a, 0, -.15 * a);
    rotate('leftShoulder', 0, 0, .34 * a);
    rotate('rightShoulder', 0, 0, -.34 * a);
    rotate('leftUpperArm', .12 * a, -.16 * a, .18 * a);
    rotate('rightUpperArm', .12 * a, .16 * a, -.18 * a);
    rotate('leftLowerArm', 0, -.75 * a, .25 * a);
    rotate('rightLowerArm', 0, .75 * a, -.25 * a);
  }],
  bow: [1.65, a => {
    rotate('hips', .12 * a, 0, 0);
    rotate('spine', .48 * a, 0, 0);
    rotate('upperChest', .14 * a, 0, 0);
    rotate('head', .23 * a, 0, 0);
  }],
  point: [1.4, a => {
    handFingers.right.override = 'index_lead';
    rotate('upperChest', .05 * a, -.12 * a, 0);
    rotate('rightShoulder', 0, .12 * a, -.12 * a);
    rotate('rightUpperArm', 0, .65 * a, -.65 * a);
    rotate('rightLowerArm', 0, .35 * a, -.15 * a);
  }],
  laugh: [1.25, (a, u) => {
    smile = .8 * a;
    squint = .67 * a;
    handFingers.left.override = 'cupped';
    handFingers.right.override = 'cupped';
    const pulse = a * sin(u * PI * 9);
    rotate('hips', -.04 * a, 0, .05 * a);
    rotate('head', -.19 * a + .09 * pulse, 0, .075 * a);
    rotate('chest', .075 * pulse, 0, 0);
    rotate('upperChest', .08 * pulse, 0, -.04 * a);
  }],
  think: [2, a => {
    handFingers.right.override = 'pinch_talk';
    rotate('hips', 0, -.07 * a, .06 * a);
    rotate('spine', 0, -.12 * a, 0);
    rotate('upperChest', .04 * a, -.08 * a, -.04 * a);
    rotate('head', -.10 * a, .22 * a, -.18 * a);
    rotate('rightUpperArm', .10 * a, .28 * a, -.35 * a);
    rotate('rightLowerArm', 0, .88 * a, -.18 * a);
  }],
  sigh: [1.6, (a, u) => {
    rotate('leftShoulder', 0, 0, -.2 * a);
    rotate('rightShoulder', 0, 0, .2 * a);
    rotate('spine', a * (u - .32) * .38, 0, 0);
    rotate('upperChest', a * (u - .32) * .22, 0, 0);
    rotate('head', .23 * a, 0, 0);
  }],
  scoff: [.9, a => {
    squint = Math.max(squint, .48 * a);
    rotate('hips', 0, .08 * a, -.06 * a);
    rotate('upperChest', -.05 * a, -.14 * a, .06 * a);
    rotate('head', -.13 * a, -.42 * a, .12 * a);
  }],
  gasp: [.8, a => {
    surprise = .95 * a;
    handFingers.left.override = 'splay_open';
    handFingers.right.override = 'splay_open';
    rotate('hips', -.05 * a, 0, 0);
    rotate('chest', -.14 * a, 0, 0);
    rotate('upperChest', -.12 * a, 0, 0);
    rotate('head', -.21 * a, 0, 0);
  }],
  stretch: [2.4, a => {
    handFingers.left.override = 'splay_open';
    handFingers.right.override = 'splay_open';
    rotate('spine', -.09 * a, 0, 0);
    rotate('chest', -.1 * a, 0, 0);
    rotate('head', -.15 * a, 0, .08 * a);
    rotate('leftUpperArm', -.18 * a, -.16 * a, 1.66 * a);
    rotate('rightUpperArm', -.18 * a, .16 * a, -1.53 * a);
    rotate('leftLowerArm', 0, -.12 * a, .65 * a);
    rotate('rightLowerArm', 0, .12 * a, -.72 * a);
  }],
  laugh_hard: [2.0, (a, u) => {
    smile = .9 * a;
    squint = .72 * a;
    const pulse = a * sin(u * PI * 10);
    rotate('spine', .1 * a + .05 * pulse, 0, 0);
    rotate('chest', .08 * a + .05 * pulse, 0, 0);
    rotate('head', .06 * a + .09 * pulse, 0, .07 * a);
  }],
  victory: [2.0, a => {
    smile = .85 * a;
    handFingers.right.override = 'index_lead';
    rotate('hips', 0, .08 * a, -.06 * a);
    rotate('rightUpperArm', -.08 * a, .15 * a, -1.1 * a);
    rotate('rightLowerArm', 0, .14 * a, -1.2 * a);
  }],
  cheer: [1.8, (a, u) => {
    smile = .85 * a;
    const pump = .5 - .5 * Math.cos(u * PI * 4);
    rotate('leftUpperArm', -.08 * a, -.16 * a, (1.05 + .35 * pump) * a);
    rotate('rightUpperArm', -.08 * a, .16 * a, (-1.05 - .35 * pump) * a);
    rotate('leftLowerArm', 0, -.25 * a, 1.2 * a);
    rotate('rightLowerArm', 0, .25 * a, -1.2 * a);
  }],
  slump: [2.1, a => {
    rotate('spine', .2 * a, 0, 0);
    rotate('chest', .14 * a, 0, 0);
    rotate('head', .22 * a, 0, .06 * a);
  }],
  dance: [2.8, (a, u) => {
    smile = .85 * a;
    const sw = sin(u * PI * 4);
    const beat = .5 - .5 * Math.cos(u * PI * 8);
    rotate('hips', 0, .08 * a * sw, -.08 * a * sw);
    rotate('spine', .04 * a * beat, -.06 * a * sw, .06 * a * sw);
    rotate('chest', -.04 * a * beat, 0, .05 * a * sw);
    rotate('head', .06 * a * beat, 0, .09 * a * sw);
    rotate('leftUpperArm', .1 * a, -.2 * a, (.45 + .25 * sw) * a);
    rotate('rightUpperArm', .1 * a, .2 * a, (-.45 + .25 * sw) * a);
    rotate('leftLowerArm', 0, -.6 * a, .25 * a);
    rotate('rightLowerArm', 0, .6 * a, -.25 * a);
  }],
};
const active = new Map();
function gesture(name) {
  if (vrmaLibrary.has(name)) {
    playVrmaEmote(name);
    return;
  }
  if (!Object.hasOwn(gestures, name)) return;
  // Crossfade out of one-shots on a new cue. Studio loops stay user-controlled.
  if (clipLayers.some(l => l.loop && !l.stopping)) return;
  for (const layer of clipLayers) layer.stopping = true;
  active.set(name, now());
}
function overlay(t) {
  smile = squint = surprise = 0;
  for (const [name, start] of active) {
    const [duration, apply] = gestures[name];
    const u = (t - start) / duration;
    if (u >= 1) active.delete(name);
    else {
      // Avoid driving bent elbows beyond their range at high gesture gain.
      const gain = tuning.gesture_amplitude;
      const amp = smoothstep(u, 0, .24) * smoothstep(1 - u, 0, .3);
      apply(amp * (gain > 1 ? 1 + .2 * (gain - 1) : gain), u);
    }
  }
}

function stopSpeech(interrupted = false) {
  speaking = false;
  lastSound = -Infinity;
  active.clear();
  silence();
  if (interrupted) {
    afterglowUntil = -Infinity;
    bargeFlashUntil = now() + .45;
  } else if (!awaitingSpeechStart) {
    afterglowUntil = now() + .9;
  }
}
function softInterrupt() {
  stopSpeech(true);
  stopClip();
  thinking = false;
  // The host may already be speaking. Preserve the listening pose and
  // reject trailing audio packets until the next real speech start.
  awaitingSpeechStart = true;
  accent = pulse = 0;
  lastAccent = -Infinity;
  nextStanceAt = now() + 1.5;
  stanceTarget = stance * .4;
}
function reset() {
  stopSpeech(false);
  awaitingSpeechStart = false;
  afterglowUntil = -Infinity;
  bargeFlashUntil = -Infinity;
  neuroEm.fill(0);
  neuroEmTarget.fill(0);
  envelope = accent = pulse = 0;
  lastAccent = -Infinity;
  for (const hand of hands) hand.lift = hand.bend = hand.wrist = 0;
  listening = thinking = false;
  gazeX = gazeY = 0;
  pauseAt = -Infinity;
  expression('neutral');
  stopClip();
}
function command({ allowed, cmd, reason }) {
  if (allowed !== true || !cmd) return;
  if (reason === 'emergency_stop') return softInterrupt();
  switch (cmd.op) {
    case 'expression': expression(cmd.emotion); break;
    case 'gesture': gesture(cmd.name.toLowerCase()); break;
    case 'gaze': gazeX = clamp(cmd.x, -1, 1); gazeY = clamp(cmd.y, -1, 1); break;
    case 'speaking': if (!cmd.on) stopSpeech(); break;
  }
}
const events = new EventSource('/events');
events.onopen = () => {
  $('connection').textContent = 'Live';
  $('connection').className = 'live';
};
events.onerror = () => {
  $('connection').textContent = 'Reconnecting';
  $('connection').className = '';
  reset();
};
let lastWall = 0;
const stale = .95;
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
function receive({ type, data, wall }) {
  switch (type) {
    case 'voice_start': listening = true; thinking = false; break;
    case 'voice_end': if (listening) pauseAt = now(); listening = false; break;
    case 'voice_discard': listening = false; break;
    case 'user_turn': thinking = true; listening = false; break;
    case 'reply': case 'llm_error': thinking = false; break;
    case 'thought':
      if (data?.mood) {
        energy = clamp(data.mood.energy ?? energy, 0, 1);
        valence = clamp(data.mood.valence ?? valence, -1, 1);
        if (!speaking && data.mood.label) {
          const mapped = moodLabelToExpr(data.mood.label);
          if (mapped) expression(mapped);
        }
      }
      break;
    case 'speech_start':
      silence();
      awaitingSpeechStart = false;
      afterglowUntil = -Infinity;
      bargeFlashUntil = -Infinity;
      speaking = true;
      thinking = listening = false;
      energy = clamp(data.mood?.energy ?? .55, 0, 1);
      valence = clamp(data.mood?.valence ?? 0, -1, 1);
      lastWall = wall;
      break;
    case 'speech_viseme': {
      const age = Math.max(0, Date.now() / 1000 - wall);
      if (awaitingSpeechStart || wall < lastWall || age > stale) {
        tel.visemesDroppedStale++;
        break;
      }
      if (!speaking) {
        if ((data.weight ?? 0) > .015 || (data.rms ?? 0) > .004) {
          speaking = true;
          thinking = listening = false;
        } else {
          tel.visemesDroppedNotSpeaking++;
          break;
        }
      }
      tel.visemesOk++;
      lastWall = wall;
      frameTime = now() - age;
      viseme = Object.hasOwn(mouth, data.viseme) ? data.viseme : '';
      weight = viseme ? clamp(data.weight, 0, 1) : 0;
      rms = data.rms;
      if (Array.isArray(data.morphs) && data.morphs.length === 52) {
        for (let i = 0; i < 52; i++) morphTarget[i] = clamp(data.morphs[i], 0, 1);
      }
      if (Array.isArray(data.emotions) && data.emotions.length === 7) {
        for (let i = 0; i < 7; i++) neuroEmTarget[i] = clamp(data.emotions[i], 0, 1);
      }
      if (Array.isArray(data.head) && data.head.length === 3) {
        for (let i = 0; i < 3; i++) headTarget[i] = clamp(data.head[i], -.25, .25);
      }
      break;
    }
    case 'avatar_state': command(data); break;
    case 'avatar_tuning': applyTuning(data); break;
    case 'avatar_changed':
      if (data?.manifest) {
        const nextId = data.active_id || currentAvatarId;
        currentAvatarId = nextId;
        currentManifest = data.manifest;
        currentValues = { ...(data.manifest.defaults || {}), ...(data.values || {}) };
        if (studio) {
          renderAvatarList();
          renderWardrobeUI();
        }
        if (nextId && nextId === loadedAvatarId && vrm) {
          applyWardrobe(currentManifest, currentValues);
          const tierLabel = rigTier === 'arkit52' ? '52-blendshape rig' : rigTier === 'vroid-fcl' ? `VRoid ${meshMorphs.size}-morph rig` : 'VRM preset rig';
          status(`${currentManifest.name || modelName} · ${tierLabel}`);
        } else {
          load();
        }
      }
      break;
    case 'avatar_options':
      if (data?.values && (!data.active_id || data.active_id === currentAvatarId)) {
        currentValues = { ...currentValues, ...data.values };
        applyWardrobe(currentManifest, currentValues);
        if (studio) renderWardrobeUI();
      }
      break;
    case 'speech_end': stopSpeech(false); break;
    case 'speech_cancel': case 'turn_cancel': softInterrupt(); break;
    case 'session_end': reset(); break;
  }
}
events.onmessage = event => receive(JSON.parse(event.data));

function status(text, error = false) {
  $('status').textContent = text;
  $('status').classList.toggle('error', error);
}
function compileVrma(vrmAnim, name) {
  const clip = createVRMAnimationClip(vrmAnim, vrm);
  const nodeToBone = new Map();
  for (const [boneKey, { node }] of bones) nodeToBone.set(node.name, boneKey);
  const hipsNodeName = bones.get('hips')?.node?.name ?? '';
  const exprNameToPreset = new Map();
  if (vrm.expressionManager) {
    for (const p of ['happy', 'sad', 'relaxed', 'angry', 'surprised', 'blink']) {
      const tr = vrm.expressionManager.getExpressionTrackName(p);
      if (tr) exprNameToPreset.set(tr, p);
    }
  }
  const rotTracks = new Map();
  const exprTracks = new Map();
  let hipsTrack = null;
  for (const track of clip.tracks) {
    if (track.name.endsWith('.quaternion')) {
      const nodeName = track.name.slice(0, -'.quaternion'.length);
      const boneKey = nodeToBone.get(nodeName);
      if (boneKey) rotTracks.set(boneKey, track.createInterpolant());
    } else if (hipsNodeName && track.name === `${hipsNodeName}.position`) {
      hipsTrack = track.createInterpolant();
    } else if (exprNameToPreset.has(track.name)) {
      exprTracks.set(exprNameToPreset.get(track.name), track.createInterpolant());
    }
  }
  return { name, vrmAnim, duration: Math.max(.1, clip.duration), rotTracks, hipsTrack, exprTracks };
}
function stopClip() {
  let any = false;
  for (const layer of clipLayers) {
    if (!layer.stopping) any = true;
    layer.stopping = true;
  }
  if (!any) return;
  if (studio) {
    $('stop').hidden = true;
    highlight('emotes', '');
    status(modelName);
  }
}
function playVrmaEmote(name) {
  const compiled = vrmaLibrary.get(name);
  if (!compiled || !vrm) return;
  active.clear();
  for (const layer of clipLayers) layer.stopping = true;
  clipLayers.push({ compiled, elapsed: 0, loop: false, stopping: false, weight: 0, vel: 0 });
  if (clipLayers.length > 2) clipLayers.shift();
  if (studio) {
    highlight('emotes', name.replace(/_/g, ' '));
    $('stop').hidden = false;
  }
}
function play(animation, name) {
  if (!animation) throw new Error('No VRM animation in this file.');
  const compiled = compileVrma(animation, name);
  active.clear();
  for (const layer of clipLayers) layer.stopping = true;
  clipLayers.push({ compiled, elapsed: 0, loop: true, stopping: false, weight: 0, vel: 0 });
  if (clipLayers.length > 2) clipLayers.shift();
  if (studio) {
    $('stop').hidden = false;
    status(`${modelName} · Playing ${name}`);
  }
}
async function loadServerAnimations() {
  try {
    const res = await fetch('/avatar/animations', { cache: 'no-store' });
    if (!res.ok) return;
    const { animations = [] } = await res.json();
    for (const name of animations) {
      if (vrmaRaw.has(name)) continue;
      const r = await fetch(`/avatar/animations/${encodeURIComponent(name)}`, { cache: 'no-store' });
      if (!r.ok) continue;
      const gltf = await parse(await r.arrayBuffer(), true);
      const anim = gltf.userData.vrmAnimations?.[0];
      if (anim) {
        vrmaRaw.set(name, anim);
        if (vrm) vrmaLibrary.set(name, compileVrma(anim, name));
      }
    }
    if (studio && animations.length) {
      const box = $('emotes');
      box.textContent = '';
      for (const name of animations) {
        const button = document.createElement('button');
        button.textContent = name.replace(/_/g, ' ');
        button.onclick = () => playVrmaEmote(name);
        box.append(button);
      }
      $('emotes-sec').hidden = false;
    }
  } catch (_) {}
}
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
const earBones = [];
const tailBones = [];
let catalogAvatars = [], currentAvatarId = '', currentManifest = null, currentValues = {};
let activeWardrobeTab = 'closet';
let earIdleOn = true, tailIdleOn = true, autoBlinksOn = true, vrchatFaceOverride = 'auto';

function setMeshShapeKey(meshName, skName, value) {
  const list = meshShapeKeys.get(normMesh(meshName))?.get(skName);
  if (!list) return;
  const v = clamp(value, 0, 1);
  for (const { influences, index } of list) influences[index] = v;
}
function setAllShapeKey(skName, value) {
  const v = clamp(value, 0, 1);
  for (const skMap of meshShapeKeys.values()) {
    const list = skMap.get(skName);
    if (!list) continue;
    for (const { influences, index } of list) influences[index] = v;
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
function applyWardrobe(manifest, values) {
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

  earIdleOn = values.ear_idle !== false;
  tailIdleOn = values.tail_idle !== false;
  autoBlinksOn = values.auto_blinks !== false;
  vrchatFaceOverride = typeof values.vrchat_face === 'string' ? values.vrchat_face : 'auto';
}
let wardrobePostTimer = null;
function pushWardrobeUpdate(patch, oscList = []) {
  currentValues = { ...currentValues, ...patch };
  applyWardrobe(currentManifest, currentValues);
  if (studio) renderWardrobeUI();
  clearTimeout(wardrobePostTimer);
  wardrobePostTimer = setTimeout(() => {
    fetch('/avatar/options', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
      body: JSON.stringify({ values: patch, osc: oscList }),
    }).catch(() => {});
  }, 60);
}
function renderAvatarList() {
  if (!studio) return;
  const sec = $('avatar-sec');
  const box = $('avatar-list');
  if (!catalogAvatars.length) {
    sec.hidden = true;
    return;
  }
  box.textContent = '';
  for (const av of catalogAvatars) {
    const btn = document.createElement('button');
    btn.textContent = av.id === 'sakura-street' ? 'Nova' : av.id;
    btn.setAttribute('aria-pressed', av.id === currentAvatarId);
    btn.onclick = () => selectAvatarById(av.id);
    box.append(btn);
  }
  sec.hidden = false;
}
function renderWardrobeUI() {
  if (!studio) return;
  const sec = $('wardrobe-sec');
  if (!currentManifest || !Object.values(currentManifest.categories || {}).some(a => a.length)) {
    sec.hidden = true;
    return;
  }
  sec.hidden = false;
  const presetsBox = $('outfit-presets');
  presetsBox.textContent = '';
  for (const pr of (currentManifest.presets || [])) {
    const b = document.createElement('button');
    b.textContent = pr.label;
    b.onclick = () => {
      const oscList = [];
      const allCtrls = Object.values(currentManifest.categories || {}).flat();
      for (const [k, v] of Object.entries(pr.values || {})) {
        const c = allCtrls.find(x => x.key === k);
        if (c?.osc_param) {
          if (c.osc_type === 'bool') oscList.push({ param: c.osc_param, kind: 'bool', value: Boolean(v) });
          else if (c.osc_type === 'int') {
            const opt = (c.options || []).find(o => o.id === v);
            if (opt) oscList.push({ param: c.osc_param, kind: 'int', value: opt.osc_value });
          }
        }
      }
      pushWardrobeUpdate(pr.values || {}, oscList);
    };
    presetsBox.append(b);
  }

  const tabsBox = $('wardrobe-tabs');
  tabsBox.textContent = '';
  for (const [tabId, label] of [['closet', 'Closet'], ['body', 'Body'], ['colors', 'Colors'], ['vrchat', 'VRChat']]) {
    const b = document.createElement('button');
    b.textContent = label;
    b.setAttribute('aria-pressed', tabId === activeWardrobeTab);
    b.onclick = () => { activeWardrobeTab = tabId; renderWardrobeUI(); };
    tabsBox.append(b);
  }

  const controlsBox = $('wardrobe-controls');
  controlsBox.textContent = '';
  const items = (currentManifest.categories || {})[activeWardrobeTab] || [];
  const toggles = items.filter(c => c.type === 'toggle');
  const others = items.filter(c => c.type !== 'toggle');

  for (const ctrl of others) {
    if (ctrl.type === 'select') {
      const grp = document.createElement('div');
      grp.className = 'wardrobe-group';
      const title = document.createElement('span');
      title.textContent = ctrl.label;
      const pills = document.createElement('div');
      pills.className = 'wardrobe-pills';
      const cur = currentValues[ctrl.key];
      for (const opt of (ctrl.options || [])) {
        const btn = document.createElement('button');
        btn.textContent = opt.label;
        btn.setAttribute('aria-pressed', opt.id === cur);
        btn.onclick = () => {
          const osc = ctrl.osc_param ? [{ param: ctrl.osc_param, kind: ctrl.osc_type || 'int', value: opt.osc_value ?? 0 }] : [];
          pushWardrobeUpdate({ [ctrl.key]: opt.id }, osc);
        };
        pills.append(btn);
      }
      grp.append(title, pills);
      controlsBox.append(grp);
    } else if (ctrl.type === 'slider') {
      const row = document.createElement('label');
      row.className = 'slider-row';
      row.style.marginBottom = '8px';
      const cur = Number(currentValues[ctrl.key] ?? 0);
      const sp = document.createElement('span');
      sp.textContent = ctrl.label;
      const out = document.createElement('output');
      out.textContent = `${Math.round(cur * 100)}%`;
      const inp = document.createElement('input');
      inp.type = 'range';
      inp.min = String(ctrl.min ?? 0);
      inp.max = String(ctrl.max ?? 1);
      inp.step = String(ctrl.step ?? 0.05);
      inp.value = String(cur);
      inp.oninput = e => {
        const v = parseFloat(e.target.value);
        out.textContent = `${Math.round(v * 100)}%`;
        const osc = ctrl.osc_param ? [{ param: ctrl.osc_param, kind: 'float', value: v }] : [];
        pushWardrobeUpdate({ [ctrl.key]: v }, osc);
      };
      row.append(sp, out, inp);
      controlsBox.append(row);
    }
  }
  if (toggles.length) {
    const grid = document.createElement('div');
    grid.className = 'toggle-grid';
    for (const ctrl of toggles) {
      const cur = Boolean(currentValues[ctrl.key]);
      const btn = document.createElement('button');
      btn.textContent = ctrl.label;
      btn.setAttribute('aria-pressed', cur);
      btn.onclick = () => {
        const next = !cur;
        const osc = ctrl.osc_param ? [{ param: ctrl.osc_param, kind: 'bool', value: next }] : [];
        pushWardrobeUpdate({ [ctrl.key]: next }, osc);
      };
      grid.append(btn);
    }
    controlsBox.append(grid);
  }
}
async function selectAvatarById(id) {
  try {
    status(`Switching to ${id}…`);
    const res = await fetch('/avatar/select', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
      body: JSON.stringify({ id }),
    });
    if (!res.ok) return;
    const data = await res.json();
    currentAvatarId = data.active_id || id;
    currentManifest = data.manifest || null;
    currentValues = { ...(currentManifest?.defaults || {}), ...(data.values || {}) };
    renderAvatarList();
    renderWardrobeUI();
    load();
  } catch (_) {}
}
async function loadCatalog() {
  try {
    const res = await fetch('/avatar/catalog', { cache: 'no-store' });
    if (!res.ok) return;
    const data = await res.json();
    catalogAvatars = data.avatars || [];
    currentAvatarId = data.active_id || '';
    currentManifest = data.manifest || null;
    currentValues = { ...(currentManifest?.defaults || {}), ...(data.values || {}) };
    if (studio) {
      renderAvatarList();
      renderWardrobeUI();
    }
    if (currentAvatarId && loadedAvatarId && currentAvatarId !== loadedAvatarId) {
      load();
    } else if (vrm && currentManifest) {
      applyWardrobe(currentManifest, currentValues);
      const tierLabel = rigTier === 'arkit52' ? '52-blendshape rig' : rigTier === 'vroid-fcl' ? `VRoid ${meshMorphs.size}-morph rig` : 'VRM preset rig';
      status(`${currentManifest.name || modelName} · ${tierLabel}`);
    }
  } catch (_) {}
}

function disposeModel() {
  if (!vrm) return;
  clipLayers.length = 0;
  vrmaLibrary.clear();
  sceneMeshes.clear();
  meshShapeKeys.clear();
  baselineMaterials.clear();
  earBones.length = 0;
  tailBones.length = 0;
  scene.remove(vrm.scene);
  VRMUtils.deepDispose(vrm.scene);
  bones.clear();
  vrm = null;
}
function install(model, name) {
  if (!model?.humanoid) throw new Error('No humanoid VRM in this file.');
  VRMUtils.rotateVRM0(model);
  const node = key => model.humanoid.getNormalizedBoneNode(key);
  const top = node('head').getWorldPosition(new THREE.Vector3());
  const bounds = new THREE.Box3().setFromObject(model.scene);
  if (!(top.y > bounds.min.y && Number.isFinite(bounds.max.y - bounds.min.y))) throw new Error('Invalid humanoid height.');
  disposeModel();
  vrm = model;
  scene.add(vrm.scene);
  head = top;
  height = bounds.max.y - bounds.min.y;
  floor = bounds.min.y;
  facing = vrm.meta.metaVersion === '0' ? -1 : 1;
  for (const [key, { node }] of Object.entries(vrm.humanoid.normalizedHumanBones)) {
    bones.set(key, { node, q: node.quaternion.clone(), p: node.position.clone() });
  }
  if (vrm.lookAt) vrm.lookAt.target = gaze;
  // A happy/surprised expression must not suppress audio-driven vowels.
  for (const e of vrm.expressionManager?.expressions ?? []) e.overrideMouth = 'none';
  meshMorphs.clear();
  arkitBindings.clear();
  const springNodes = new Set();
  for (const j of (vrm.springBoneManager?.joints ?? [])) {
    if (j?.bone) springNodes.add(j.bone);
  }
  const isEarBoneName = s => {
    const low = (s || '').toLowerCase();
    return low.includes('ear') && !low.includes('tear') && !low.includes('wear') && !low.includes('heart') && !low.includes('pearl');
  };
  const isTailBoneName = s => {
    const low = (s || '').toLowerCase();
    return low.includes('tail') && !low.includes('pigtail') && !low.includes('ponytail');
  };
  vrm.scene.traverse(obj => {
    const isPrimChild = obj.isMesh && obj.parent?.name && !obj.parent.isScene && obj.name.startsWith(obj.parent.name + '_');
    if (obj.name && !isPrimChild) {
      const k = normMesh(obj.name);
      if (!sceneMeshes.has(k)) sceneMeshes.set(k, []);
      sceneMeshes.get(k).push(obj);
    }
    if (obj.isMesh) {
      const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
      for (const mat of mats) {
        if (mat && !baselineMaterials.has(mat.uuid)) {
          baselineMaterials.set(mat.uuid, {
            map: mat.map || null,
            color: mat.color ? mat.color.clone() : null,
          });
        }
      }
      if (obj.morphTargetDictionary && obj.morphTargetInfluences) {
        const keyOwner = normMesh(isPrimChild ? obj.parent.name : obj.name);
        const skMap = meshShapeKeys.get(keyOwner) || new Map();
        meshShapeKeys.set(keyOwner, skMap);
        for (const [key, index] of Object.entries(obj.morphTargetDictionary)) {
          if (!meshMorphs.has(key)) meshMorphs.set(key, []);
          meshMorphs.get(key).push({ influences: obj.morphTargetInfluences, index });
          if (!skMap.has(key)) skMap.set(key, []);
          skMap.get(key).push({ influences: obj.morphTargetInfluences, index });
        }
      }
    } else if (obj.isBone || obj.type === 'Bone') {
      if (isEarBoneName(obj.name) && !isEarBoneName(obj.parent?.name)) {
        const low = obj.name.toLowerCase();
        const side = low.includes('_l') || low.includes('.l') || low.includes('left') ? -1 : 1;
        earBones.push({ node: obj, q: obj.quaternion.clone(), side, isSpring: springNodes.has(obj) });
      } else if (isTailBoneName(obj.name) && !isTailBoneName(obj.parent?.name)) {
        tailBones.push({ node: obj, q: obj.quaternion.clone(), isSpring: springNodes.has(obj) });
      }
    }
  });
  for (const name of ARKIT_52) {
    const pascal = name[0].toUpperCase() + name.slice(1);
    if (vrm.expressionManager?.getExpression?.(name)) {
      arkitBindings.set(name, v => vrm.expressionManager.setValue(name, v));
    } else if (vrm.expressionManager?.getExpression?.(pascal)) {
      arkitBindings.set(name, v => vrm.expressionManager.setValue(pascal, v));
    } else if (meshMorphs.has(name)) {
      arkitBindings.set(name, v => setRawMorph(name, v));
    } else if (meshMorphs.has(pascal)) {
      arkitBindings.set(name, v => setRawMorph(pascal, v));
    }
  }
  const hasVroidFcl = meshMorphs.has('Fcl_BRW_Angry') && meshMorphs.has('Fcl_MTH_A') && meshMorphs.has('Fcl_EYE_Close_L');
  rigTier = arkitBindings.size >= 24 ? 'arkit52' : hasVroidFcl ? 'vroid-fcl' : 'preset';
  const tierLabel = rigTier === 'arkit52' ? '52-blendshape rig' : rigTier === 'vroid-fcl' ? `VRoid ${meshMorphs.size}-morph rig` : 'VRM preset rig';
  for (const [animName, rawAnim] of vrmaRaw) vrmaLibrary.set(animName, compileVrma(rawAnim, animName));
  loadServerAnimations();
  if (currentManifest) applyWardrobe(currentManifest, currentValues);
  frame(preset);
  gaze.position.copy(camera.position);
  $('empty').hidden = true;
  modelName = name;
  status(`${currentManifest?.name || name} · ${tierLabel}`);
}

// GLTFLoader creates blob URLs for embedded buffer views. Reject file-provided URLs before decoding.
async function parse(bytes, animation) {
  const manager = new THREE.LoadingManager();
  manager.setURLModifier(url => {
    if (!/^(blob:|data:)/i.test(url)) throw new Error('Only embedded resources are supported.');
    return url;
  });
  const loader = new GLTFLoader(manager);
  loader.register(parser => {
    for (const resource of [...(parser.json.buffers ?? []), ...(parser.json.images ?? [])]) {
      if (resource.uri !== undefined && !/^data:/i.test(resource.uri)) throw new Error('Use a self-contained file.');
    }
    return animation ? new VRMAnimationLoaderPlugin(parser) : new VRMLoaderPlugin(parser);
  });
  return loader.parseAsync(bytes, '');
}
let generation = 0;
let loadAbort = null;
let loadedAvatarId = '';
async function load(file) {
  const name = file?.name ?? 'model.vrm';
  const animation = /\.vrma$/i.test(name);
  if (!animation && !/\.vrm$/i.test(name)) return status('Choose a .vrm or .vrma file.', true);
  if (animation && !vrm) return status('Open a VRM first.', true);
  const ticket = ++generation;
  loadAbort?.abort();
  const ctrl = new AbortController();
  loadAbort = ctrl;
  const targetId = file ? '' : currentAvatarId;
  loadedAvatarId = targetId;
  status(`Loading ${name}…`);
  let gltf;
  try {
    const url = `/avatar/model.vrm?id=${encodeURIComponent(targetId || 'default')}`;
    const source = file ?? await fetch(url, { signal: ctrl.signal, redirect: 'error', cache: 'no-store' });
    if (!file && !source.ok) throw new Error('No default model. Open a local .vrm.');
    const bytes = await source.arrayBuffer();
    if (ticket !== generation) return;
    gltf = await parse(bytes, animation);
    if (ticket !== generation) return;
    if (animation) play(gltf.userData.vrmAnimations?.[0], name);
    else install(gltf.userData.vrm, name);
  } catch (e) {
    if (ticket !== generation) return;
    status(e.message, true);
    $('empty').querySelector('b').textContent = 'Open an avatar';
  } finally {
    if (gltf && gltf.scene !== vrm?.scene) VRMUtils.deepDispose(gltf.scene);
  }
}
function highlight(id, value) {
  for (const button of $(id).children) button.setAttribute('aria-pressed', button.textContent === value);
}
function buttons(id, items, run) {
  for (const name of Object.keys(items)) {
    const button = document.createElement('button');
    button.textContent = name;
    button.onclick = () => run(name);
    $(id).append(button);
  }
}
if (studio) {
  buttons('cameras', presets, frame);
  buttons('expressions', emotions, expression);
  buttons('gestures', Object.fromEntries(Object.entries(gestures).filter(([k]) => !['stretch', 'laugh_hard', 'victory', 'cheer', 'slump', 'dance'].includes(k))), gesture);
  buttons('tune-presets', tuningPresets, p => pushTuning(tuningPresets[p]));
  for (const [id, key] of [
    ['tune-spring', 'spring_stiffness'],
    ['tune-talk', 'talk_amplitude'],
    ['tune-gesture', 'gesture_amplitude'],
    ['tune-sway', 'idle_sway'],
  ]) {
    $(id).oninput = e => pushTuning({ [key]: parseFloat(e.target.value) });
  }
  frame(preset);
  expression(emotion);
  $('stop').onclick = stopClip;
  $('open').onclick = () => $('file').click();
  $('file').onchange = ({ target }) => {
    if (target.files.length) load(target.files[0]);
    target.value = '';
  };
  window.ondragover = e => e.preventDefault();
  window.ondrop = e => {
    e.preventDefault();
    if (e.dataTransfer.files.length) load(e.dataTransfer.files[0]);
  };
}
let frames = 0, sample = 0, nextHud = 0;
function hud(t) {
  frames++;
  if (t < nextHud) return;
  nextHud = t + .06;
  if (t - sample >= 1) {
    $('fps').textContent = `${Math.round(frames / (t - sample))} FPS`;
    frames = 0;
    sample = t;
  }
  $('phase').textContent = listening ? 'Listening' : thinking ? 'Thinking' : speaking ? 'Speaking' : 'Idle';
  $('level').style.transform = `scaleX(${weight})`;
  $('viseme').textContent = viseme || 'Off';
}
const TEL_BONES = [
  'hips', 'spine', 'chest', 'upperChest', 'neck', 'head',
  'leftShoulder', 'rightShoulder', 'leftUpperArm', 'rightUpperArm',
  'leftLowerArm', 'rightLowerArm', 'leftHand', 'rightHand',
  'leftUpperLeg', 'rightUpperLeg',
  'leftIndexProximal', 'rightIndexProximal', 'leftMiddleProximal', 'rightMiddleProximal',
];
const prevBoneQ = new Map();
const tmpHeadW = new THREE.Vector3(), tmpMouthW = new THREE.Vector3(), tmpPtA = new THREE.Vector3(), tmpPtB = new THREE.Vector3(), tmpMid = new THREE.Vector3();
const tel = {
  frames: 0, dtSum: 0, dtMax: 0, hitches: 0, lastPost: 0,
  spanMin: new Map(), spanMax: new Map(),
  hipsMin: [Infinity, Infinity, Infinity], hipsMax: [-Infinity, -Infinity, -Infinity],
  maxStepDeg: 0, peakVelDegS: 0, snapCount: 0, worstBone: '',
  minHandMouthCm: Infinity, faceOccludedFrames: 0, jawOpenMax: 0,
  visemesOk: 0, visemesDroppedStale: 0, visemesDroppedNotSpeaking: 0,
};
function resetTelWindow(t) {
  tel.frames = 0; tel.dtSum = 0; tel.dtMax = 0; tel.hitches = 0; tel.lastPost = t;
  tel.spanMin.clear(); tel.spanMax.clear();
  tel.hipsMin = [Infinity, Infinity, Infinity];
  tel.hipsMax = [-Infinity, -Infinity, -Infinity];
  tel.maxStepDeg = 0; tel.peakVelDegS = 0; tel.snapCount = 0; tel.worstBone = '';
  tel.minHandMouthCm = Infinity; tel.faceOccludedFrames = 0; tel.jawOpenMax = 0;
  tel.visemesOk = 0; tel.visemesDroppedStale = 0; tel.visemesDroppedNotSpeaking = 0;
}
function quatAngleDeg(q1, q2) {
  const d = clamp(Math.abs(q1.dot(q2)), 0, 1);
  return 2 * Math.acos(d) * 180 / PI;
}
function recordTelemetryFrame(t, dt) {
  if (!vrm) return;
  if (tel.lastPost === 0) tel.lastPost = t;
  // A reset frame has no interval to measure; count only elapsed intervals.
  if (dt > 0) {
    tel.frames++;
    tel.dtSum += dt;
    if (dt > tel.dtMax) tel.dtMax = dt;
    if (dt > .045) tel.hitches++;
  }
  const jaw = Math.max(morphState[ARKIT_IDX.jawOpen] * 1.85, weight * 1.15);
  if (jaw > tel.jawOpenMax) tel.jawOpenMax = jaw;

  for (const name of TEL_BONES) {
    const entry = bones.get(name);
    if (!entry) continue;
    const qNow = entry.node.quaternion;
    const restDeg = quatAngleDeg(entry.q, qNow);
    tel.spanMin.set(name, Math.min(tel.spanMin.get(name) ?? Infinity, restDeg));
    tel.spanMax.set(name, Math.max(tel.spanMax.get(name) ?? -Infinity, restDeg));
    const qPrev = prevBoneQ.get(name);
    if (qPrev) {
      const stepDeg = quatAngleDeg(qPrev, qNow);
      const vel = stepDeg / Math.max(dt, .004);
      if (stepDeg > tel.maxStepDeg) {
        tel.maxStepDeg = stepDeg;
        tel.worstBone = name;
      }
      if (vel > tel.peakVelDegS) tel.peakVelDegS = vel;
      if (stepDeg > 4.5 && dt < .045) tel.snapCount++;
      qPrev.copy(qNow);
    } else {
      prevBoneQ.set(name, qNow.clone());
    }
  }
  const hipsNode = bones.get('hips')?.node;
  if (hipsNode) {
    const p = hipsNode.position;
    const arr = [p.x, p.y, p.z];
    for (let k = 0; k < 3; k++) {
      if (arr[k] < tel.hipsMin[k]) tel.hipsMin[k] = arr[k];
      if (arr[k] > tel.hipsMax[k]) tel.hipsMax[k] = arr[k];
    }
  }
  const headNode = bones.get('head')?.node;
  if (headNode && height > 0) {
    headNode.getWorldPosition(tmpHeadW);
    tmpMouthW.set(tmpHeadW.x, tmpHeadW.y - .035 * height, tmpHeadW.z + .075 * height * facing);
    let occluded = false;
    for (const side of ['left', 'right']) {
      const handNode = bones.get(side + 'Hand')?.node;
      const elbowNode = bones.get(side + 'LowerArm')?.node;
      if (!handNode) continue;
      handNode.getWorldPosition(tmpPtA);
      const pts = [tmpPtA];
      if (elbowNode) {
        elbowNode.getWorldPosition(tmpPtB);
        tmpMid.copy(tmpPtA).add(tmpPtB).multiplyScalar(.5);
        pts.push(tmpMid);
      }
      for (const pt of pts) {
        const distCm = pt.distanceTo(tmpMouthW) * 100;
        if (distCm < tel.minHandMouthCm) tel.minHandMouthCm = distCm;
        if (Math.abs(pt.x - tmpMouthW.x) < .075 * height
          && Math.abs(pt.y - tmpMouthW.y) < .065 * height
          && (pt.z - tmpMouthW.z) * facing > -.02 * height) {
          occluded = true;
        }
      }
    }
    if (occluded) tel.faceOccludedFrames++;
  }
  if (t - tel.lastPost >= 1) flushTelemetry(t);
}
function flushTelemetry(t) {
  const span = name => Math.max(0, (tel.spanMax.get(name) ?? 0) - (tel.spanMin.get(name) ?? 0));
  const headSpan = span('head') + .5 * span('neck');
  const torsoSpan = span('spine') + span('chest') + span('upperChest');
  const armsSpan = Math.max(span('leftUpperArm') + span('leftLowerArm'), span('rightUpperArm') + span('rightLowerArm'));
  const fingersSpan = Math.max(span('leftIndexProximal'), span('rightIndexProximal'), span('leftMiddleProximal'), span('rightMiddleProximal'));
  const hipsLegsSpan = Math.max(span('hips'), span('leftUpperLeg'), span('rightUpperLeg'));
  const hipsShiftCm = tel.hipsMax[0] > -Infinity
    ? Math.hypot(tel.hipsMax[0] - tel.hipsMin[0], tel.hipsMax[1] - tel.hipsMin[1], tel.hipsMax[2] - tel.hipsMin[2]) * 100
    : 0;
  let topLayer = null;
  for (const l of clipLayers) if (!topLayer || l.weight > topLayer.weight) topLayer = l;
  const dtAvg = tel.frames ? tel.dtSum / tel.frames : 0;
  const payload = {
    fps: dtAvg > 0 ? 1 / dtAvg : 0,
    dt_avg_ms: dtAvg * 1000,
    dt_max_ms: tel.dtMax * 1000,
    hitches: tel.hitches,
    rig_tier: rigTier,
    phase: listening ? 'listening' : thinking ? 'thinking' : speaking ? 'speaking' : 'idle',
    emotion,
    active_gestures: [...active.keys()],
    active_vrma: topLayer ? topLayer.compiled.name : '',
    vrma_weight: topLayer ? topLayer.weight : 0,
    head_span_deg: headSpan,
    torso_span_deg: torsoSpan,
    arms_span_deg: armsSpan,
    fingers_span_deg: fingersSpan,
    hips_legs_span_deg: hipsLegsSpan,
    hips_shift_cm: hipsShiftCm,
    max_step_deg: tel.maxStepDeg,
    peak_vel_deg_s: tel.peakVelDegS,
    snap_count: tel.snapCount,
    worst_bone: tel.worstBone,
    min_hand_mouth_cm: Number.isFinite(tel.minHandMouthCm) ? tel.minHandMouthCm : 0,
    face_occluded_frames: tel.faceOccludedFrames,
    jaw_open_max: tel.jawOpenMax,
    visemes_ok: tel.visemesOk,
    visemes_dropped_stale: tel.visemesDroppedStale,
    visemes_dropped_not_speaking: tel.visemesDroppedNotSpeaking,
  };
  if (studio) {
    const el = $('telemetry-line');
    if (el) {
      el.textContent = `Torso ${torsoSpan.toFixed(1)}° · Arms ${armsSpan.toFixed(1)}° · Clear ${payload.min_hand_mouth_cm.toFixed(0)}cm · Snaps ${tel.snapCount}`;
    }
  }
  resetTelWindow(t);
  fetch('/avatar/telemetry', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify(payload),
  }).catch(() => {});
}

function applySpeciesIdle(t) {
  if (earIdleOn && earBones.length) {
    const twitch = Math.pow(Math.max(0, sin(t * 2.1) * sin(t * 5.7)), 6);
    for (const b of earBones) {
      if (!b.isSpring) b.node.quaternion.copy(b.q);
      const rx = .03 * sin(t * 1.8) + .08 * affect.sad - .08 * affect.surprised;
      const rz = b.side * (.04 * sin(t * 1.4) + .16 * twitch);
      b.node.quaternion.multiply(delta.setFromEuler(angles.set(rx, 0, rz, 'ZXY')));
    }
  }
  if (tailIdleOn && tailBones.length) {
    for (let i = 0; i < tailBones.length; i++) {
      const b = tailBones[i];
      if (!b.isSpring) b.node.quaternion.copy(b.q);
      const rx = .05 * sin(t * 1.9 - i * .4);
      const ry = (.14 + .08 * energy) * sin(t * (2.6 + energy) - i * .55);
      b.node.quaternion.multiply(delta.setFromEuler(angles.set(rx, ry, 0, 'ZXY')));
    }
  }
}
let request, previous = 0, next = 0, stageActive = true, compactStage = false;
let fullStagePreset = preset;
function resetFrameClock() {
  previous = 0;
  next = 0;
  resetTelWindow(now());
  prevBoneQ.clear();
}
// The Studio parent keeps this frame mounted between views. Pause hidden work
// and do not count time spent hidden as a rendering hitch on resume.
window.addEventListener('message', event => {
  if (event.origin !== location.origin || event.source !== window.parent || event.data?.type !== 'nova-stage-visibility' || typeof event.data.active !== 'boolean') return;
  if (typeof event.data.compact === 'boolean' && compactStage !== event.data.compact) {
    if (event.data.compact) fullStagePreset = preset;
    compactStage = event.data.compact;
    document.documentElement.classList.toggle('compact', compactStage);
    if (controls) controls.enabled = !compactStage;
    frame(compactStage ? 'bust' : fullStagePreset);
  }
  if (stageActive !== event.data.active) { stageActive = event.data.active; resetFrameClock(); }
});
document.addEventListener('visibilitychange', resetFrameClock);
function animate(ms) {
  request = requestAnimationFrame(animate);
  if (!stageActive || document.hidden) return;
  if (ms + .5 < next) return;
  const interval = 1000 / 60;
  next = (ms - next >= interval ? ms : next) + interval;
  const t = ms / 1000;
  const frameDt = previous > 0 ? Math.max(0, t - previous) : 0;
  const dt = Math.min(frameDt, .05);
  previous = t;
  if (frameTime !== -Infinity && t - frameTime > stale) silence();
  if (studio) hud(t);
  if (!vrm) return;
  basePose();
  stepClips(dt);
  resetFrameTargets();
  idle(t, dt);
  conversation(t, dt);
  overlay(t);
  animateFingers(t, dt);
  applySpringRig(dt);
  updateFaceState(t, dt);
  vrm.update(dt);
  applySpeciesIdle(t);
  applyDirectMorphs();
  // Animation remains clamped for stability, but telemetry must record real stalls.
  recordTelemetryFrame(t, frameDt);
  renderer.render(scene, camera);
}
fetch('/avatar/tuning', { cache: 'no-store' }).then(r => r.ok ? r.json() : null).then(applyTuning).catch(() => {});
loadCatalog();
load();
request = requestAnimationFrame(animate);
window.addEventListener('pagehide', event => {
  if (event.persisted) return;
  generation++;
  loadAbort?.abort();
  cancelAnimationFrame(request);
  events.close();
  resize.disconnect();
  controls?.dispose();
  disposeModel();
  renderer.dispose();
});
