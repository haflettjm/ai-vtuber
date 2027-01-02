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
// The control page shows Nova's real stage. ?old=1 keeps the earlier viewer.
let showLook = () => {}, refreshLook = () => {};
let stageLook = {}, stageLookVersion = 0;
let stageFrame = null;
const live = studio && new URLSearchParams(location.search).get('old') !== '1';
const controls = studio && !live ? new OrbitControls(camera, canvas) : null;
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
    }).then(r => { if (!r.ok) throw r; }).catch(() => status('Could not save the motion settings. Move a slider to try again.', true));
  }, 80);
}

function frame(name) {
  preset = name;
  if (!live) highlight('cameras', name);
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
// Body tracking: recordings of real people talking and standing. While she speaks the stage plays
// talking clips, otherwise quiet ones, and each next clip starts from a pose close to the one she is in.
const track = { lib: null, now: null, since: 0, w: 0, vel: 0, arms: 1, recent: [] };
const trackQ = new THREE.Quaternion(), trackQ2 = new THREE.Quaternion();
const armBone = /Shoulder|Arm|Hand|Thumb|Index|Middle|Ring|Little/;
// How much of the springs' own motion (nods, laughs, breath, stress) stays on top of a clip.
const overTrack = { head: .75, neck: .5, spine: .3, chest: .4, upperChest: .4 };
async function loadMotion() {
  try {
    const r = await fetch('/avatar/motion');
    if (!r.ok) return;
    const raw = await r.arrayBuffer(), size = new DataView(raw).getUint32(0, true);
    const head = JSON.parse(new TextDecoder().decode(new Uint8Array(raw, 4, size)));
    const width = head.bones.length * 4;
    let at = 4 + size;
    for (const c of head.clips) {
      c.q = new Int16Array(raw, at, c.n * width); at += c.n * width * 2;
      c.p = new Int16Array(raw, at, c.n * 3); at += c.n * 6;
    }
    track.lib = { ...head, width, arms: head.bones.map((b, k) => /Arm$/.test(b) ? k : -1).filter(k => k >= 0) };
  } catch (e) { console.warn('No body motion', e); }
}
function poseGap(clip, i) {
  // Distance from the pose on her now to frame i of a clip, over the arms.
  let sum = 0;
  for (const k of track.lib.arms) {
    const q = track.pose?.[k];
    if (!q) return 0;
    const a = i * track.lib.width + k * 4, v = clip.q;
    sum += 1 - Math.abs(q.x * v[a] + q.y * v[a + 1] + q.z * v[a + 2] + q.w * v[a + 3]) / 32767;
  }
  return sum;
}
function nextClip(kind) {
  const all = track.lib.clips.filter(c => c.kind === kind);
  const fresh = all.filter(c => !track.recent.includes(c));
  // Livelier clips when she is worked up, calmer ones when she is flat.
  const range = all.map(c => c.energy), lo = Math.min(...range), hi = Math.max(...range), want = lo + (hi - lo) * clamp(energy * 1.1 - .2, 0, 1);
  const ranked = (fresh.length ? fresh : all)
    .map(c => ({ c, cost: poseGap(c, 0) * 6 + (kind === 'talk' ? Math.abs(c.energy - want) / (hi - lo + .01) : 0) + Math.random() * .35 }))
    .sort((a, b) => a.cost - b.cost);
  const c = ranked[0].c;
  track.recent.push(c);
  if (track.recent.length > Math.min(12, all.length / 2)) track.recent.shift();
  track.now = { clip: c, kind, at: 0 };
  track.since = 0;
}
// Rotation as an axis times its angle, the short way round.
function toTurn(q, out) {
  const flip = q.w < 0 ? -1 : 1, n = Math.hypot(q.x, q.y, q.z);
  const k = n < 1e-6 ? 2 : 2 * Math.atan2(n, q.w * flip) / n;
  return out.set(q.x * k * flip, q.y * k * flip, q.z * k * flip);
}
const turnAxis = new THREE.Vector3();
function fromTurn(v, out) {
  const n = v.length();
  return n < 1e-6 ? out.identity() : out.setFromAxisAngle(turnAxis.copy(v).divideScalar(n), n);
}
// Part of the way from one rotation to another. Both can move while the share changes, so the side it
// goes round is chosen once and kept: choosing again each frame makes an arm flip half way.
const sides = new Map(), blendQ = new THREE.Quaternion();
function blendTo(node, target, share, key) {
  if (share <= .001 || share >= .999) {
    sides.delete(key);
    if (share >= .999) node.quaternion.copy(target);
    return;
  }
  blendQ.copy(node.quaternion).invert().multiply(target);
  const last = sides.get(key);
  if (last ? blendQ.dot(last) < 0 : blendQ.w < 0) blendQ.set(-blendQ.x, -blendQ.y, -blendQ.z, -blendQ.w);
  if (last) last.copy(blendQ); else sides.set(key, blendQ.clone());
  const n = Math.hypot(blendQ.x, blendQ.y, blendQ.z);
  if (n < 1e-6) return;
  const half = Math.atan2(n, blendQ.w) * share, k = Math.sin(half) / n;
  node.quaternion.multiply(blendQ.set(blendQ.x * k, blendQ.y * k, blendQ.z * k, Math.cos(half)));
}
function samplePose(play, k, out) {
  const { clip } = play, w = track.lib.width, x = clamp(play.at * track.lib.fps, 0, clip.n - 1.001), i = Math.floor(x);
  const a = i * w + k * 4, q = clip.q;
  out.set(q[a], q[a + 1], q[a + 2], q[a + 3]).normalize();
  return out.slerp(trackQ2.set(q[a + w], q[a + w + 1], q[a + w + 2], q[a + w + 3]).normalize(), x - i);
}
function sampleHips(play, axis) {
  const x = clamp(play.at * track.lib.fps, 0, play.clip.n - 1.001), i = Math.floor(x), p = play.clip.p;
  return p[i * 3 + axis] + (p[i * 3 + 3 + axis] - p[i * 3 + axis]) * (x - i);
}
const trackQ3 = new THREE.Quaternion();
function applyTracking(t, dt) {
  if (!track.lib) return;
  // Whole-body emotes play alone.
  const alone = clipLayers.some(l => !l.stopping);
  [track.w, track.vel] = stepSpring1D(track.w, track.vel, alone ? 0 : 1, 6, dt);
  const w = clamp(track.w, 0, 1);
  // A wave or a shrug she chose takes the arms; the body underneath keeps moving.
  const posing = [...active].some(([name, g]) => g.released === null && !headMoves.has(name));
  track.arms = damp(track.arms, posing ? 0 : 1, 7, dt);
  const kind = speaking ? 'talk' : 'idle';
  track.since += dt;
  if (track.now) track.now.at += dt;
  const end = track.now ? track.now.clip.n / track.lib.fps : 0;
  // Let a clip hand over at its end, or soon after she starts or stops talking.
  const change = !track.now || track.now.at >= end - .04 || (track.now.kind !== kind && track.since > (kind === 'talk' ? .3 : .6));
  if (change) nextClip(kind);
  const { bones: names } = track.lib;
  // At a change the new clip starts from exactly where she is and how fast she moves, and the
  // difference then settles. Nothing jumps, and no second clip has to keep playing.
  const settle = track.now.kind === 'talk' ? 8 : 5.5;
  track.joints ??= names.map(() => ({ out: null, before: new THREE.Quaternion(), off: new THREE.Vector3(), vel: new THREE.Vector3() }));
  track.pose ??= names.map(() => new THREE.Quaternion());
  names.forEach((name, k) => {
    const pose = samplePose(track.now, k, track.pose[k]), joint = track.joints[k];
    if (change && joint.out) {
      toTurn(trackQ.copy(joint.out).multiply(trackQ3.copy(pose).invert()), joint.off);
      toTurn(trackQ.copy(joint.out).multiply(trackQ3.copy(joint.before).invert()), joint.vel).divideScalar(Math.max(joint.dt, .008)).clampLength(0, 6);
    }
    for (const x of ['x', 'y', 'z']) [joint.off[x], joint.vel[x]] = stepSpring1D(joint.off[x], joint.vel[x], 0, settle, dt);
    pose.premultiply(fromTurn(joint.off, trackQ));
    joint.out ? joint.before.copy(joint.out) : joint.before.copy(pose);
    (joint.out ??= new THREE.Quaternion()).copy(pose);
    joint.dt = dt;
    const bone = bones.get(name);
    if (!bone) return;
    trackQ.copy(pose);
    if (facing < 0) { trackQ.x = -trackQ.x; trackQ.z = -trackQ.z; }
    // She leans in and tilts her head more while she listens or thinks.
    const own = overTrack[name] * (1 + .6 * Math.max(listen, ponder)), st = own && springPose.get(name);
    if (st) trackQ.multiply(delta.setFromEuler(angles.set(st.x * own * facing, st.y * own, st.z * own * facing, 'ZXY')));
    blendTo(bone.node, trackQ2.copy(bone.q).multiply(trackQ), armBone.test(name) ? w * track.arms : w, name);
  });
  const hips = bones.get('hips');
  if (hips) {
    track.hips ??= { out: [0, 0, 0], off: [0, 0, 0], vel: [0, 0, 0] };
    const off = track.hips.out = [0, 1, 2].map(x => {
      const h = track.hips, goal = sampleHips(track.now, x) * height / 1700;
      if (change) h.off[x] = h.out[x] - goal;
      [h.off[x], h.vel[x]] = stepSpring1D(h.off[x], h.vel[x], 0, settle, dt);
      return goal + h.off[x];
    });
    hips.node.position.lerp(clipP.set(hips.p.x + off[0] * facing, hips.p.y + off[1], hips.p.z + off[2] * facing), w);
  }
}
// People in the clips look at someone lower down. Turn her head to the viewer, but only by the slow
// part of the error, so nods, tilts and quick glances in the clip stay.
const aim = { x: 0, y: 0, on: 1 };
const aimFwd = new THREE.Vector3(), aimTo = new THREE.Vector3(), parentQ = new THREE.Quaternion(), turnQ = new THREE.Quaternion();
const bowing = new Set(['slump', 'bow', 'sigh', 'think', 'scoff']);
function aimHead(dt) {
  const skull = bones.get('head')?.node, neck = bones.get('neck')?.node ?? skull;
  if (!skull || !track.lib) return;
  vrm.scene.updateWorldMatrix(true, false);
  skull.getWorldQuaternion(parentQ);
  aimFwd.set(0, 0, facing).applyQuaternion(parentQ);
  aimTo.copy(gaze.position).sub(skull.getWorldPosition(tmpAim));
  const pitch = v => Math.atan2(-v.y, Math.hypot(v.x, v.z)), yaw = v => Math.atan2(v.x * facing, v.z * facing);
  const ex = clamp(pitch(aimTo) - pitch(aimFwd), -.6, .6), ey = clamp(yaw(aimTo) - yaw(aimFwd), -.7, .7);
  aim.x = damp(aim.x, ex, 1.6, dt);
  aim.y = damp(aim.y, ey, 1.6, dt);
  const away = [...active.keys()].some(k => bowing.has(k)) || clipLayers.some(l => !l.stopping);
  aim.on = damp(aim.on, away ? .2 : 1 - .5 * ponder, 4, dt);
  const amount = clamp(track.w, 0, 1) * aim.on * (speaking ? .85 : .75 + .15 * listen);
  for (const [node, part] of neck === skull ? [[skull, 1]] : [[neck, .45], [skull, .55]]) {
    node.parent.getWorldQuaternion(parentQ);
    turnQ.setFromEuler(angles.set(aim.x * amount * part * facing, aim.y * amount * part, 0, 'YXZ'));
    // The turn is in room space: move it into the bone's parent space.
    node.quaternion.premultiply(delta.copy(parentQ).invert().multiply(turnQ).multiply(parentQ));
  }
}
const tmpAim = new THREE.Vector3();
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
let awaitingSpeechStart = false, faceUntil = -Infinity, laterMood = null;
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
// How far each look is on, so a change of expression moves across her face instead of popping.
const look = { tease: 0, annoy: 0, shy: 0, laugh: 0 };
function updateFaceState(t, dt) {
  const manager = vrm.expressionManager;
  if (laterMood && !speaking && t >= faceUntil) {
    expression(laterMood);
    laterMood = null;
  }
  const wanted = {
    tease: emotion === 'teasing', annoy: emotion === 'annoyed' || emotion === 'angry',
    shy: emotion === 'shy', laugh: holding('laugh') || holding('laugh_hard'),
  };
  for (const k in look) look[k] = damp(look[k], +wanted[k], 9, dt);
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
    const { tease, annoy, shy, laugh } = look;

    setRawMorph('Fcl_EYE_Close_L', Math.max(eyeClose, .18 * tease, .16 * annoy));
    setRawMorph('Fcl_EYE_Close_R', Math.max(eyeClose, .16 * annoy));
    setRawMorph('Fcl_EYE_Fun', Math.max(.38 * tease, affect.happy * .42, affect.relaxed * .45) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_L', Math.max(affect.happy * (.32 + .43 * laugh), affect.relaxed * .45, m('cheekSquintLeft') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Joy_R', Math.max(affect.happy * (.32 + .43 * laugh), affect.relaxed * .45, m('cheekSquintRight') * .8) * blinkDuck);
    setRawMorph('Fcl_EYE_Angry', Math.max(affect.angry * .92, .65 * annoy));
    setRawMorph('Fcl_EYE_Sorrow', Math.max(affect.sad * .92, .55 * shy));
    setRawMorph('Fcl_EYE_Surprised', Math.max(affect.surprised * .95, m('eyeWideLeft') * 1.2, m('eyeWideRight') * 1.2) * blinkDuck);
    setRawMorph('Fcl_EYE_Spread', affect.surprised * .68 * blinkDuck);

    setRawMorph('Fcl_BRW_Surprised', Math.max(pulse * .65, affect.surprised * .95, m('browInnerUp') * 1.1, (m('browOuterUpLeft') + m('browOuterUpRight')) * .65));
    setRawMorph('Fcl_BRW_Angry', Math.max(affect.angry * .95, (m('browDownLeft') + m('browDownRight')) * .7, .6 * annoy));
    setRawMorph('Fcl_BRW_Sorrow', Math.max(affect.sad * .95, neuroEm[2] * .7, m('browInnerUp') * .5 * (1 - affect.surprised)));
    setRawMorph('Fcl_BRW_Fun', Math.max(affect.happy * .75, affect.relaxed * .42, .72 * tease));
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
    setRawMorph('Fcl_MTH_Small', Math.max(m('mouthClose') * .55, .45 * shy * openDuck));
    setRawMorph('Fcl_MTH_Fun', Math.max(affect.happy * .7, .6 * tease, (m('mouthSmileLeft') + m('mouthSmileRight')) * .6) * openDuck);
    setRawMorph('Fcl_MTH_Joy', affect.happy * .58 * openDuck);
    setRawMorph('Fcl_MTH_SkinFung_L', .65 * tease * openDuck);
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
    const blush = Math.max(.85 * shy, clamp(affect.happy * .35, 0, .5));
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
  gaze.position.y = damp(gaze.position.y, camera.position.y + height * y, 24, dt);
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
  const occupied = holding('shrug') || holding('bow') || holding('stretch')
    || holding('cheer') || holding('dance');
  for (const hand of hands) {
    const { side, sign } = hand;
    const busy = occupied || (sign === 1 && (holding('present') || holding('dismiss') || holding('wave') || holding('point')
      || holding('think') || holding('victory')));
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
  nod: [1.1, (a, u) => {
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
// How long a pose may stay up, in seconds, while she keeps talking. Moves that repeat
// (wave, nod, shake, laughs, cheer, dance) play through once instead.
const poseHold = {
  present: 2.4, point: 2.2, think: 2.6, shrug: 1, dismiss: .7, bow: .5, sigh: .6,
  scoff: .8, gasp: .7, slump: 1.2, victory: 1.4, stretch: .4,
};
// These use the head and chest, so they can play over a hand pose.
const headMoves = new Set(['nod', 'shake', 'laugh', 'scoff', 'gasp', 'sigh']);
const HOLD_AT = .62, FADE = .4, MIN_SHOW = .9;
const active = new Map();
let queued = null;
const holding = name => active.has(name) && active.get(name).released === null;
function release(t, keep = () => false) {
  for (const [name, g] of active) if (g.released === null && !keep(name)) g.released = t;
}
function gesture(name) {
  const t = now();
  // Two cues on the same word would cancel each other. Let the first one be seen.
  const busy = [...active].some(([other, g]) => other !== name && g.released === null
    && !headMoves.has(other) && t - g.start < MIN_SHOW)
    || clipLayers.some(l => !l.loop && !l.stopping && l.elapsed < MIN_SHOW);
  if (busy && !headMoves.has(name)) {
    queued = { name, at: t };
    return;
  }
  startGesture(name, t);
}
function startGesture(name, t) {
  if (vrmaLibrary.has(name)) {
    playVrmaEmote(name);
    return;
  }
  if (!Object.hasOwn(gestures, name)) return;
  // Crossfade out of one-shots on a new cue. Studio loops stay user-controlled.
  if (clipLayers.some(l => l.loop && !l.stopping)) return;
  if (!headMoves.has(name)) {
    for (const layer of clipLayers) layer.stopping = true;
    release(t, other => other === name || headMoves.has(other));
  } else release(t, other => other === name || !headMoves.has(other));
  const same = active.get(name);
  // The same pose again keeps it up; it does not drop and rise.
  if (same && same.released === null && poseHold[name]) same.held = 0;
  else active.set(name, { start: t, last: t, u: 0, held: 0, released: null });
}
function overlay(t) {
  smile = squint = surprise = 0;
  if (queued) {
    if (t - queued.at > 2) queued = null;
    else {
      const { name, at } = queued;
      queued = null;
      gesture(name);
      if (queued) queued.at = at;
    }
  }
  for (const [name, g] of active) {
    const [duration, apply] = gestures[name];
    const dt = Math.min(.1, t - g.last);
    g.last = t;
    const limit = poseHold[name] ?? 0;
    const hold = g.released === null && g.u >= HOLD_AT && g.held < limit
      // Hold through the phrase. A pose struck on the last word still gets its moment.
      && (speaking || g.held < Math.min(limit, .6));
    if (hold) g.held += dt;
    else g.u += dt / duration;
    const fade = g.released === null ? 1 : 1 - smoothstep(t - g.released, 0, FADE);
    if (g.u >= 1 || fade <= 0) active.delete(name);
    else {
      // Avoid driving bent elbows beyond their range at high gesture gain.
      const gain = tuning.gesture_amplitude;
      const amp = smoothstep(g.u, 0, .24) * smoothstep(1 - g.u, 0, .3) * fade;
      // A held pose still moves with her stressed words.
      const beat = hold ? 1 + .1 * pulse : 1;
      apply(amp * beat * (gain > 1 ? 1 + .2 * (gain - 1) : gain), g.u);
    }
  }
}

function stopSpeech(interrupted = false) {
  speaking = false;
  lastSound = -Infinity;
  silence();
  faceUntil = now() + (interrupted ? 0 : 4);
  if (interrupted) {
    release(now());
    queued = null;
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
  release(now());
  queued = laterMood = null;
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
function logTalk(who, text) {
  const line = document.createElement('p'), name = document.createElement('b');
  name.textContent = `${who} `;
  line.append(name, text);
  const box = $('talk-log');
  box.append(line);
  while (box.childElementCount > 60) box.firstElementChild.remove();
  box.scrollTop = box.scrollHeight;
}
function receive({ type, data, wall }) {
  if (live && type === 'user_turn' && data?.text) logTalk(data.speaker?.channel === 'typed' ? 'You' : data.speaker?.name || 'Someone', data.text);
  if (live && type === 'reply') { const said = (data?.lines ?? []).map(l => l.text).join(' '); if (said) logTalk('Nova', said); }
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
        // Her mood settles after the line she just said has had its moment on her face.
        if (data.mood.label) laterMood = moodLabelToExpr(data.mood.label);
      }
      break;
    case 'speech_start':
      silence();
      laterMood = null;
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
      if (typeof data?.active_id === 'string') {
        avatarVersion++;
        const nextId = data.active_id || currentAvatarId;
        const avatarChanged = nextId !== currentAvatarId;
        if (avatarChanged) discardQueuedWardrobeUpdate();
        currentAvatarId = nextId;
        currentManifest = data.manifest;
        currentValues = { ...(data.manifest?.defaults || {}), ...(data.values || {}) };
        if (studio) {
          renderAvatarList();
          renderWardrobeUI({ force: avatarChanged });
        }
        if (nextId === loadedAvatarId && vrm && !loadAbort) {
          applyWardrobe(currentManifest, currentValues);
          const tierLabel = rigTier === 'arkit52' ? '52-blendshape rig' : rigTier === 'vroid-fcl' ? `VRoid ${meshMorphs.size}-morph rig` : 'VRM preset rig';
          status(`${currentManifest?.name || modelName} · ${tierLabel}`);
        } else {
          load();
        }
      }
      break;
    case 'avatar_options':
      if (data?.values && (!data.active_id || data.active_id === currentAvatarId)) {
        avatarVersion++;
        currentValues = { ...currentValues, ...data.values, ...wardrobeInFlightValues, ...wardrobePendingValues };
        applyWardrobe(currentManifest, currentValues);
        if (studio) renderWardrobeUI();
      }
      break;
    case 'speech_end': stopSpeech(false); break;
    case 'speech_cancel': case 'turn_cancel':
      if (data?.reason === 'input_mute_changed' && (data?.silent === true || !speaking)) {
        thinking = false;
        listening = false;
        break;
      }
      softInterrupt();
      break;
    case 'session_end': reset(); break;
  }
}
events.onmessage = event => receive(JSON.parse(event.data));
// After a lost connection, catch up on look changes that were missed.
let feedLost = false, retryStage = () => {}, avatarVersion = 0;
events.addEventListener('error', () => { feedLost = true; });
events.addEventListener('open', () => {
  if (!feedLost) return;
  feedLost = false;
  retryStage();
  void loadCatalog();
  void refreshLook();
});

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
  release(now());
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
  release(now());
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
    if (rgb && rgb.length >= 3) mat.color.setRGB(rgb[0], rgb[1], rgb[2]);
    else if (tint && tint.length >= 3) mat.color.setRGB(tint[0], tint[1], tint[2]);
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
        if ('roughness' in mat) mat.roughness = isWet ? 0.22 : (base?.roughness ?? 0.72);
        if ('metalness' in mat) mat.metalness = isWet ? 0.08 : (base?.metalness ?? 0.0);
        mat.needsUpdate = true;
      }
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
  const baseTexQueue = [];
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
        for (const t of opt.textures) if (t?.file) baseTexQueue.push(t);
      }
      if (opt?.colors) {
        for (const c of opt.colors) applyMaterialColor(c.mesh, c.slot, c.color);
      }
      if (opt?.tint && opt.textures?.[0]) {
        applyMaterialColor(opt.textures[0].mesh, opt.textures[0].slot, null, opt.tint);
      }
    }
  }
  for (const t of baseTexQueue) {
    applyMaterialTexture(t.mesh, t.slot, `/avatar/assets/${encodeURIComponent(manifest.id)}/textures/${encodeURIComponent(t.file)}`);
  }
  for (const t of overlayTexQueue) {
    applyMaterialTexture(t.mesh, t.slot, `/avatar/assets/${encodeURIComponent(manifest.id)}/textures/${encodeURIComponent(t.file)}`);
  }
  const allWetTargets = new Set();
  for (const ctrl of allControls) {
    if (ctrl.wet_meshes) for (const m of ctrl.wet_meshes) allWetTargets.add(m);
  }
  for (const m of allWetTargets) applyWetness([m], wetMeshes.has(m));

  earIdleOn = values.ear_idle !== false;
  tailIdleOn = values.tail_idle !== false;
  autoBlinksOn = values.auto_blinks !== false;
  vrchatFaceOverride = typeof values.vrchat_face === 'string' ? values.vrchat_face : 'auto';
}
const lastBottomStyles = new Map();
let wardrobePostTimer = null;
let wardrobePendingValues = {};
let wardrobePendingOsc = new Map();
let wardrobeInFlightValues = {};
let wardrobeInFlight = null;
function showSaveError(data) {
  if (data?.save_error) status(data.save_error, true);
}

