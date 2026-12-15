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
const key = new THREE.DirectionalLight(0xfff4ed, 2.1);
key.position.set(-2, 3, 4);
const rim = new THREE.DirectionalLight(0xc3deff, 1.6);
rim.position.set(2, 2, -3);
scene.add(key, rim, new THREE.HemisphereLight(0xffffff, 0xdbdbea, 1.65));
const gaze = new THREE.Object3D();
scene.add(gaze);
let vrm, mixer, modelName, height, head, floor, facing;
const presets = { bust: 0.38, half: 0.76, full: 1.13 };
let preset = new URLSearchParams(location.search).get('cam');
if (!Object.hasOwn(presets, preset)) preset = 'half';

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

// Only animate normalized bones. Keep the mixer pose separate so additive offsets never accumulate.
const bones = new Map();
const delta = new THREE.Quaternion(), angles = new THREE.Euler();
function rotate(name, x, y, z) {
  const bone = bones.get(name)?.node;
  // VRM 0 faces -Z before rotateVRM0; its normalized bones still use that local basis.
  if (bone) bone.quaternion.multiply(delta.setFromEuler(angles.set(x * facing, y, z * facing, 'ZXY')));
}
function restorePose() {
  for (const { node, q, p } of bones.values()) {
    node.quaternion.copy(q);
    node.position.copy(p);
  }
}
function basePose(dt) {
  restorePose();
  if (!mixer) return;
  mixer.update(dt);
  rememberPose();
}
function rememberPose() {
  for (const { node, q, p } of bones.values()) {
    q.copy(node.quaternion);
    p.copy(node.position);
  }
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
  eyeClose = Math.max(blink, squint);
  const inAfterglow = !speaking && t < afterglowUntil;
  const restScale = (!speaking && !inAfterglow) ? .22 : 1;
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
    let target = (emotions[emotion][channel] ?? 0) * restScale;
    if (channel === 'happy') target += smile + .14 * Math.max(0, valence) + neuroEm[3] * .55;
    if (channel === 'sad') target += .14 * Math.max(0, -valence) + neuroEm[5] * .55;
    if (channel === 'angry') target += neuroEm[0] * .55;
    if (channel === 'surprised') target += surprise + neuroEm[6] * .6 + bargeFlash * .65;
    affect[channel] = damp(affect[channel], Math.min(1, target), 8, dt);
  }
  for (const vowel in mouth) {
    const tgt = vowel === viseme ? weight : 0;
    mouth[vowel] = damp(mouth[vowel], tgt, tgt > mouth[vowel] ? 48 : 34, dt);
  }

  if ((rigTier === 'vroid-fcl' || rigTier === 'arkit52') && !mixer) {
    // Zero presets before vrm.update(dt); applyDirectMorphs() writes raw morphs right after vrm.update(dt).
    for (const c of ['happy', 'sad', 'relaxed', 'angry', 'surprised', 'blink', 'aa', 'ih', 'ou', 'ee', 'oh']) {
      manager?.setValue(c, 0);
    }
    return;
  }

  if (!mixer || squint) manager?.setValue('blink', eyeClose);
  const mouthOpen = Math.max(mouth.aa, mouth.oh, mouth.ee, mouth.ih, mouth.ou, weight);
  const mouthDuck = clamp(1 - .42 * mouthOpen, 0, 1);
  for (const channel in affect) {
    if (!mixer || speaking) {
      const v = (channel === 'happy' || channel === 'sad' || channel === 'angry') ? affect[channel] * mouthDuck : affect[channel];
      manager?.setValue(channel, v);
    }
  }
  for (const vowel in mouth) {
    if (!mixer || speaking) manager?.setValue(vowel, mouth[vowel]);
  }
}

