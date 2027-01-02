// Builds a VRMA file (a binary glTF with the VRMC_vrm_animation extension) from checked keyframes.
// From text-to-vrma, src/vrmaBuilder.js. Copyright (c) 2026 Kiratchi, MIT licence, see
// licenses/text-to-vrma-MIT.txt. Changed: comments in English, eye direction left out, input is
// already checked by src/moves.rs.
import * as THREE from 'three';
import { prepareContinuousLoop } from './loopPlayback.js';

// Rest pose of the skeleton in the file (VRM 1.0: faces +Z, +X is her left, T-pose): [parent, offset].
export const SKELETON = {
  hips: [null, [0, 0.9, 0]],
  spine: ['hips', [0, 0.08, 0]],
  chest: ['spine', [0, 0.12, 0]],
  upperChest: ['chest', [0, 0.12, 0]],
  neck: ['upperChest', [0, 0.13, 0]],
  head: ['neck', [0, 0.08, 0]],
  leftShoulder: ['upperChest', [0.03, 0.10, 0]],
  leftUpperArm: ['leftShoulder', [0.06, 0, 0]],
  leftLowerArm: ['leftUpperArm', [0.24, 0, 0]],
  leftHand: ['leftLowerArm', [0.22, 0, 0]],
  rightShoulder: ['upperChest', [-0.03, 0.10, 0]],
  rightUpperArm: ['rightShoulder', [-0.06, 0, 0]],
  rightLowerArm: ['rightUpperArm', [-0.24, 0, 0]],
  rightHand: ['rightLowerArm', [-0.22, 0, 0]],
  leftUpperLeg: ['hips', [0.09, -0.02, 0]],
  leftLowerLeg: ['leftUpperLeg', [0, -0.38, 0]],
  leftFoot: ['leftLowerLeg', [0, -0.42, 0]],
  leftToes: ['leftFoot', [0, -0.05, 0.1]],
  rightUpperLeg: ['hips', [-0.09, -0.02, 0]],
  rightLowerLeg: ['rightUpperLeg', [0, -0.38, 0]],
  rightFoot: ['rightLowerLeg', [0, -0.42, 0]],
  rightToes: ['rightFoot', [0, -0.05, 0.1]],
};
// Thumbs and fingers get anatomical rest poses when not specified by the move.
const THUMB = [['Metacarpal', [0.028, -0.012, 0.032]], ['Proximal', [0.034, 0, 0.022]], ['Distal', [0.026, 0, 0.016]]];
const THUMB_CURL = { Metacarpal: [-3.5, 7, -6], Proximal: [-2, 5, -7], Distal: [0, 2.5, -4.5] };
const FINGER_LENGTH = { Proximal: 0.09, Intermediate: 0.035, Distal: 0.025 };
const FINGER_CURL = { Proximal: 14, Intermediate: 17, Distal: 10 };
const FINGER_SCALE = { Index: 0.82, Middle: 0.95, Ring: 1.08, Little: 1.22 };
const FINGER_SPLAY = { Index: 2, Middle: 0.5, Ring: -1.5, Little: -3.5 };
const FINGERS = { Index: 0.025, Middle: 0.008, Ring: -0.008, Little: -0.024 };
for (const side of ['left', 'right']) {
  const sign = side === 'left' ? 1 : -1;
  let thumbParent = `${side}Hand`;
  for (const [part, [x, y, z]] of THUMB) {
    const name = `${side}Thumb${part}`;
    SKELETON[name] = [thumbParent, [sign * x, y, z]];
    thumbParent = name;
  }
  for (const [finger, z] of Object.entries(FINGERS)) {
    let parent = `${side}Hand`;
    for (const [part, length] of Object.entries(FINGER_LENGTH)) {
      const name = `${side}${finger}${part}`;
      SKELETON[name] = [parent, [sign * length, 0, part === 'Proximal' ? z : 0]];
      parent = name;
    }
  }
}
export const HIPS_HEIGHT = 0.9;
const ALL_BONES = Object.keys(SKELETON);

const euler = new THREE.Euler(), quat = new THREE.Quaternion();
const eulerQuat = deg => quat.setFromEuler(euler.set(...deg.map(THREE.MathUtils.degToRad), 'XYZ')).toArray();
const inOrder = keys => [...keys].sort((a, b) => a.t - b.t);

/**
 * spec: { name, duration, loop, tracks: { bone: [{ t, r: [x, y, z] degrees }] },
 *         hips: [{ t, p: [x, y, z] offset in metres }], expressions: { happy: [{ t, w }] } }
 * Returns the file as an ArrayBuffer. A looping move is baked so that its end runs into its start.
 */