function discardQueuedWardrobeUpdate() {
  clearTimeout(wardrobePostTimer);
  wardrobePostTimer = null;
  wardrobePendingValues = {};
  wardrobePendingOsc.clear();
  // An already-sent request cannot be recalled. Do not apply its echo locally
  // to the next avatar.
  wardrobeInFlightValues = {};
}

async function flushWardrobeUpdate() {
  clearTimeout(wardrobePostTimer);
  wardrobePostTimer = null;
  if (wardrobeInFlight) {
    await wardrobeInFlight;
    return flushWardrobeUpdate();
  }
  if (!Object.keys(wardrobePendingValues).length && !wardrobePendingOsc.size) return true;
  const avatarId = currentAvatarId;
  const values = wardrobePendingValues;
  const osc = [...wardrobePendingOsc.values()];
  wardrobePendingValues = {};
  wardrobePendingOsc = new Map();
  wardrobeInFlightValues = values;
  let saved = true;
  wardrobeInFlight = fetch('/avatar/options', {
    method: 'POST',
    keepalive: true,
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify({ expected_active_id: avatarId, values, osc }),
  }).then(async res => { if (!res.ok) throw new Error('Avatar options update failed'); const data = await res.json(); if (data?.save_error) { showSaveError(data); throw new Error(data.save_error); } })
    .catch(() => {
      saved = false;
      if (currentAvatarId === avatarId) {
        wardrobePendingValues = { ...values, ...wardrobePendingValues };
        for (const item of osc) if (!wardrobePendingOsc.has(item.param)) wardrobePendingOsc.set(item.param, item);
        status('Could not save the outfit. Change it again to try once more.', true);
      }
    }).finally(() => { wardrobeInFlightValues = {}; wardrobeInFlight = null; });
  await wardrobeInFlight;
  if (!saved) return false;
  if (currentAvatarId === avatarId && (Object.keys(wardrobePendingValues).length || wardrobePendingOsc.size)) return flushWardrobeUpdate();
  return true;
}