function applyDirectMorphs() {
  if (mixer) return;
  if (rigTier === 'vroid-fcl') {
    const m = name => morphState[ARKIT_IDX[name]];
    const rawJaw = Math.max(m('jawOpen') * 1.85, weight * 1.15) * (1 - m('mouthClose') * .65);
    const jaw = clamp(rawJaw, 0, 1);
    const openDuck = clamp(1 - .55 * jaw, 0, 1);
    const blinkDuck = clamp(1 - eyeClose, 0, 1);
    const isTeasing = emotion === 'teasing';
    const isAnnoyed = emotion === 'annoyed' || emotion === 'angry';
    const isShy = emotion === 'shy';

    setRawMorph('Fcl_EYE_Close_L', isTeasing ? Math.max(eyeClose, .18) : isAnnoyed ? Math.max(eyeClose, .16) : eyeClose);
    setRawMorph('Fcl_EYE_Close_R', isAnnoyed ? Math.max(eyeClose, .16) : eyeClose);
    setRawMorph('Fcl_EYE_Fun', (isTeasing ? .72 : affect.happy * .35) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_L', Math.max(affect.happy * .75, m('cheekSquintLeft') * 1.3) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_R', Math.max(affect.happy * .75, m('cheekSquintRight') * 1.3) * blinkDuck);
    setRawMorph('Fcl_EYE_Angry', Math.max(affect.angry * .85, isAnnoyed ? .55 : 0));
    setRawMorph('Fcl_EYE_Sorrow', Math.max(affect.sad * .85, isShy ? .45 : 0));
    setRawMorph('Fcl_EYE_Surprised', Math.max(affect.surprised, m('eyeWideLeft') * 1.2, m('eyeWideRight') * 1.2) * blinkDuck);
    setRawMorph('Fcl_EYE_Spread', affect.surprised * .65 * blinkDuck);

    setRawMorph('Fcl_BRW_Surprised', Math.max(affect.surprised, m('browInnerUp') * 1.1, (m('browOuterUpLeft') + m('browOuterUpRight')) * .65));
    setRawMorph('Fcl_BRW_Angry', Math.max(affect.angry, (m('browDownLeft') + m('browDownRight')) * .7, isAnnoyed ? .45 : 0));
    setRawMorph('Fcl_BRW_Sorrow', Math.max(affect.sad, neuroEm[2] * .7, m('browInnerUp') * .5 * (1 - affect.surprised)));
    setRawMorph('Fcl_BRW_Fun', Math.max(affect.happy * .7, isTeasing ? .65 : 0));
    setRawMorph('Fcl_BRW_Joy', affect.happy * .45);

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
    setRawMorph('Fcl_MTH_Small', m('mouthClose') * .55);
    setRawMorph('Fcl_MTH_Fun', Math.max(affect.happy * .6, isTeasing ? .5 : 0, (m('mouthSmileLeft') + m('mouthSmileRight')) * .6) * openDuck);
    setRawMorph('Fcl_MTH_Joy', affect.happy * .45 * openDuck);
    setRawMorph('Fcl_MTH_SkinFung_L', isTeasing ? .55 * openDuck : 0);
    setRawMorph('Fcl_MTH_Up', (m('mouthSmileLeft') + m('mouthSmileRight')) * .45 * openDuck);
    setRawMorph('Fcl_MTH_Down', Math.max(affect.sad * .6, (m('mouthFrownLeft') + m('mouthFrownRight')) * .65) * openDuck);
    setRawMorph('Fcl_MTH_Angry', Math.max(affect.angry * .6, (m('mouthPressLeft') + m('mouthPressRight')) * .5) * openDuck);
    setRawMorph('Fcl_MTH_Sorrow', affect.sad * .45 * openDuck);
    setRawMorph('Fcl_MTH_Surprised', affect.surprised * .45 * openDuck);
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
  if (mixer) return;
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
    nextStanceAt = t + 3.5 + Math.random() * 3.0;
    stanceTarget = (stanceTarget >= 0 ? -1 : 1) * (.48 + Math.random() * .42);
  }
  const attBias = (emotion === 'teasing' || emotion === 'annoyed') ? 1.15 : 1;
  stance = damp(stance, clamp(stanceTarget * attBias, -1, 1), speaking ? 3.5 : 2.1, dt);
  const bounceTgt = -.008 * pulse + .005 * affect.happy * sin(t * 5.2);
  hipBounce = damp(hipBounce, bounceTgt, 12, dt);

  const hips = bones.get('hips')?.node;
  if (hips) {
    hips.position.x += facing * height * (.046 * stance + .012 * sway);
    hips.position.y += height * (-.011 * Math.abs(stance) + .004 * breath + hipBounce);
    hips.position.z += facing * height * (.014 * listen - .01 * affect.surprised);
  }
  const pelvisRoll = -.095 * stance - .025 * sway;
  const pelvisYaw = .11 * stance + .035 * sin(t * .7);
  const pelvisPitch = .035 * listen - .02 * Math.abs(stance);
  rotate('hips', pelvisPitch, pelvisYaw, pelvisRoll);

  const legZ = -.095 * stance - .024 * sway;
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const free = clamp(-sign * stance, 0, 1);
    const knee = .06 + .22 * free + Math.max(0, -hipBounce * 6);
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
  if (mixer) return;
  const breath = sin(t * 1.9) + .25 * sin(t * 3.5);
  const sway = sin(t * .92);
  hipsAndLegs(t, dt, breath, sway);
  rotate('spine', -.018 * breath + .075 * listen, .042 * sin(t * .67) - .03 * sway, .045 * stance + .028 * sway);
  rotate('chest', -.026 * breath, .024 * sin(t * .53), .04 * stance - .015 * sway);
  rotate('upperChest', -.022 * breath, -.02 * stance, .035 * stance);
  rotate('neck', -.11 * lookY + .035 * sin(t * 1.1), .15 * lookX, .018 * sin(t * .77));
  rotate('head', .045 * sin(t * 1.25) - .18 * lookY, .21 * lookX + .035 * sin(t * .61), .04 * sin(t * .9) + .13 * listen - .19 * ponder - .04 * stance);
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const armShift = side === 'right' ? ponder * .48 : 0;
    rotate(side + 'Shoulder', 0, 0, -sign * (.045 + .02 * breath));
    rotate(side + 'UpperArm', .08 + armShift * .25, sign * (.18 + .05 * sway + armShift * .65), sign * (1.20 + .035 * breath - armShift * .22));
    rotate(side + 'LowerArm', 0, sign * (.44 + .06 * breath + armShift * 1.1), sign * .12);
    rotate(side + 'Hand', -.06, sign * .14, sign * .14);
  }
}
// A phrase chooses an archetype and weight shift. Syllables accent it without pumping the jaw.
const hands = ['left', 'right'].map((side, i) => ({
  side, sign: i ? 1 : -1, lift: 0, bend: 0, wrist: 0, turn: 0, arch: 0,
}));
let lead = 1, paired = false, open = false, phraseArch = 0, nextPhrase = 0;
let lastSound = -Infinity, lastAccent = -Infinity, envelope = 0, accent = 0, pulse = 0;
function speechMotion(t, dt) {
  const volume = speaking ? clamp(Math.max(rms * 7.5, weight), 0, 1) : 0;
  const onset = volume > .025 && t - lastSound > .22;
  if (volume > .025) lastSound = t;
  if (volume > .025 && (onset || t >= nextPhrase)) {
    lead = -lead;
    let nextArch = Math.floor(Math.random() * 6);
    if (nextArch === phraseArch) nextArch = (nextArch + 1 + Math.floor(Math.random() * 4)) % 6;
    phraseArch = nextArch;
    paired = phraseArch === 3 || phraseArch === 5 || (!paired && Math.random() < .35 + .35 * energy);
    open = phraseArch === 0 || phraseArch === 3 || Math.random() < .6;
    if (Math.random() < .55) stanceTarget = lead * (.55 + Math.random() * .35);
    nextPhrase = t + 1.05 + Math.random() * .95 - .45 * energy;
  }
  if (volume > envelope + .12 && t - lastAccent > .38 - .15 * energy) {
    accent = volume;
    lastAccent = t;
  }
  envelope = damp(envelope, volume, volume > envelope ? 14 : 6, dt);
  pulse = damp(pulse, accent, 14, dt);
  accent = damp(accent, 0, 5, dt);
  const voice = speaking ? 1 - smoothstep(t - lastSound, .18, .65) : 0;
  const emphasis = (.5 + energy * .5) * (envelope * .45 + pulse);
  const occupied = mixer || active.has('shrug') || active.has('bow');
  for (const hand of hands) {
    const { side, sign } = hand;
    hand.arch = phraseArch;
    const busy = occupied || (sign === 1 && (active.has('wave') || active.has('point')));
    const strength = phraseArch === 1 ? (sign === lead ? 1 : .65) : (sign === lead ? 1 : paired ? .85 : .2);
    const target = busy ? 0 : voice * strength * (.82 + energy * .18 + emphasis * .16);
    const speed = sign === lead ? 6.5 + energy * 3 : 5;
    hand.lift = damp(hand.lift, target, busy ? 18 : speed, dt);
    hand.bend = damp(hand.bend, hand.lift, busy ? 24 : 12, dt);
    hand.wrist = damp(hand.wrist, hand.bend, busy ? 28 : 10, dt);
    hand.turn = damp(hand.turn, open ? 1 : 0, 5, dt);
    if (mixer || hand.wrist + hand.lift < .002) continue;
    const { lift, bend, wrist, turn } = hand;
    const isOffHip = phraseArch === 1 && sign !== lead;
    if (isOffHip) {
      rotate(side + 'Shoulder', 0, 0, -sign * .08 * lift);
      rotate(side + 'UpperArm', -.1 * lift, -sign * .15 * lift, -sign * .28 * lift);
      rotate(side + 'LowerArm', 0, sign * 1.65 * bend, sign * .35 * bend);
      rotate(side + 'Hand', .22 * wrist, -sign * .25 * wrist, -sign * .3 * wrist);
    } else if (phraseArch === 2 && sign === lead) {
      rotate(side + 'Shoulder', 0, sign * .14 * lift, -sign * .16 * lift);
      rotate(side + 'UpperArm', .18 * lift, sign * (.85 + .15 * emphasis) * lift, -sign * .26 * lift);
      rotate(side + 'LowerArm', 0, sign * (1.1 + .25 * emphasis) * bend, -sign * .18 * bend);
      rotate(side + 'Hand', -.32 * wrist, sign * .18 * wrist, -sign * .28 * emphasis * wrist);
    } else if (phraseArch === 4 && sign === lead) {
      rotate(side + 'Shoulder', 0, sign * .1 * lift, -sign * .12 * lift);
      rotate(side + 'UpperArm', .35 * lift, sign * .55 * lift, -sign * .15 * lift);
      rotate(side + 'LowerArm', 0, sign * (1.85 + .15 * emphasis) * bend, sign * .32 * bend);
      rotate(side + 'Hand', -.45 * wrist, -sign * .2 * wrist, sign * .22 * wrist);
    } else {
      const wide = phraseArch === 3 ? 1.35 : phraseArch === 5 ? 1.2 : 1;
      rotate(side + 'Shoulder', 0, sign * .11 * lift, -sign * .12 * lift);
      rotate(side + 'UpperArm', (.45 - .45 * turn) * lift, sign * (.38 * wide) * lift, -sign * (.22 + .18 * turn) * wide * lift);
      rotate(side + 'LowerArm', 0, sign * (1.42 + .26 * emphasis) * bend, -sign * (.28 * wide) * bend);
      rotate(side + 'Hand', -(.62 + .85 * turn) * wrist, sign * .3 * wrist, sign * (.26 - .5 * emphasis) * wrist);
    }
  }
  const lean = hands[1].lift - hands[0].lift;
  rotate('spine', .03 * envelope, .08 * lean, -.045 * lean);
  rotate('chest', -.04 * emphasis, .05 * lean, -.02 * lean);
  rotate('upperChest', -.03 * emphasis, .04 * lean, 0);
  rotate('head', .095 * emphasis - .045 * envelope * valence, -.06 * lean, .055 * lean);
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

// Each gesture engages torso, shoulders, arms, and fingers; unrelated gestures can overlap.
const gestures = {
  wave: [1.9, (a, u) => {
    handFingers.right.override = 'splay_open';
    rotate('upperChest', -.04 * a, .08 * a, -.06 * a);
    rotate('rightShoulder', 0, 0, -.16 * a);
    rotate('rightUpperArm', 0, .25 * a, -1.16 * a);
    rotate('rightLowerArm', 0, -.25 * a, -1.96 * a);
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
    rotate('leftShoulder', 0, 0, .38 * a);
    rotate('rightShoulder', 0, 0, -.38 * a);
    rotate('leftUpperArm', .15 * a, -.22 * a, .2 * a);
    rotate('rightUpperArm', .15 * a, .22 * a, -.2 * a);
    rotate('leftLowerArm', 0, -1.2 * a, .35 * a);
    rotate('rightLowerArm', 0, 1.2 * a, -.35 * a);
  }],
  bow: [1.65, a => {
    rotate('hips', .12 * a, 0, 0);
    rotate('spine', .48 * a, 0, 0);
    rotate('upperChest', .14 * a, 0, 0);
    rotate('head', .23 * a, 0, 0);
  }],
  point: [1.4, a => {
    handFingers.right.override = 'index_lead';
    rotate('upperChest', .06 * a, -.14 * a, 0);
    rotate('rightShoulder', 0, .14 * a, -.12 * a);
    rotate('rightUpperArm', 0, 1.18 * a, -.86 * a);
    rotate('rightLowerArm', 0, .25 * a, 0);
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
    rotate('head', -.15 * a, .3 * a, -.19 * a);
    rotate('rightUpperArm', .25 * a, .55 * a, -.18 * a);
    rotate('rightLowerArm', 0, 1.65 * a, .28 * a);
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
};
const active = new Map();
function gesture(name) {
  if (Object.hasOwn(gestures, name)) active.set(name, now());
}
function overlay(t) {
  smile = squint = surprise = 0;
  for (const [name, start] of active) {
    const [duration, apply] = gestures[name];
    const u = (t - start) / duration;
    if (u >= 1) active.delete(name);
    else apply(smoothstep(u, 0, .24) * smoothstep(1 - u, 0, .3), u);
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
  if (reason === 'emergency_stop') return reset();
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
const stale = .22;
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
      if (!speaking || wall < lastWall || age > stale) break;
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
    case 'speech_end': stopSpeech(false); break;
    case 'speech_cancel': case 'turn_cancel': stopSpeech(true); break;
    case 'session_end': reset(); break;
  }
}
events.onmessage = event => receive(JSON.parse(event.data));

function status(text, error = false) {
  $('status').textContent = text;
  $('status').classList.toggle('error', error);
}
function stopClip() {
  if (!mixer) return;
  restorePose();
  mixer.stopAllAction();
  mixer.uncacheRoot(vrm.scene);
  mixer = null;
  vrm.humanoid.resetNormalizedPose();
  vrm.expressionManager?.resetValues();
  if (vrm.lookAt) vrm.lookAt.autoUpdate = true;
  rememberPose();
  $('stop').hidden = true;
  status(modelName);
}
function play(animation, name) {
  if (!animation) throw new Error('No VRM animation in this file.');
  stopClip();
  restorePose();
  vrm.expressionManager?.resetValues();
  const clip = createVRMAnimationClip(animation, vrm);
  mixer = new THREE.AnimationMixer(vrm.scene);
  if (vrm.lookAt) vrm.lookAt.autoUpdate = false;
  mixer.clipAction(clip).play();
  $('stop').hidden = false;
  status(`${modelName} · Playing ${name}`);
}
function disposeModel() {
  if (!vrm) return;
  stopClip();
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
  buttons('gestures', gestures, gesture);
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
  basePose(dt);
  idle(t, dt);
  conversation(t, dt);
  overlay(t);
  animateFingers(t, dt);
  updateFaceState(t, dt);
  vrm.update(dt);
  applyDirectMorphs();
  renderer.render(scene, camera);
}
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