export function buildVRMA(spec) {
  const nodes = [], nodeIndex = {};
  for (const name of ALL_BONES) {
    nodeIndex[name] = nodes.length;
    nodes.push({ name: `J_${name}`, translation: [...SKELETON[name][1]] });
  }
  for (const name of ALL_BONES) {
    const parent = SKELETON[name][0];
    if (parent !== null) (nodes[nodeIndex[parent]].children ??= []).push(nodeIndex[name]);
  }

  const tracks = { ...spec.tracks }, length = spec.duration;
  for (const side of ['left', 'right']) {
    const sign = side === 'left' ? 1 : -1;
    // Lift the collarbone a little with a high arm, so the shoulder does not collapse.
    const arm = tracks[`${side}UpperArm`];
    if (arm?.length && !tracks[`${side}Shoulder`]) {
      const keys = arm.map(k => ({ t: k.t, r: [0, 0, sign * Math.min(14, Math.max(0, sign * k.r[2] - 55) * 0.4)] }));
      if (keys.some(k => k.r[2] !== 0)) tracks[`${side}Shoulder`] = keys;
    }
    for (const [part, [x, y, z]] of Object.entries(THUMB_CURL)) {
      const r = [x, sign * y, sign * z];
      tracks[`${side}Thumb${part}`] ??= [{ t: 0, r }, { t: length, r }];
    }
    for (const finger of Object.keys(FINGERS)) {
      const scale = FINGER_SCALE[finger];
      for (const [part, deg] of Object.entries(FINGER_CURL)) {
        const y = part === 'Proximal' ? sign * FINGER_SPLAY[finger] : 0;
        const r = [0, y, -sign * deg * scale];
        tracks[`${side}${finger}${part}`] ??= [{ t: 0, r }, { t: length, r }];
      }
    }
  }

  // [track name, node, path, times, values]
  let curves = [];
  const add = (name, node, path, keys, value) => {
    const sorted = inOrder(keys);
    curves.push([name, node, path, Float32Array.from(sorted, k => k.t), Float32Array.from(sorted.flatMap(value))]);
  };
  for (const [bone, keys] of Object.entries(tracks)) {
    if (bone in SKELETON && keys?.length) add(`J_${bone}.quaternion`, nodeIndex[bone], 'rotation', keys, k => eulerQuat(k.r));
  }
  if (spec.hips?.length) add('J_hips.position', nodeIndex.hips, 'translation', spec.hips, k => [k.p[0], HIPS_HEIGHT + k.p[1], k.p[2]]);
  // VRMA keeps the weight of an expression in the x position of a node of its own.
  const preset = {};
  for (const [name, keys] of Object.entries(spec.expressions ?? {})) {
    if (!keys?.length) continue;
    preset[name] = { node: nodes.length };
    nodes.push({ name: `E_${name}`, translation: [0, 0, 0] });
    add(`E_${name}.position`, preset[name].node, 'translation', keys, k => [Math.max(0, Math.min(1, k.w)), 0, 0]);
  }
  const prepared = Boolean(spec.loop) && length >= 0.25;
  if (prepared) {
    const clip = new THREE.AnimationClip('move', length, curves.map(([name, , path, times, values]) =>
      new (path === 'rotation' ? THREE.QuaternionKeyframeTrack : THREE.VectorKeyframeTrack)(name, [...times], [...values])));
    const baked = new Map(prepareContinuousLoop(clip, 'J_hips').clip.tracks.map(t => [t.name, t]));
    curves = curves.map(([name, node, path]) => [name, node, path, baked.get(name).times, baked.get(name).values]);
  }

  const parts = [], bufferViews = [], accessors = [], samplers = [], channels = [];
  let size = 0;
  const store = (array, type, width) => {
    bufferViews.push({ buffer: 0, byteOffset: size, byteLength: array.byteLength });
    parts.push(array);
    size += array.byteLength;
    accessors.push({ bufferView: bufferViews.length - 1, componentType: 5126, count: array.length / width, type,
      ...(type === 'SCALAR' ? { min: [array[0]], max: [array.at(-1)] } : {}) });
    return accessors.length - 1;
  };
  for (const [, node, path, times, values] of curves) {
    samplers.push({ input: store(times, 'SCALAR', 1), output: path === 'rotation' ? store(values, 'VEC4', 4) : store(values, 'VEC3', 3), interpolation: 'LINEAR' });
    channels.push({ sampler: samplers.length - 1, target: { node, path } });
  }
  return packGLB({
    asset: { version: '2.0', generator: 'Nova, text-to-vrma', ...(spec.extras ? { extras: spec.extras } : {}) },
    extensionsUsed: ['VRMC_vrm_animation'],
    extensions: { VRMC_vrm_animation: {
      specVersion: '1.0',
      humanoid: { humanBones: Object.fromEntries(ALL_BONES.map(name => [name, { node: nodeIndex[name] }])) },
      ...(Object.keys(preset).length ? { expressions: { preset } } : {}),
    } },
    scene: 0,
    scenes: [{ nodes: [nodeIndex.hips, ...Object.values(preset).map(e => e.node)] }],
    nodes,
    animations: [{ name: spec.name || 'move', channels, samplers, extras: { textToMotionLoop: { version: 1, enabled: Boolean(spec.loop), prepared } } }],
    accessors, bufferViews, buffers: [{ byteLength: size }],
  }, parts, size);
}

function packGLB(json, parts, size) {
  const text = new TextEncoder().encode(JSON.stringify(json));
  const textSize = Math.ceil(text.length / 4) * 4, total = 12 + 8 + textSize + 8 + size;
  const buffer = new ArrayBuffer(total), view = new DataView(buffer), bytes = new Uint8Array(buffer);
  [0x46546c67, 2, total, textSize, 0x4e4f534a].forEach((n, i) => view.setUint32(i * 4, n, true));
  bytes.fill(0x20, 20, 20 + textSize).set(text, 20);
  let at = 20 + textSize;
  view.setUint32(at, size, true);
  view.setUint32(at + 4, 0x004e4942, true);
  at += 8;
  for (const part of parts) {
    bytes.set(new Uint8Array(part.buffer, part.byteOffset, part.byteLength), at);
    at += part.byteLength;
  }
  return buffer;
}