function pushWardrobeUpdate(patch, oscList = [], { render = true } = {}) {
  if (typeof patch.bottom_undies === 'string' && patch.bottom_undies !== 'none') lastBottomStyles.set(currentAvatarId, patch.bottom_undies);
  currentValues = { ...currentValues, ...patch };
  applyWardrobe(currentManifest, currentValues);
  if (studio && render) renderWardrobeUI();
  Object.assign(wardrobePendingValues, patch);
  for (const item of oscList) wardrobePendingOsc.set(item.param, item);
  clearTimeout(wardrobePostTimer);
  wardrobePostTimer = setTimeout(() => { void flushWardrobeUpdate(); }, 60);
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
// The manifest models shorts and underwear independently. Present an explicit
// combined choice only for avatars that have both of these controls.
function bottomsUpdate(items, values, defaults, mode, requestedStyle, lastStyle) {
  const underwear = items.find(c => c.key === 'bottom_undies' && c.type === 'select');
  const shorts = items.find(c => c.key === 'shorts' && c.type === 'toggle');
  const options = (underwear?.options || []).filter(o => o.id !== 'none');
  if (!shorts || !underwear || !options.length || !(underwear.options || []).some(o => o.id === 'none')) return null;
  const valid = id => options.some(o => o.id === id);
  const style = valid(requestedStyle) ? requestedStyle : valid(values.bottom_undies) ? values.bottom_undies : valid(lastStyle) ? lastStyle : valid(defaults?.bottom_undies) ? defaults.bottom_undies : options[0].id;
  const nextShorts = mode === 'shorts' || ((mode === 'style' || mode === 'underwear-none') && values.shorts === true);
  const nextUnderwear = mode === 'none' || mode === 'underwear-none' ? 'none' : mode === 'underwear' || mode === 'style' ? style : valid(values.bottom_undies) ? values.bottom_undies : 'none';
  const osc = [];
  if (shorts.osc_param) osc.push({ param: shorts.osc_param, kind: shorts.osc_type || 'bool', value: nextShorts });
  const opt = underwear.options.find(o => o.id === nextUnderwear);
  if (underwear.osc_param && opt) osc.push({ param: underwear.osc_param, kind: underwear.osc_type || 'int', value: opt.osc_value ?? 0 });
  return { values: { shorts: nextShorts, bottom_undies: nextUnderwear }, osc };
}

function renderWardrobeUI({ force = false } = {}) {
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
      const closetCtrls = currentManifest.categories?.closet || [];
      const nextValues = {};
      for (const c of closetCtrls) {
        if (c.type === 'toggle') nextValues[c.key] = false;
        else if (c.type === 'select') {
          const opts = c.options || [];
          nextValues[c.key] = opts.some(o => o.id === 'none') ? 'none' : (opts[0]?.id ?? '');
        }
      }
      Object.assign(nextValues, pr.values || {});
      const allCtrls = Object.values(currentManifest.categories || {}).flat();
      for (const [k, v] of Object.entries(nextValues)) {
        const c = allCtrls.find(x => x.key === k);
        if (c?.osc_param) {
          if (c.osc_type === 'bool') oscList.push({ param: c.osc_param, kind: 'bool', value: Boolean(v) });
          else if (c.osc_type === 'int') {
            const opt = (c.options || []).find(o => o.id === v);
            if (opt) oscList.push({ param: c.osc_param, kind: 'int', value: opt.osc_value });
          }
        }
      }
      pushWardrobeUpdate(nextValues, oscList);
    };
    presetsBox.append(b);
  }

  const tabsBox = $('wardrobe-tabs');
  tabsBox.textContent = '';
  const defaultTabs = [['closet', 'Closet'], ['body', 'Body'], ['colors', 'Colors'], ['vrchat', 'VRChat']];
  const labelMap = currentManifest.category_labels || null;
  const tabPairs = labelMap
    ? Object.entries(labelMap).filter(([id]) => (currentManifest.categories?.[id] || []).length > 0)
    : defaultTabs;
  if (!tabPairs.some(([id]) => id === activeWardrobeTab) && tabPairs.length) {
    activeWardrobeTab = tabPairs[0][0];
  }
  for (const [tabId, label] of tabPairs) {
    const b = document.createElement('button');
    b.textContent = label;
    b.setAttribute('aria-pressed', tabId === activeWardrobeTab);
    b.onclick = () => { activeWardrobeTab = tabId; renderWardrobeUI(); };
    tabsBox.append(b);
  }

  const controlsBox = $('wardrobe-controls');
  if (!force && controlsBox.contains(document.activeElement) && document.activeElement?.type === 'range') return;
  controlsBox.textContent = '';
  const items = (currentManifest.categories || {})[activeWardrobeTab] || [];
  if (typeof currentValues.bottom_undies === 'string' && currentValues.bottom_undies !== 'none') lastBottomStyles.set(currentAvatarId, currentValues.bottom_undies);
  const combinedBottoms = bottomsUpdate(items, currentValues, currentManifest.defaults, 'shorts');
  if (combinedBottoms) {
    const group = document.createElement('div');
    group.className = 'wardrobe-group';
    const title = document.createElement('span'); title.textContent = 'Bottoms';
    const pills = document.createElement('div'); pills.className = 'wardrobe-pills';
    const selected = currentValues.shorts === true ? 'shorts' : currentValues.bottom_undies && currentValues.bottom_undies !== 'none' ? 'underwear' : 'none';
    for (const [mode, label] of [['shorts', 'Shorts'], ['underwear', 'Underwear'], ['none', 'None']]) {
      const btn = document.createElement('button'); btn.textContent = label; btn.setAttribute('aria-pressed', mode === selected);
      btn.onclick = () => { const update = bottomsUpdate(items, currentValues, currentManifest.defaults, mode, undefined, lastBottomStyles.get(currentAvatarId)); if (update) pushWardrobeUpdate(update.values, update.osc); };
      pills.append(btn);
    }
    group.append(title, pills); controlsBox.append(group);
  }
  const toggles = items.filter(c => c.type === 'toggle' && !(combinedBottoms && c.key === 'shorts'));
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
          const update = combinedBottoms && ctrl.key === 'bottom_undies' ? bottomsUpdate(items, currentValues, currentManifest.defaults, opt.id === 'none' ? 'underwear-none' : 'style', opt.id, lastBottomStyles.get(currentAvatarId)) : null;
          const osc = ctrl.osc_param ? [{ param: ctrl.osc_param, kind: ctrl.osc_type || 'int', value: opt.osc_value ?? 0 }] : [];
          pushWardrobeUpdate(update?.values ?? { [ctrl.key]: opt.id }, update?.osc ?? osc);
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
        pushWardrobeUpdate({ [ctrl.key]: v }, osc, { render: false });
      };
      inp.onblur = () => queueMicrotask(() => renderWardrobeUI());
      row.append(sp, out, inp);
      controlsBox.append(row);
    } else if (ctrl.type === 'sfx' && Array.isArray(ctrl.buttons)) {
      const grp = document.createElement('div');
      grp.className = 'wardrobe-group';
      const title = document.createElement('span');
      title.textContent = ctrl.label;
      const pills = document.createElement('div');
      pills.className = 'wardrobe-pills';
      for (const sfx of ctrl.buttons) {
        const btn = document.createElement('button');
        btn.textContent = sfx.label;
        btn.onclick = () => {
          if (live) {
            steer({ do: { sps_sfx: sfx.id } });
          } else if (currentAvatarId && sfx.file) {
            new Audio(`/avatar/assets/${encodeURIComponent(currentAvatarId)}/sfx/${encodeURIComponent(sfx.file)}`).play().catch(() => {});
          }
        };
        pills.append(btn);
      }
      grp.append(title, pills);
      controlsBox.append(grp);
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
    if (!await flushWardrobeUpdate()) return;
    status(`Switching to ${catalogAvatars.find(a => a.id === id)?.name || id}`);
    const version = avatarVersion;
    const res = await fetch('/avatar/select', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
      body: JSON.stringify({ id }),
    });
    if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `Nova refused it (${res.status}).`);
    const data = await res.json();
    if (version === avatarVersion) receive({ type: 'avatar_changed', data });
    showSaveError(data);
  } catch (e) { status(`The avatar did not change. ${e instanceof TypeError ? 'Could not reach Nova.' : e.message}`, true); }
}
async function loadCatalog() {
  try {
    const version = avatarVersion;
    const res = await fetch('/avatar/catalog', { cache: 'no-store' });
    if (!res.ok) throw new Error();
    const data = await res.json();
    catalogAvatars = data.avatars || [];
    if (version !== avatarVersion) { renderAvatarList(); return; }
    const nextId = data.active_id || '';
    if (nextId !== currentAvatarId) {
      discardQueuedWardrobeUpdate();
      if (loadAbort) {
        generation++;
        loadAbort.abort();
        loadAbort = null;
      }
    }
    currentAvatarId = nextId;
    currentManifest = data.manifest || null;
    currentValues = { ...(currentManifest?.defaults || {}), ...(data.values || {}), ...wardrobeInFlightValues, ...wardrobePendingValues };
    if (studio) {
      renderAvatarList();
      renderWardrobeUI();
    }
    if (live) return void load();
    if (currentAvatarId && loadedAvatarId && currentAvatarId !== loadedAvatarId) {
      load();
    } else if (vrm && currentManifest) {
      applyWardrobe(currentManifest, currentValues);
      const tierLabel = rigTier === 'arkit52' ? '52-blendshape rig' : rigTier === 'vroid-fcl' ? `VRoid ${meshMorphs.size}-morph rig` : 'VRM preset rig';
      status(`${currentManifest.name || modelName} · ${tierLabel}`);
    }
  } catch (_) { feedLost = true; status('Could not load her avatars and outfits. This tries again when Nova is back.', true); }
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
  const seenPbrMats = new Set();
  const resolveOwner = obj => {
    const p = obj.parent;
    if (p && !p.isScene && !p.isBone && p.type === 'Group' && p.name && (p.children?.length >= 2 || obj.name.startsWith(p.name + '_')) && p.children.every(c => c.isMesh)) {
      return normMesh(p.name);
    }
    return normMesh(obj.name);
  };
  const garmentLayer = owner => {
    if (!owner || owner === 'body' || owner.startsWith('body_')) return { tier: 0, offset: false, factor: 0, units: 0 };
    if (/^5_(?:socks|thigh_highs|stockings)\b/.test(owner)) return { tier: 1, offset: true, factor: 0, units: -1 };
    if (/^(?:1_(?:bra|frilly_bra)|2_(?:panties|smol_pantie|frilly_panties|panties_spiked)|8_hotdog)\b/.test(owner)) return { tier: 2, offset: true, factor: 0, units: -2 };
    if (/^5_(?:garters|leg_garters|leg_cable|leg_hearts)\b/.test(owner)) return { tier: 3, offset: true, factor: 0, units: -4 };
    if (/^(?:1_(?:crop_top|tube_top|crop_sweater|sweater|baggy_top)|2_shorts)\b/.test(owner)) return { tier: 4, offset: true, factor: 0, units: -6 };
    if (/^3_|^5_(?:corset_string|arm_cable|glove|paw_hands|choker|collar|back_bow)\b/.test(owner)) return { tier: 5, offset: true, factor: 0, units: -8 };
    if (/^6_/.test(owner)) return { tier: 6, offset: true, factor: 0, units: -10 };
    if (/^9_dorm_bed\b/.test(owner)) return { tier: 0, offset: false, factor: 0, units: 0 };
    if (/^(?:4_|7_|5_(?:headphones|maid_cap|head_bow|eyepatch|sleeping_mask|glasses))/.test(owner)) return { tier: 7, offset: false, factor: 0, units: 0 };
    return { tier: 4, offset: true, factor: 0, units: -6 };
  };
  vrm.scene.traverse(obj => {
    const p = obj.parent;
    const isPrimChild = Boolean(obj.isMesh && p?.name && !p.isScene && !p.isBone && p.type === 'Group' && (p.children?.length >= 2 || obj.name.startsWith(p.name + '_')) && p.children.every(c => c.isMesh));
    if (obj.name && !isPrimChild) {
      const k = normMesh(obj.name);
      if (!sceneMeshes.has(k)) sceneMeshes.set(k, []);
      sceneMeshes.get(k).push(obj);
    }
    if (obj.isMesh) {
      const owner = resolveOwner(obj);
      const layer = garmentLayer(owner);
      const isArr = Array.isArray(obj.material);
      const rawMats = isArr ? obj.material : [obj.material];
      let meshOrder = layer.tier;
      let matChanged = false;
      const nextMats = rawMats.map(origMat => {
        if (!origMat || origMat.isMToonMaterial) return origMat;
        let mat = origMat;
        if (seenPbrMats.has(origMat) && typeof origMat.clone === 'function') {
          mat = origMat.clone();
          mat.map = origMat.map || null;
          mat.normalMap = origMat.normalMap || null;
          mat.roughnessMap = origMat.roughnessMap || null;
          mat.metalnessMap = origMat.metalnessMap || null;
          mat.emissiveMap = origMat.emissiveMap || null;
          matChanged = true;
        }
        seenPbrMats.add(mat);
        if (mat !== origMat) seenPbrMats.add(origMat);
        const matName = String(mat.name || '');
        if (/^emote/i.test(matName) || /^5_shadow\b/.test(owner)) {
          mat.transparent = true;
          mat.depthWrite = false;
          mat.polygonOffset = true;
          mat.polygonOffsetFactor = 0;
          mat.polygonOffsetUnits = -4;
          if (!isArr) meshOrder = 15;
          mat.needsUpdate = true;
        } else if ((typeof mat.opacity === 'number' && mat.opacity < 0.95) || /^clear\b|lens/i.test(matName)) {
          mat.transparent = true;
          mat.depthWrite = false;
          if (!isArr) meshOrder = 16;
          mat.needsUpdate = true;
        } else {
          if (mat.transparent) {
            mat.transparent = false;
            mat.depthWrite = true;
            mat.depthTest = true;
            mat.alphaTest = mat.map ? (/fur|bigcatset|tail|bunny/i.test(matName) ? 0.22 : 0.42) : 0;
            mat.needsUpdate = true;
          }
          mat.polygonOffset = layer.offset;
          mat.polygonOffsetFactor = layer.factor;
          mat.polygonOffsetUnits = layer.units;
        }
        return mat;
      });
      if (isArr) { if (matChanged) obj.material = nextMats; }
      else if (nextMats[0] !== obj.material) obj.material = nextMats[0];
      if (nextMats.some(m => m && !m.isMToonMaterial)) obj.renderOrder = meshOrder;
      for (const mat of nextMats) {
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
  if (vrm.springBoneManager) {
    const mgr = vrm.springBoneManager;
    const SpringJoint = [...mgr.joints][0]?.constructor;
    if (SpringJoint) {
      for (const j of [...mgr.joints]) {
        if (/^boob_(?:root|[lr])$/i.test(j.bone?.name ?? '')) {
          j.reset?.();
          mgr.deleteJoint(j);
        }
      }
      vrm.scene.updateMatrixWorld(true);
      const taken = new Set([...mgr.joints].map(j => j.bone));
      const addLeaf = (bone, offsetY, cfg) => {
        if (!bone || taken.has(bone)) return;
        const name = `${bone.name}_tail`;
        let tail = bone.children.find(c => c.name === name);
        if (!tail) { tail = new THREE.Object3D(); tail.name = name; bone.add(tail); }
        tail.position.set(0, offsetY, 0);
        tail.updateMatrixWorld(true);
        const joint = new SpringJoint(bone, tail, { ...cfg, gravityDir: new THREE.Vector3(0, -1, 0) });
        joint.center = null;
        mgr.addJoint(joint);
        joint.setInitState();
        taken.add(bone);
      };
      vrm.scene.traverse(bone => {
        if (!bone.isBone) return;
        if (/^(?:boob|breast)[_.]?[lr]$/i.test(bone.name)) addLeaf(bone, 0.075, { stiffness: 1.35, dragForce: 0.62, gravityPower: 0.02, hitRadius: 0.025 });
        else if (/^(?:butt|glute)[_.]?[lr]$/i.test(bone.name) || /^j_sec_[lr]_butt/i.test(bone.name)) addLeaf(bone, 0.078, { stiffness: 0.88, dragForce: 0.38, gravityPower: 0.04, hitRadius: 0.02 });
        else if (/^thigh[\s_]*jiggle[_.]?[lr]$/i.test(bone.name)) addLeaf(bone, 0.09, { stiffness: 1.45, dragForce: 0.58, gravityPower: 0.02, hitRadius: 0.015 });
      });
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
  if (live) {
    if (file) return status('To try a local file, open this page with ?old=1.', true);
    loadedAvatarId = currentAvatarId;
    return status(currentManifest?.name || 'Her stage');
  }
  const ticket = ++generation;
  loadAbort?.abort();
  const ctrl = new AbortController();
  loadAbort = ctrl;
  const targetId = file ? '' : currentAvatarId;
  loadedAvatarId = targetId;
  status(`Loading ${name}`);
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
const flashTimers = new Map();
function flashButton(id, button, text, holdMs = 2200) {
  for (const el of $(id)?.children ?? []) el.setAttribute('aria-pressed', el === button);
  if (holdMs > 0) {
    clearTimeout(flashTimers.get(id));
    flashTimers.set(id, setTimeout(() => {
      if (button.getAttribute('aria-pressed') === 'true') button.setAttribute('aria-pressed', 'false');
    }, holdMs));
  }
  status(`Playing: ${text}`);
}
function buttons(id, items, run) {
  for (const name of Object.keys(items)) {
    const button = document.createElement('button');
    button.textContent = name;
    button.onclick = () => {
      if (id === 'expressions') flashButton(id, button, name, 0);
      else if (id === 'gestures') flashButton(id, button, name, 2200);
      run(name);
    };
    $(id).append(button);
  }
}
let syncGogoUI = null;
if (studio) {
  if (!live) buttons('cameras', presets, frame);
  buttons('expressions', emotions, live ? expression => steer({ do: { expression } }) : expression);
  buttons('gestures', Object.fromEntries(Object.entries(gestures).filter(([k]) => !['stretch', 'laugh_hard', 'victory', 'cheer', 'slump', 'dance'].includes(k))), live ? gesture => steer({ do: { gesture } }) : gesture);
  if (live) openStage();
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
async function steer(body) {
  const version = ++stageLookVersion;
  if (body.set) showLook({ ...stageLook, ...body.set });
  try {
    const r = await fetch('/avatar/stage', { method: 'POST', headers: { 'content-type': 'application/json', 'x-vtuber': '1' }, body: JSON.stringify(body) });
    const d = await r.json();
    if (!r.ok) throw new Error(d.error || `Nova refused it (${r.status}).`);
    if (version === stageLookVersion) {
      stageLook = d;
      showLook(stageLook);
    }
  } catch (e) {
    if (version === stageLookVersion) {
      showLook(stageLook);
      void refreshLook();
    }
    status(e instanceof TypeError ? 'Could not reach Nova.' : e.message, true);
  }
}
// Moves made from a description. An open stage builds the file, so this page only asks and lists.
function makeMoves() {
  $('make-sec').hidden = false;
  const steps = { waiting: 'Waiting until she is done talking', thinking: 'Working out the movement', building: 'Building the move' };
  let working = false, listed = '', editing = false, said = 0;
  const say = (text, error = false) => { $('make-state').textContent = text; $('make-state').classList.toggle('error', error); };
  const ask = async (path, body) => {
    const r = await fetch(`/avatar/moves${path}`, { method: 'POST', headers: { 'content-type': 'application/json', 'x-vtuber': '1' }, body: JSON.stringify(body ?? {}) })
      .catch(() => { throw new Error('Could not reach Nova.'); });
    if (!r.ok) throw new Error((await r.json().catch(() => null))?.error || `Nova refused it (${r.status}).`);
    return r.status === 204 ? null : r.json();
  };
  const attempt = async run => { try { await run(); } catch (e) { say(e.message, true); } await refresh(); };
  const button = (text, label, run) => {
    const b = document.createElement('button');
    b.textContent = text;
    if (label) b.setAttribute('aria-label', label);
    b.onclick = () => run(b);
    return b;
  };
  const reasons = { too_fast: 'Too fast', too_slow: 'Too slow', stiff: 'Stiff', jerky: 'Jerky', off_balance: 'Off balance', wrong_move: 'Not what I asked for', too_much: 'Too much', too_small: 'Too small', repeats: 'Same as before' };
  // What you think of a move. She learns from it, see /learning.
  let chosen = null;
  const thumbs = (name, title, now, which = 'the move') => {
    const send = (good, reason) => attempt(async () => { await ask(`/${name}/thumb`, { good, reason }); say(''); });
    const thumb = (good, text, label) => {
      const b = button(text, `${label} ${title}`, () => send(now?.good === good ? null : good));
      b.title = label.replace(/ the (last )?move$/, ' it');
      b.setAttribute('aria-pressed', String(now?.good === good));
      return b;
    };
    const kids = [thumb(true, '\u{1F44D}', `I like ${which}`), thumb(false, '\u{1F44E}', `I do not like ${which}`)];
    if (now?.good === false) {
      const why = document.createElement('select');
      why.setAttribute('aria-label', `What is wrong with ${which} ${title}`);
      why.append(new Option('Why? (optional)', ''), ...Object.entries(reasons).map(([k, v]) => new Option(v, k)));
      why.value = now.reason ?? '';
      // A list of reasons that may be open is left alone. Once a reason is chosen, the moves are drawn again, also when it was not saved.
      why.onpointerdown = why.onkeydown = () => { chosen = null; };
      why.onchange = () => {
        editing = true;
        void attempt(async () => { try { await ask(`/${name}/thumb`, { good: false, reason: why.value || null }); say(''); } finally { editing = false; listed = ''; chosen = why.getAttribute('aria-label'); } });
      };
      kids.push(why);
    }
    return kids;
  };
  const lastLine = (move, now) => {
    const row = document.createElement('div'), text = document.createElement('span'), title = move.name.replace(/_/g, ' ');
    row.className = 'row last';
    text.textContent = `Last move: ${title}`;
    text.title = move.about;
    row.append(text, ...thumbs(move.name, title, now, 'the last move'));
    return row;
  };
  const line = (move, now) => {
    const row = document.createElement('div'), title = move.name.replace(/_/g, ' ');
    row.className = 'row';
    const start = button(title, `Play ${title}`, () => steer({ do: { clip: move.name } }));
    start.title = move.about;
    const rename = button('Rename', `Rename ${title}`, () => {
      const box = document.createElement('input');
      Object.assign(box, { value: title, maxLength: 32 });
      box.setAttribute('aria-label', 'New name');
      editing = true;
      const done = keep => {
        if (!editing) return;
        editing = false;
        listed = '';
        const name = box.value.trim();
        void (keep && name !== title ? attempt(async () => { await ask(`/${move.name}/rename`, { name }); say(''); }) : refresh());
      };
      box.onkeydown = e => { if (e.key === 'Enter') done(true); if (e.key === 'Escape') done(false); };
      box.onblur = () => done(true);
      start.replaceWith(box);
      box.select();
    });
    const remove = button('Delete', `Delete ${title}`, b => {
      if (b.textContent === 'Delete') { b.textContent = 'Sure?'; setTimeout(() => { b.textContent = 'Delete'; }, 3000); return; }
      void attempt(async () => { await ask(`/${move.name}/delete`); say(''); });
    });
    const [up, down, why] = thumbs(move.name, title, now);
    row.append(start, up, down, rename, remove, ...(why ? [why] : []));
    return row;
  };
  const refresh = async () => {
    const d = await fetch('/avatar/moves', { cache: 'no-store' }).then(r => r.json()).catch(() => null);
    if (!d) return;
    const { job } = d, was = working;
    working = !!job && job.step in steps;
    $('make-go').textContent = working ? 'Stop' : 'Make';
    if (working) say(`${steps[job.step]}${job.percent ? ` ${job.percent}%` : ''}: ${job.about}`);
    else if (job && job.id !== said && (was || said === -1)) {
      said = job.id;
      if (job.step === 'failed') say(job.error, true);
      else say(`Saved as ${job.name.replace(/_/g, ' ')}.`);
    } else if (was) say('');
    const now = JSON.stringify([d.moves, d.thumbs, d.last]);
    // A list that is open under the pointer stays.
    const at = document.activeElement;
    if (now === listed || editing || at?.matches('#own-moves select') && at.getAttribute('aria-label') !== chosen) return;
    listed = now;
    const last = d.moves.find(m => m.name === d.last), held = document.activeElement?.closest('#own-moves') && document.activeElement.getAttribute('aria-label');
    $('own-moves').replaceChildren(...(last ? [lastLine(last, d.thumbs[last.name])] : []), ...d.moves.toReversed().map(m => line(m, d.thumbs[m.name])));
    if (held) [...$('own-moves').querySelectorAll('button, select')].find(b => b.getAttribute('aria-label') === held)?.focus();
  };
  $('make-loop').onclick = () => $('make-loop').setAttribute('aria-pressed', $('make-loop').getAttribute('aria-pressed') !== 'true');
  $('make').onsubmit = e => {
    e.preventDefault();
    if (working) return void attempt(() => ask('/cancel'));
    const seconds = $('make-seconds').valueAsNumber;
    void attempt(async () => {
      await ask('', { about: $('make-about').value, seconds: Number.isFinite(seconds) ? seconds : null, loop: $('make-loop').getAttribute('aria-pressed') === 'true' });
      said = -1; // Tell how this one ends, even when it ends before the next look.
    });
  };
  void refresh();
  setInterval(() => { if (!document.hidden) void refresh(); }, 1000);
}
async function initGogoLoco() {
  const groupsBox = $('gogo-groups');
  const posesBox = $('gogo-poses');
  const stateEl = $('gogo-state');
  const lockBtn = $('gogo-lock');
  const stopBtn = $('gogo-stop');
  const hInput = $('gogo-height');
  const hOut = $('val-gogo-height');
  const sInput = $('gogo-speed');
  const sOut = $('val-gogo-speed');
  if (!groupsBox || !posesBox) return;

  let catalog = { groups: [], poses: [] };
  try {
    const res = await fetch('/avatar/gogo', { cache: 'no-store' });
    if (res.ok) catalog = await res.json();
  } catch {}
  let activeGroup = catalog.groups?.[0]?.id || 'sit';
  let activePose = stageLook?.gogo_pose && stageLook.gogo_pose !== 'none' ? stageLook.gogo_pose : '';
  let locked = Boolean(stageLook?.gogo_stationary);
  let hTimer = 0;
  let sTimer = 0;

  const renderPoses = () => {
    groupsBox.textContent = '';
    for (const g of (catalog.groups || [])) {
      const b = document.createElement('button');
      b.textContent = g.label;
      b.setAttribute('aria-pressed', g.id === activeGroup);
      b.onclick = () => { activeGroup = g.id; renderPoses(); };
      groupsBox.append(b);
    }
    posesBox.textContent = '';
    const filtered = (catalog.poses || []).filter(p => p.group === activeGroup);
    if (!filtered.length) {
      stateEl.textContent = catalog.poses?.length ? 'No poses in this group' : 'Run build-gogo-loco.py to export GoGo Loco poses';
      return;
    }
    for (const p of filtered) {
      const b = document.createElement('button');
      b.textContent = p.label;
      b.setAttribute('aria-pressed', p.id === activePose);
      b.onclick = () => {
        if (activePose === p.id) {
          activePose = '';
          steer({ set: { gogo_pose: 'none' }, do: { gogo_stop: true } });
        } else {
          activePose = p.id;
          steer({ set: { gogo_pose: p.id } });
        }
        renderPoses();
      };
      posesBox.append(b);
    }
    if (activePose) {
      const found = (catalog.poses || []).find(p => p.id === activePose);
      stateEl.textContent = `Pose: ${found?.label || activePose}`;
    } else {
      stateEl.textContent = 'No pose active';
    }
  };
  syncGogoUI = next => {
    if (!next || typeof next !== 'object') return;
    if ('gogo_pose' in next) {
      activePose = next.gogo_pose && next.gogo_pose !== 'none' ? next.gogo_pose : '';
    }
    if (typeof next.gogo_stationary === 'boolean') {
      locked = next.gogo_stationary;
      if (lockBtn) lockBtn.setAttribute('aria-pressed', String(locked));
    }
    if (typeof next.gogo_height === 'number' && hInput && hOut && document.activeElement !== hInput) {
      hInput.value = String(next.gogo_height);
      hOut.textContent = `${next.gogo_height.toFixed(2)}m`;
    }
    if (typeof next.gogo_speed === 'number' && sInput && sOut && document.activeElement !== sInput) {
      sInput.value = String(next.gogo_speed);
      sOut.textContent = `${next.gogo_speed.toFixed(2)}x`;
    }
    renderPoses();
  };
  if (stopBtn) stopBtn.onclick = () => {
    activePose = '';
    steer({ set: { gogo_pose: 'none' }, do: { gogo_stop: true } });
    renderPoses();
  };
  if (lockBtn) {
    lockBtn.setAttribute('aria-pressed', String(locked));
    lockBtn.onclick = () => {
      locked = !locked;
      lockBtn.setAttribute('aria-pressed', String(locked));
      steer({ set: { gogo_stationary: locked } });
    };
  }
  if (hInput && hOut) {
    hInput.oninput = () => {
      const v = parseFloat(hInput.value);
      hOut.textContent = `${v.toFixed(2)}m`;
      if (!hTimer) hTimer = setTimeout(() => { hTimer = 0; steer({ set: { gogo_height: parseFloat(hInput.value) } }); }, 90);
    };
    hInput.onchange = () => {
      if (hTimer) { clearTimeout(hTimer); hTimer = 0; }
      steer({ set: { gogo_height: parseFloat(hInput.value) } });
    };
  }
  if (sInput && sOut) {
    sInput.oninput = () => {
      const v = parseFloat(sInput.value);
      sOut.textContent = `${v.toFixed(2)}x`;
      if (!sTimer) sTimer = setTimeout(() => { sTimer = 0; steer({ set: { gogo_speed: parseFloat(sInput.value) } }); }, 90);
    };
    sInput.onchange = () => {
      if (sTimer) { clearTimeout(sTimer); sTimer = 0; }
      steer({ set: { gogo_speed: parseFloat(sInput.value) } });
    };
  }
  const buttonsBox = $('mannequin-poses');
  if (buttonsBox) {
    const presets = [
      ['Cheek Pose', { rh: 'cheek', rf: 'soft', hd: [4, -10, 6] }],
      ['Hands on Hips', { lh: 'waist', rh: 'waist', lf: 'soft', rf: 'soft', to: [3, 0, -4] }],
      ['Shy / Chin', { lh: 'chin', lf: 'soft', hd: [6, 10, -8], to: [4, -6, 0] }],
      ['Cat Paws', { lh: 'paws', rh: 'paws', lf: 'fist', rf: 'fist', to: [6, 0, 0] }],
      ['Wave Live', { rh: 'wave', rf: 'spread', hd: [-2, -6, 6] }],
      ['Release', 'clear'],
    ];
    buttonsBox.textContent = '';
    for (const [label, mannequin] of presets) {
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = label;
      b.onclick = () => steer({ do: { mannequin } });
      buttonsBox.append(b);
    }
  }
  syncGogoUI(stageLook);
  renderPoses();
}
async function openStage() {
  canvas.hidden = $('source-sec').hidden = true;
  $('empty').lastChild.textContent = '';
  $('hint').textContent = 'Drag to turn · Scroll to zoom';
  const stage = document.createElement('iframe');
  stageFrame = stage;
  stage.title = 'Nova on her stage';
  stage.addEventListener('load', () => sendStageVisibility());
  retryStage = async () => {
    if (stage.isConnected) return; // A stage that runs finds Nova again by itself.
    const r = await fetch('/stage', { cache: 'no-store' }).catch(() => null);
    if (stage.isConnected) return; // Another try was faster.
    $('empty').hidden = !!r?.ok;
    if (r?.ok) { stage.src = '/stage'; canvas.after(stage); return; }
    feedLost = true;
    $('empty').querySelector('b').textContent = r ? 'Her stage is not available' : 'Could not reach Nova';
    $('empty').lastChild.textContent = r ? 'Restart Nova. If that does not help, build the stage again (theater/NOVA.md).' : 'Start her. This page then loads by itself.';
  };
  void retryStage();
  $('tuning-sec').hidden = true;
  $('talk-sec').hidden = $('tab-chat').hidden = false;
  if (window.top !== window) $('home').hidden = true; // Studio has its own conversation page.
  let sending = false;
  const note = text => { $('talk-note').textContent = text; };
  $('talk').onsubmit = async e => {
    e.preventDefault();
    const text = $('talk-text').value.trim();
    if (!text || sending) return;
    sending = true;
    const r = await fetch('/say', { method: 'POST', headers: { 'content-type': 'application/json', 'x-vtuber': '1' }, body: JSON.stringify({ text }) }).catch(() => null);
    sending = false;
    if (!r?.ok) note(r ? `Not sent. Nova refused it (${r.status}).` : 'Not sent. Could not reach Nova.');
    else { note(''); if ($('talk-text').value.trim() === text) $('talk-text').value = ''; }
  };
  $('stage-sec').hidden = $('call-sec').hidden = $('emotes-sec').hidden = false;
  const picks = { scene: { light: 'Light city', dark: 'Dark city', beach3d: 'Beach', bowroom: 'Bow Room', streameroffice: 'Streamer Office', afterhours: 'After Hours', neonarcade: 'Neon Arcade', moongarden: 'Moon Garden', void: 'Empty' },
    time: { auto: 'Auto', dawn: 'Dawn', noon: 'Noon', sunset: 'Sunset', night: 'Night' },
    shot: { default: 'Normal', close_up: 'Close up', medium: 'Chest up', full: 'Whole body', wide: 'Far', dramatic_low: 'Low', custom: 'Custom' } };
  const bowLighting = { bow_night: 0, bow_key: 1, bow_fill: 1, bow_practical: 1 };
  const start = { scene: 'light', time: 'auto', shot: 'default', light: 1, wind: 0, gaze: true, turn: true, ...bowLighting };
  const shot = document.createElement('select');
  const shotLabel = document.createElement('label');
  shotLabel.className = 'stage-pick';
  shotLabel.append('Framing', shot);
  $('cameras').replaceWith(shotLabel);
  const selectors = { scene: $('scenes'), time: $('times'), shot };
  const add = (id, text, run) => {
    const b = document.createElement('button');
    b.textContent = text;
    b.onclick = () => {
      if (id === 'emotes' || id === 'moves') flashButton(id, b, text, 2600);
      run();
    };
    $(id).append(b);
    return b;
  };
  for (const [key, names] of Object.entries(picks)) {
    const select = selectors[key];
    for (const [value, label] of Object.entries(names)) select.add(new Option(label, value));
    select.onchange = () => steer({ set: { [key]: select.value } });
  }
  for (const [v, text] of Object.entries({ push_in: 'Push in', orbit_subtle: 'Drift', arc_sweep: 'Sweep', hero_spiral_orbit: 'Spiral', pedestal_up: 'Rise' })) add('moves', text, () => steer({ do: { move: v } }));
  const facings = [['Front', 0], ['Left 30°', 30], ['Right 30°', -30], ['Side L', 65], ['Side R', -65], ['Back', 180]];
  for (const [text, deg] of facings) {
    const b = add('facings', text, () => steer({ do: { turn_deg: deg } }));
    b.dataset.deg = String(deg);
  }
  for (const [v, text] of Object.entries({ singleHandWave: 'Wave', waving: 'Big wave', bowSalute: 'Bow', handHeart: 'Hand heart', cheerUp: 'Cheer', joyfulJump: 'Jump', catPaws: 'Cat paws', puppyPaws: 'Puppy paws', fistCute: 'Cute fists', pokeDimple: 'Poke cheek', pokeFingers: 'Fidget', poutHum: 'Pout', shhLean: 'Shh', gazeObserve: 'Look around', fistThinking: 'Think', impatientWait: 'Impatient', relaxStretch: 'Stretch', sleepyNod: 'Sleepy', modelPose: 'Pose', rumbaDance: 'Rumba', bellyDanceWave: 'Belly dance', showFullBody: 'Showcase', angryJump: 'Tantrum', checkTime: 'Check time', airplaneGlide: 'Airplane' })) add('emotes', text, () => steer({ do: { clip: v } }));
  for (const key of ['light', 'wind']) $(`look-${key}`).onchange = e => steer({ set: { [key]: parseFloat(e.target.value) } });
  const showBowLevel = (key, level) => { $(`level-${key}`).textContent = `${Math.round(level * 100)}%`; };
  for (const key of Object.keys(bowLighting)) {
    const slider = $(`look-${key}`);
    slider.oninput = () => {
      showBowLevel(key, slider.valueAsNumber);
      stageFrame?.contentWindow?.postMessage({ type: 'nova-bow-room-light-preview', set: { [key]: slider.valueAsNumber } }, location.origin);
    };
    slider.onchange = () => steer({ set: { [key]: slider.valueAsNumber } });
  }
  let look = start;
  for (const key of ['gaze', 'turn']) $(`look-${key}`).onclick = () => steer({ set: { [key]: !look[key] } });
  showLook = next => {
    look = { ...start, ...next };
    for (const [key, select] of Object.entries(selectors)) select.value = Object.hasOwn(picks[key], look[key]) ? look[key] : start[key];
    for (const key of ['light', 'wind']) $(`look-${key}`).value = look[key];
    for (const key of Object.keys(bowLighting)) {
      $(`look-${key}`).value = look[key];
      showBowLevel(key, look[key]);
    }
    for (const key of ['gaze', 'turn']) $(`look-${key}`).setAttribute('aria-pressed', look[key]);
    $('times-row').hidden = look.scene !== 'beach3d';
    $('bow-lighting').hidden = look.scene !== 'bowroom';
    syncGogoUI?.(look);
  };
  showLook({});
  refreshLook = async () => {
    const version = stageLookVersion;
    try {
      const response = await fetch('/avatar/stage', { cache: 'no-store' });
      if (!response.ok) return;
      const settings = await response.json();
      if (version !== stageLookVersion) return;
      stageLook = settings;
      showLook(stageLook);
    } catch { /* The stage can send the current settings when it reconnects. */ }
  };
  void refreshLook();
  void initGogoLoco();
  makeMoves();
  let on = false, refused = '';
  const call = async () => {
    try {
      const d = await (await fetch('/integrations/mumble', { cache: 'no-store' })).json();
      const ready = d.state === 'connected' && d.video;
      on = !!(ready && d.video.on);
      $('call-camera').disabled = !ready;
      $('call-camera').textContent = on ? 'Stop video' : 'Start video';
      $('call-state').textContent = refused || (!ready ? 'Join a Mumble call to start video.' : d.video.message || 'Camera off.');
    } catch (_) { $('call-state').textContent = 'Could not reach Nova.'; }
  };
  $('call-camera').onclick = async () => {
    $('call-camera').disabled = true;
    const r = await fetch('/integrations/mumble/video', { method: 'POST', headers: { 'content-type': 'application/json', 'x-vtuber': '1' }, body: JSON.stringify({ on: !on }) }).catch(() => null);
    refused = r?.ok ? '' : 'Could not change the video. Try again.';
    await call();
    setTimeout(() => { refused = ''; }, 6000);
  };
  await call();
  setInterval(() => { if (!document.hidden) void call(); }, 3000);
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
// Nova's camera in a call: only the hidden browser that Nova starts opens this page with a key.
const film = await camera_for(new URLSearchParams(location.hash.slice(1)).get('camera'));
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
    ink.drawImage(canvas, 0, 0, width, height);
    const frame = new VideoFrame(picture, { timestamp: Math.round(ms * 1000) });
    encoder.encode(frame, { keyFrame: wantKey || count % (fps * 10) === 0 });
    frame.close();
    wantKey = false;
    count++;
  };
}
let request, previous = 0, next = 0, stageActive = true, compactStage = false;
let fullStagePreset = preset;
function sendStageVisibility() {
  stageFrame?.contentWindow?.postMessage({ type: 'nova-stage-visibility', active: stageActive }, location.origin);
}
function resetFrameClock() {
  previous = 0;
  next = 0;
  resetTelWindow(now());
  prevBoneQ.clear();
}
// The Studio parent keeps this frame mounted between views. Pause hidden work
// and do not count time spent hidden as a rendering hitch on resume.
window.addEventListener('message', event => {
  if (event.origin !== location.origin) return;
  if (event.data?.type === 'nova-stage-look' && event.source === stageFrame?.contentWindow) {
    const { settings, snapshot } = event.data;
    if (!settings || typeof settings !== 'object' || Array.isArray(settings)) return;
    stageLookVersion++;
    stageLook = snapshot ? settings : { ...stageLook, ...settings };
    showLook(stageLook);
    return;
  }
  if (event.data?.type === 'nova-stage-request-visibility' && event.source === stageFrame?.contentWindow) {
    sendStageVisibility();
    return;
  }
  if (event.source !== window.parent || event.data?.type !== 'nova-stage-visibility' || typeof event.data.active !== 'boolean') return;
  if (typeof event.data.compact === 'boolean' && compactStage !== event.data.compact) {
    if (event.data.compact) fullStagePreset = preset;
    compactStage = event.data.compact;
    document.documentElement.classList.toggle('compact', compactStage);
    if (controls) controls.enabled = !compactStage;
    if (!live) frame(compactStage ? 'bust' : fullStagePreset);
  }
  if (stageActive !== event.data.active) { stageActive = event.data.active; resetFrameClock(); }
  if (live) sendStageVisibility();
});
document.addEventListener('visibilitychange', resetFrameClock);
function animate(ms) {
  request = requestAnimationFrame(animate);
  if (!stageActive) return;
  if (ms + .5 < next) return;
  const interval = 1000 / 60;
  next = (ms - next >= interval ? ms : next) + interval;
  const t = ms / 1000;
  const frameDt = previous > 0 ? Math.max(0, t - previous) : 0;
  const dt = Math.min(frameDt, .05);
  previous = t;
  if (frameTime !== -Infinity && t - frameTime > stale) silence();
  if (studio) hud(t);
  if (live || !vrm) return;
  basePose();
  stepClips(dt);
  resetFrameTargets();
  idle(t, dt);
  conversation(t, dt);
  overlay(t);
  animateFingers(t, dt);
  applySpringRig(dt);
  applyTracking(t, dt);
  aimHead(dt);
  updateFaceState(t, dt);
  vrm.update(dt);
  applySpeciesIdle(t);
  applyDirectMorphs();
  // Animation remains clamped for stability, but telemetry must record real stalls.
  recordTelemetryFrame(t, frameDt);
  renderer.render(scene, camera);
  film?.(ms);
}
fetch('/avatar/tuning', { cache: 'no-store' }).then(r => r.ok ? r.json() : null).then(applyTuning).catch(() => {});
loadCatalog();
if (!live) {
  loadMotion();
  load();
}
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
