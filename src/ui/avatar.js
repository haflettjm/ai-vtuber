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
      const w = boneOmega(name) * tuning.spring_stiffness;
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
  const blink = t < blinkAt ? 0 : sin((t - blinkAt) * PI / .155);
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
    setRawMorph('Fcl_EYE_Fun', (isTeasing ? .75 : Math.max(affect.happy * .65, affect.relaxed * .45)) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_L', Math.max(isLaughing ? affect.happy * .75 : affect.happy * .32, affect.relaxed * .45, m('cheekSquintLeft') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_R', Math.max(isLaughing ? affect.happy * .75 : affect.happy * .32, affect.relaxed * .45, m('cheekSquintRight') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Angry', Math.max(affect.angry * .92, isAnnoyed ? .65 : 0));
    setRawMorph('Fcl_EYE_Sorrow', Math.max(affect.sad * .92, isShy ? .55 : 0));
    setRawMorph('Fcl_EYE_Surprised', Math.max(affect.surprised * .95, m('eyeWideLeft') * 1.2, m('eyeWideRight') * 1.2) * blinkDuck);
    setRawMorph('Fcl_EYE_Spread', affect.surprised * .68 * blinkDuck);

    setRawMorph('Fcl_BRW_Surprised', Math.max(affect.surprised * .95, m('browInnerUp') * 1.1, (m('browOuterUpLeft') + m('browOuterUpRight')) * .65));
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
    for (let i = 0; i < 52; i++) {
      const n = ARKIT_52[i];
      const val = (n === 'eyeBlinkLeft' || n === 'eyeBlinkRight') ? eyeClose : morphState[i];
      const setter = arkitBindings.get(n);
      if (setter) setter(val);
    }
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
      if (h.arch === 1 && sign !== lead) profName = 'hip_rest';
      else if (h.arch === 2 && sign === lead) profName = 'index_lead';
      else if (h.arch === 3 || h.arch === 5) profName = 'splay_open';
      else if (h.arch === 4) profName = 'pinch_talk';
      else profName = h.turn > .5 ? 'cupped' : 'pinch_talk';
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
  if (t >= nextStanceAt) {
    nextStanceAt = t + 2.4 + Math.random() * 2.4;
    stanceTarget = (stanceTarget >= 0 ? -1 : 1) * (.55 + Math.random() * .4);
  }
  const swayAmp = tuning.idle_sway;
  const attBias = (emotion === 'teasing' || emotion === 'annoyed') ? 1.15 : 1;
  stance = damp(stance, clamp(stanceTarget * attBias * swayAmp, -1, 1), speaking ? 3.8 : 2.3, dt);
  const bounceTgt = (-.018 * pulse + .008 * envelope * sin(t * 6.2) + .006 * affect.happy * sin(t * 5.2)) * Math.max(.35, swayAmp);
  hipBounce = damp(hipBounce, bounceTgt, 12, dt);

  addHipsOffset(
    facing * height * (.052 * stance + .016 * sway * swayAmp),
    height * (-.012 * Math.abs(stance) + .005 * breath * swayAmp + hipBounce),
    facing * height * (.014 * listen - .01 * affect.surprised),
  );
  const pelvisRoll = -.115 * stance - .03 * sway * swayAmp;
  const pelvisYaw = .135 * stance + .045 * sin(t * .85) * swayAmp;
  const pelvisPitch = .035 * listen - .025 * Math.abs(stance);
  rotate('hips', pelvisPitch, pelvisYaw, pelvisRoll);

  const legZ = -.115 * stance - .03 * sway * swayAmp;
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const free = clamp(-sign * stance, 0, 1);
    const knee = .055 + .22 * free + Math.max(0, -hipBounce * 6);
    rotate(side + 'UpperLeg', -knee, -pelvisYaw * .45, legZ - pelvisRoll * .85);
    rotate(side + 'LowerLeg', 1.85 * knee, 0, 0);
    rotate(side + 'Foot', -.85 * knee, pelvisYaw * .3, -legZ + pelvisRoll * .85);
  }
  return { pelvisRoll, pelvisYaw };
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
  rotate('spine', -.034 * breath + .075 * listen, (.055 * sin(t * .67) - .032 * sway) * swayAmp, .058 * stance + .032 * sway);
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
  side, sign: i ? 1 : -1, lift: 0, bend: 0, wrist: 0, turn: 0, arch: 0,
}));
let lead = 1, paired = false, open = false, phraseArch = 0, nextPhrase = 0;
let lastSound = -Infinity, lastAccent = -Infinity, envelope = 0, accent = 0, pulse = 0;
function speechMotion(t, dt) {
  const volume = speaking ? clamp(Math.max(rms * 9.5, weight * 1.1), 0, 1) : 0;
  const onset = volume > .02 && t - lastSound > .55;
  if (volume > .02) lastSound = t;
  if (volume > .02 && (onset || t >= nextPhrase)) {
    lead = -lead;
    phraseArch = (phraseArch + 1) % 4;
    paired = phraseArch === 2 || phraseArch === 3;
    open = phraseArch === 0 || phraseArch === 2;
    if (Math.random() < .75) stanceTarget = lead * (.55 + Math.random() * .4);
    nextPhrase = t + 1.5 + Math.random() * 1.1 - .35 * energy;
  }
  if (volume > envelope + .09 && t - lastAccent > .38 - .12 * energy) {
    accent = volume;
    lastAccent = t;
  }
  envelope = damp(envelope, volume, volume > envelope ? 12 : 5, dt);
  pulse = damp(pulse, accent, 12, dt);
  accent = damp(accent, 0, 5, dt);
  const voice = speaking ? 1 - smoothstep(t - lastSound, .35, .95) : 0;
  const emphasis = (.55 + energy * .55) * (envelope * .65 + pulse);
  const talkAmp = tuning.talk_amplitude;
  let vrmaCover = 0;
  for (const layer of clipLayers) vrmaCover = Math.max(vrmaCover, layer.weight);
  const yieldScale = clamp(1 - .85 * vrmaCover, .1, 1);
  const occupied = active.has('shrug') || active.has('bow');
  for (const hand of hands) {
    const { side, sign } = hand;
    hand.arch = phraseArch;
    const busy = occupied || (sign === 1 && (active.has('wave') || active.has('point') || active.has('think')));
    const strength = phraseArch === 1 ? (sign === lead ? 1.05 : .65) : (sign === lead ? 1.05 : paired ? .82 : .24);
    const target = busy ? 0 : voice * strength * (.88 + energy * .18 + emphasis * .18) * talkAmp * yieldScale;
    const speed = sign === lead ? 5.8 + energy * 2 : 4.6;
    hand.lift = damp(hand.lift, target, busy ? 10 : speed, dt);
    hand.bend = damp(hand.bend, hand.lift, busy ? 12 : 9, dt);
    hand.wrist = damp(hand.wrist, hand.bend, busy ? 14 : 8, dt);
    hand.turn = damp(hand.turn, open ? 1 : 0, 4, dt);
    if (hand.wrist + hand.lift < .002) continue;
    const lift = clamp(hand.lift, 0, 1.4);
    const bend = clamp(hand.bend, 0, 1.3);
    const wrist = clamp(hand.wrist, 0, 1.3);
    const turn = hand.turn;
    const isOffHip = phraseArch === 1 && sign !== lead;
    if (isOffHip) {
      rotate(side + 'Shoulder', 0, 0, -sign * .07 * lift);
      rotate(side + 'UpperArm', -.05 * lift, -sign * .14 * lift, -sign * .28 * lift);
      rotate(side + 'LowerArm', 0, sign * clamp(.74 * bend, 0, .88), -sign * .16 * bend);
      rotate(side + 'Hand', .18 * wrist, -sign * .2 * wrist, -sign * .22 * wrist);
    } else {
      // Expressive outward forearms at waist/rib height, abducted clear of the mouth.
      const wide = phraseArch === 2 ? 1.3 : 1.05;
      rotate(side + 'Shoulder', 0, sign * .1 * lift, -sign * .12 * lift);
      rotate(side + 'UpperArm', (.22 - .12 * turn) * lift, sign * (.3 * wide) * lift, -sign * (.34 + .16 * turn) * wide * lift);
      rotate(side + 'LowerArm', 0, sign * clamp((.58 + .24 * emphasis) * bend, 0, .88), -sign * (.18 * wide) * bend);
      rotate(side + 'Hand', -(.42 + .48 * turn) * wrist, sign * .26 * wrist, sign * (.24 - .36 * emphasis) * wrist);
    }
  }
  const lean = (hands[1].lift - hands[0].lift) * Math.min(1.25, Math.max(.55, talkAmp));
  const talkHead = Math.min(1.4, talkAmp) * yieldScale;
  rotate('spine', (.065 * envelope - .04 * pulse) * talkHead, .11 * lean, -.06 * lean);
  rotate('chest', -.075 * emphasis * talkHead, .085 * lean, -.04 * lean);
  rotate('upperChest', -.055 * emphasis * talkHead, .065 * lean, -.025 * lean);
  rotate('head', (.14 * emphasis - .06 * envelope * valence) * talkHead, -.11 * lean, .095 * lean);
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
    rotate('rightLowerArm', 0, 1.05 * a, -.22 * a);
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
    rotate('leftUpperArm', -.18 * a, -.16 * a, 1.55 * a);
    rotate('rightUpperArm', -.18 * a, .16 * a, -1.55 * a);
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
    rotate('leftUpperArm', -.08 * a, -.16 * a, (-1.05 - .35 * pump) * a);
    rotate('rightUpperArm', -.08 * a, .16 * a, (1.05 + .35 * pump) * a);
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
    rotate('leftUpperArm', .1 * a, -.2 * a, -.45 * a - .25 * a * sw);
    rotate('rightUpperArm', .1 * a, .2 * a, .45 * a - .25 * a * sw);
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
  if (clipLayers.some(l => l.weight > .3)) return;
  if (Object.hasOwn(gestures, name)) active.set(name, now());
}
function overlay(t) {
  smile = squint = surprise = 0;
  for (const [name, start] of active) {
    const [duration, apply] = gestures[name];
    const u = (t - start) / duration;
    if (u >= 1) active.delete(name);
    else {
      const amp = smoothstep(u, 0, .24) * smoothstep(1 - u, 0, .3) * tuning.gesture_amplitude;
      apply(clamp(amp, 0, 1.6), u);
    }
  }
}

