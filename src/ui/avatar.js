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
if (!Object.hasOwn(presets, preset)) preset = 'bust';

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
let talk = 0, listen = 0, ponder = 0, cadence = 0, pauseAt = -Infinity;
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
  for (const vowel in mouth) {
    mouth[vowel] = 0;
    vrm?.expressionManager?.setValue(vowel, 0);
  }
}
function face(t, dt) {
  const manager = vrm.expressionManager;
  if (t > blinkAt + .155) blinkAt = t + 2 + Math.random() * 4;
  const blink = t < blinkAt ? 0 : sin((t - blinkAt) * PI / .155);
  if (!mixer || squint) manager?.setValue('blink', Math.max(blink, squint));
  for (const channel in affect) {
    let target = emotions[emotion][channel] ?? 0;
    if (channel === 'happy') target += smile + .14 * Math.max(0, valence);
    if (channel === 'sad') target += .14 * Math.max(0, -valence);
    if (channel === 'surprised') target += surprise;
    affect[channel] = damp(affect[channel], Math.min(1, target), 8, dt);
    if (!mixer || speaking) manager?.setValue(channel, affect[channel]);
  }
  for (const vowel in mouth) {
    mouth[vowel] = damp(mouth[vowel], vowel === viseme ? weight : 0, 36, dt);
    if (!mixer || speaking) manager?.setValue(vowel, mouth[vowel]);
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
  const breath = sin(t * 1.8) + .25 * sin(t * 3.4);
  const sway = sin(t * .81);
  const hips = bones.get('hips').node;
  hips.position.x += facing * height * .009 * sway;
  hips.position.y += height * .002 * breath;
  rotate('hips', 0, .025 * sway, -.014 * sway);
  rotate('spine', -.012 * breath + .055 * listen, .025 * sin(t * .67), .023 * sway);
  rotate('chest', -.017 * breath, 0, 0);
  rotate('neck', -.09 * lookY, .12 * lookX, 0);
  rotate('head', .025 * sin(t * 1.19) - .16 * lookY, .17 * lookX, .022 * sin(t * .9) + .09 * listen - .15 * ponder);
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? -1 : 1;
    rotate(side + 'UpperArm', 0, sign * (.1 + .04 * sway), sign * (1.32 + .025 * breath));
    rotate(side + 'LowerArm', 0, sign * .24, sign * .07);
    rotate(side + 'Hand', 0, 0, sign * .08);
  }
}
function conversation(t, dt) {
  listen = damp(listen, +listening, 6, dt);
  ponder = damp(ponder, +thinking, 5, dt);
  talk = damp(talk, +speaking, 9, dt);
  cadence += dt * (4.5 + 3 * energy);
  const beat = talk * (.22 + .78 * energy) * (.44 + Math.min(.9, rms * 5) + weight * .35);
  const nod = t - pauseAt;
  const micro = nod >= 0 && nod < .52 ? .105 * sin(nod * PI / .52) ** 2 : 0;
  // Posture carries the same affect on rigs that only have vowels and blink.
  const { happy, sad, angry, relaxed, surprised } = affect;
  rotate('head', .24 * sad + .12 * angry - .09 * happy - .23 * surprised,
    -.18 * angry + .08 * relaxed, .14 * happy - .15 * sad - .08 * relaxed);
  rotate('spine', .14 * sad - .11 * surprised + .07 * angry, 0, -.05 * happy);
  rotate('head', micro + beat * .085 * sin(cadence) - talk * valence * .045,
    .065 * beat * sin(cadence * .44), .04 * beat * sin(cadence * .68));
  rotate('spine', .03 * beat * sin(cadence - .65), .045 * beat * sin(cadence * .52), 0);
  rotate('leftLowerArm', 0, -beat * (.21 + .16 * sin(cadence)), 0);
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

function stopSpeech() {
  speaking = false;
  talk = 0;
  active.clear();
  silence();
}
function reset() {
  stopSpeech();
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
    case 'speech_start':
      silence();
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
      break;
    }
    case 'avatar_state': command(data); break;
    case 'speech_end': stopSpeech(); break;
    case 'speech_cancel': case 'turn_cancel': reset(); break;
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
  frame(preset);
  gaze.position.copy(camera.position);
  $('empty').hidden = true;
  modelName = name;
  status(name);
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
  face(t, dt);
  vrm.update(dt);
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
