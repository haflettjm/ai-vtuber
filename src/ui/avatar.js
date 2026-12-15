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
const presets = { bust: 0.37, half: 0.61, full: 1.13 };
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
  const hips = bones.get('hips').node;
  hips.position.x += facing * height * .016 * sway;
  hips.position.y += height * .003 * breath;
  rotate('hips', 0, .042 * sway, -.024 * sway);
  rotate('spine', -.018 * breath + .075 * listen, .042 * sin(t * .67) - .03 * sway, .034 * sway);
  rotate('chest', -.026 * breath, .024 * sin(t * .53), -.015 * sway);
  rotate('neck', -.11 * lookY + .035 * sin(t * 1.1), .15 * lookX, .018 * sin(t * .77));
  rotate('head', .045 * sin(t * 1.25) - .18 * lookY, .21 * lookX + .035 * sin(t * .61), .04 * sin(t * .9) + .13 * listen - .19 * ponder);
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    const armShift = side === 'right' ? ponder * .45 : 0;
    rotate(side + 'Shoulder', 0, 0, -sign * (.04 + .018 * breath));
    rotate(side + 'UpperArm', .08 + armShift * .3, sign * (.16 + .05 * sway), sign * (1.22 + .035 * breath - armShift * .25));
    rotate(side + 'LowerArm', 0, sign * (.42 + .06 * breath + armShift * 1.15), sign * .12);
    rotate(side + 'Hand', -.06, sign * .12, sign * .14);
    // Relax the fingers progressively from index to pinky instead of a flat T-pose hand.
    let curl = .18;
    for (const finger of ['Index', 'Middle', 'Ring', 'Little']) {
      rotate(side + finger + 'Proximal', 0, 0, sign * curl);
      rotate(side + finger + 'Intermediate', 0, 0, sign * curl * .8);
      curl += .07;
    }
  }
}
// A phrase chooses the pose. Syllables only accent it, so the arms don't pump with the jaw.
const hands = ['left', 'right'].map((side, i) => ({
  side, sign: i ? 1 : -1, lift: 0, bend: 0, wrist: 0, turn: 0,
}));
let lead = 1, paired = false, open = false, nextPhrase = 0;
let lastSound = -Infinity, lastAccent = -Infinity, envelope = 0, accent = 0, pulse = 0;
function speechMotion(t, dt) {
  const volume = speaking ? clamp(Math.max(rms * 7.5, weight), 0, 1) : 0;
  const onset = volume > .025 && t - lastSound > .22;
  if (volume > .025) lastSound = t;
  if (volume > .025 && (onset || t >= nextPhrase)) {
    lead = -lead;
    paired = !paired && Math.random() < .35 + .35 * energy;
    // Two inward sweeps would cross at the sternum. Keep paired palms apart.
    open = paired || Math.random() < .6;
    nextPhrase = t + 1.1 + Math.random() * .95 - .45 * energy;
  }
  if (volume > envelope + .12 && t - lastAccent > .42 - .15 * energy) {
    accent = volume;
    lastAccent = t;
  }
  envelope = damp(envelope, volume, volume > envelope ? 14 : 6, dt);
  pulse = damp(pulse, accent, 14, dt);
  accent = damp(accent, 0, 5, dt);
  const voice = speaking ? 1 - smoothstep(t - lastSound, .18, .65) : 0;
  const emphasis = (.45 + energy * .55) * (envelope * .4 + pulse);
  const occupied = mixer || active.has('shrug') || active.has('bow');
  for (const hand of hands) {
    const { side, sign } = hand;
    const busy = occupied || (sign === 1 && (active.has('wave') || active.has('point')));
    const strength = sign === lead ? 1 : paired ? .82 : .14;
    const target = busy ? 0 : voice * strength * (.8 + energy * .15 + emphasis * .15);
    // Shoulder initiates, forearm follows, wrist settles last.
    const speed = sign === lead ? 6 + energy * 3 : 5;
    hand.lift = damp(hand.lift, target, busy ? 18 : speed, dt);
    hand.bend = damp(hand.bend, hand.lift, busy ? 24 : 12, dt);
    hand.wrist = damp(hand.wrist, hand.bend, busy ? 28 : 10, dt);
    hand.turn = damp(hand.turn, open ? 1 : 0, 5, dt);
    if (mixer || hand.wrist + hand.lift < .002) continue;
    const { lift, bend, wrist, turn } = hand;
    rotate(side + 'Shoulder', 0, sign * .1 * lift, -sign * .1 * lift);
    rotate(side + 'UpperArm', (.48 - .48 * turn) * lift, sign * .32 * lift, -sign * (.18 + .14 * turn) * lift);
    rotate(side + 'LowerArm', 0, sign * (1.44 + .23 * emphasis) * bend, -sign * .26 * bend);
    rotate(side + 'Hand', -(.67 + .92 * turn) * wrist, sign * .28 * wrist, sign * (.26 - .48 * emphasis) * wrist);
    rotate(side + 'ThumbProximal', 0, -sign * .22 * wrist, 0);
    rotate(side + 'IndexProximal', 0, 0, -sign * .13 * wrist * turn);
  }
  const lean = hands[1].lift - hands[0].lift;
  rotate('spine', .025 * envelope, .07 * lean, -.035 * lean);
  rotate('chest', -.035 * emphasis, .04 * lean, 0);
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
  rotate('head', micro, 0, 0);
}

