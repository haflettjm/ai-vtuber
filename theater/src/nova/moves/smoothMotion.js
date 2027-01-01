// Rounds off the corners between keyframes, less so for legs that are near the ground.
// From text-to-vrma, src/smoothMotion.js. Copyright (c) 2026 Kiratchi, MIT licence, see
// licenses/text-to-vrma-MIT.txt. Changed: standOnGround is new, upgrades of older files are left out.
import { Euler, Quaternion, Vector3, MathUtils } from 'three';
import { SKELETON } from './vrmaBuilder.js';

const q = r => new Quaternion().setFromEuler(new Euler(...r.map(MathUtils.degToRad), 'XYZ'));
const legSide = name => /^(left|right)(UpperLeg|LowerLeg|Foot)$/.exec(name)?.[1];
function sampler(keys, field, convert, blend, fallback) {
  const values = keys.map(k => convert(k[field]));
  return t => {
    if (!keys.length) return fallback.clone();
    if (t <= keys[0].t) return values[0].clone();
    let lo = 0, hi = keys.length - 1;
    if (t >= keys[hi].t) return values[hi].clone();
    while (hi - lo > 1) { const mid = (lo + hi) >> 1; if (keys[mid].t <= t) lo = mid; else hi = mid; }
    return blend(values[lo].clone(), values[hi], (t - keys[lo].t) / (keys[hi].t - keys[lo].t));
  };
}
const turning = tracks => Object.fromEntries(Object.entries(tracks).map(([bone, keys]) =>
  [bone, sampler(keys, 'r', q, (a, b, f) => a.slerp(b, f), new Quaternion())]));
const hipsPath = spec => sampler(spec.hips ?? [], 'p', p => new Vector3(...p), (a, b, f) => a.lerp(b, f), new Vector3());

/** Where a bone starts at time t, with the hips at their rest height. */
function place(bone, rotations, t) {
  const chain = [];
  for (let b = bone; b; b = SKELETON[b][0]) chain.unshift(b);
  const position = new Vector3(), rotation = new Quaternion();
  for (const b of chain) {
    position.add(new Vector3(...SKELETON[b][1]).applyQuaternion(rotation));
    rotation.multiply(rotations[b]?.(t) ?? new Quaternion());
  }
  return position;
}

// How free each foot is: 0 on the ground and around landing and take-off, 1 in the air.
function contactWeights(spec, rotations, radius) {
  const root = hipsPath(spec), count = Math.max(1, Math.ceil(spec.duration * 60));
  const heights = Object.fromEntries(['left', 'right'].map(side => [side, Array.from({ length: count + 1 }, (_, i) => {
    const t = spec.duration * i / count;
    return place(`${side}Foot`, rotations, t).y + root(t).y;
  })]));
  const floors = { left: Math.min(...heights.left), right: Math.min(...heights.right) };
  return (side, t) => {
    const from = Math.max(0, Math.floor((t - radius) / spec.duration * count));
    const to = Math.min(count, Math.ceil((t + radius) / spec.duration * count));
    let clearance = Infinity;
    for (let i = from; i <= to; i++) clearance = Math.min(clearance, heights[side][i] - floors[side]);
    const f = MathUtils.clamp((clearance - .02) / .06, 0, 1);
    return f * f * (3 - 2 * f);
  };
}

export function softenMotion(spec) {
  const result = structuredClone(spec), radius = .075;
  const rotations = turning(spec.tracks), weight = contactWeights(spec, rotations, radius);
  for (const [bone, keys] of Object.entries(spec.tracks)) {
    if (!(bone in SKELETON) || keys.length < 2) continue;
    const side = legSide(bone), lower = Boolean(side) || bone === 'hips';
    const at = rotations[bone], count = Math.ceil(spec.duration * (lower ? 60 : 30));
    const times = [...new Set([...keys.map(k => k.t), ...Array.from({ length: count + 1 }, (_, i) => spec.duration * i / count)])]
      .sort((a, b) => a - b).filter((t, i, a) => !i || t - a[i - 1] > 1e-6);
    const contactAt = t => side ? weight(side, t) : bone === 'hips' ? Math.min(weight('left', t), weight('right', t)) : 1;
    if (lower && times.every(t => contactAt(t) === 0)) continue;
    const originals = new Map(keys.map(k => [k.t, k]));
    result.tracks[bone] = times.map(t => {
      if (t === keys[0].t) return structuredClone(keys[0]);
      if (t === keys.at(-1).t) return structuredClone(keys.at(-1));
      const original = at(t), neighbors = at(t - radius).slerp(at(t + radius), .5);
      const edge = Math.max(0, Math.min(1, (t - keys[0].t) / radius, (keys.at(-1).t - t) / radius));
      let amount = (lower ? .35 : .6) * edge * contactAt(t);
      // Kicks and steps keep their reach: at most two degrees of change for the lower body.
      if (lower) amount = Math.min(amount, MathUtils.degToRad(bone === 'hips' ? 1 : 2) / Math.max(1e-9, original.angleTo(neighbors)));
      if (amount === 0 && originals.has(t)) return structuredClone(originals.get(t));
      const e = new Euler().setFromQuaternion(original.slerp(neighbors, amount), 'XYZ');
      return { t, r: [e.x, e.y, e.z].map(MathUtils.radToDeg) };
    });
  }
  return result;
}

// How far above the ground each part is when it touches it.
const TOUCH = { leftFoot: .08, rightFoot: .08, leftLowerLeg: .06, rightLowerLeg: .06, hips: .1, leftHand: .03, rightHand: .03, head: .08 };

/**
 * Language models bend her knees and forget to lower her, or lower her without bending them.
 * Take the height of the hips from the pose, so that the lowest part of her touches the ground.
 * Only the part of the written height that is above standing is kept: that is a jump.
 */
export function standOnGround(spec) {
  const rotations = turning(spec.tracks), root = hipsPath(spec), count = Math.ceil(spec.duration * 30);
  const hips = Array.from({ length: count + 1 }, (_, i) => {
    const t = spec.duration * i / count, p = root(t);
    const low = Math.min(...Object.entries(TOUCH).map(([bone, r]) => place(bone, rotations, t).y - r));
    return { t, p: [p.x, Math.max(0, p.y) - low, p.z] };
  });
  return { ...spec, hips };
}