function stopSpeech(interrupted = false) {
  speaking = false;
  lastSound = -Infinity;
  active.clear();
  silence();
  if (interrupted) {
    bargeFlashUntil = now() + .45;
  } else {
    afterglowUntil = now() + .9;
  }
}
function softInterrupt() {
  stopSpeech(true);
  stopClip();
  listening = thinking = false;
}
function reset() {
  stopSpeech(false);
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
      if (wall < lastWall || age > stale) {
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
function disposeModel() {
  if (!vrm) return;
  clipLayers.length = 0;
  vrmaLibrary.clear();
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
  vrm.scene.traverse(obj => {
    if (!obj.isMesh || !obj.morphTargetDictionary || !obj.morphTargetInfluences) return;
    for (const [key, index] of Object.entries(obj.morphTargetDictionary)) {
      if (!meshMorphs.has(key)) meshMorphs.set(key, []);
      meshMorphs.get(key).push({ influences: obj.morphTargetInfluences, index });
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
  frame(preset);
  gaze.position.copy(camera.position);
  $('empty').hidden = true;
  modelName = name;
  status(`${name} · ${tierLabel}`);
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
const startup = new AbortController();
async function load(file) {
  const name = file?.name ?? 'model.vrm';
  const animation = /\.vrma$/i.test(name);
  if (!animation && !/\.vrm$/i.test(name)) return status('Choose a .vrm or .vrma file.', true);
  if (animation && !vrm) return status('Open a VRM first.', true);
  const ticket = ++generation;
  if (file) startup.abort();
  status(`Loading ${name}…`);
  let gltf;
  try {
    const source = file ?? await fetch('/avatar/model.vrm', { signal: startup.signal, redirect: 'error' });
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
  tel.frames++;
  tel.dtSum += dt;
  if (dt > tel.dtMax) tel.dtMax = dt;
  if (dt > .045) tel.hitches++;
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

let request, previous = 0, next = 0;
function animate(ms) {
  request = requestAnimationFrame(animate);
  if (ms + .5 < next) return;
  const interval = 1000 / 60;
  next = (ms - next >= interval ? ms : next) + interval;
  const t = ms / 1000, dt = Math.min(t - previous, .05);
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
  applyDirectMorphs();
  recordTelemetryFrame(t, dt);
  renderer.render(scene, camera);
}
fetch('/avatar/tuning', { cache: 'no-store' }).then(r => r.ok ? r.json() : null).then(applyTuning).catch(() => {});
load();
request = requestAnimationFrame(animate);
window.addEventListener('pagehide', event => {
  if (event.persisted) return;
  generation++;
  startup.abort();
  cancelAnimationFrame(request);
  events.close();
  resize.disconnect();
  controls?.dispose();
  disposeModel();
  renderer.dispose();
});