// Each gesture receives a smooth envelope and a normalized clock; unrelated gestures can overlap.
const gestures = {
  wave: [1.9, (a, u) => {
    rotate('rightUpperArm', 0, .22 * a, -1.12 * a);
    rotate('rightLowerArm', 0, -.25 * a, -1.96 * a);
    rotate('rightHand', 0, 0, .6 * a * sin(u * 6 * PI));
  }],
  nod: [.86, (a, u) => rotate('head', .26 * a * sin(u * 3 * PI), 0, 0)],
  shake: [1, (a, u) => rotate('head', 0, .36 * a * sin(u * 4 * PI), 0)],
  shrug: [1.2, a => {
    rotate('head', .08 * a, 0, -.13 * a);
    rotate('leftShoulder', 0, 0, .36 * a);
    rotate('rightShoulder', 0, 0, -.36 * a);
    rotate('leftLowerArm', 0, -1.15 * a, .35 * a);
    rotate('rightLowerArm', 0, 1.15 * a, -.35 * a);
  }],
  bow: [1.65, a => { rotate('spine', .57 * a, 0, 0); rotate('head', .23 * a, 0, 0); }],
  point: [1.4, a => {
    rotate('rightUpperArm', 0, 1.18 * a, -.86 * a);
    for (const finger of ['Middle', 'Ring', 'Little']) {
      rotate('right' + finger + 'Proximal', 0, 0, 1.25 * a);
      rotate('right' + finger + 'Intermediate', 0, 0, 1.4 * a);
    }
  }],
  laugh: [1.25, (a, u) => {
    smile = .8 * a;
    squint = .67 * a;
    const pulse = a * sin(u * PI * 9);
    rotate('head', -.19 * a + .09 * pulse, 0, .075 * a);
    rotate('chest', .075 * pulse, 0, 0);
  }],
  think: [2, a => { rotate('head', -.15 * a, .3 * a, -.19 * a); rotate('spine', 0, -.12 * a, 0); }],
  sigh: [1.6, (a, u) => {
    rotate('leftShoulder', 0, 0, -.18 * a);
    rotate('rightShoulder', 0, 0, .18 * a);
    rotate('spine', a * (u - .32) * .38, 0, 0);
    rotate('head', .23 * a, 0, 0);
  }],
  scoff: [.9, a => {
    squint = Math.max(squint, .48 * a);
    rotate('head', -.13 * a, -.42 * a, .12 * a);
  }],
  gasp: [.8, a => {
    surprise = .95 * a;
    rotate('chest', -.14 * a, 0, 0);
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
