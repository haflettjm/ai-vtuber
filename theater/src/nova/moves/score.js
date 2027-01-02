// Measures a finished move from its keyframes: does she stay on her feet, how fast and how smoothly does she move.
// The stage saves these numbers with every new move; scripts/score-moves.mjs works them out without a browser.
import { Euler, MathUtils, Quaternion, Vector3 } from 'three';
import { SKELETON } from './vrmaBuilder.js';
import { FPS } from './timing.js';
import { centre } from './balance.js';

const BODY = Object.keys(SKELETON).filter(b => !/Thumb|Index|Middle|Ring|Little/.test(b));
const bend = new Euler();

/** One track as a function of time. Finished moves have a key for every frame, a repeating one only a few. */
function reader(keys, read, mix) {
  if (!keys?.length) return null;
  const values = keys.map(read);
  let k = 0;
  return t => {
    while (k < keys.length - 1 && keys[k + 1].t <= t + 1e-9) k++;
    const a = keys[k], b = keys[k + 1];
    return !b || t <= a.t ? values[k] : mix(values[k], values[k + 1], (t - a.t) / (b.t - a.t));
  };
}

/** Where her joints are in every frame, and how her feet are turned. */
function play(move, rig) {
  const off = Object.fromEntries(BODY.map(b => [b, new Vector3(...(rig?.[b] ?? SKELETON[b][1]))]));
  const turns = Object.fromEntries(BODY.map(b => [b, reader(move.tracks[b], ({ r }) => new Quaternion().setFromEuler(bend.set(...r.map(MathUtils.degToRad), 'XYZ')), (p, q, u) => p.clone().slerp(q, u))]));
  const hips = reader(move.hips, ({ p }) => new Vector3(...p), (p, q, u) => p.clone().lerp(q, u));
  return Array.from({ length: Math.round(move.duration * FPS) + 1 }, (_, f) => {
    const t = f / FPS, at = {}, turn = {};
    for (const bone of BODY) {
      const parent = SKELETON[bone][0], own = turns[bone]?.(t) ?? new Quaternion();
      at[bone] = parent ? off[bone].clone().applyQuaternion(turn[parent]).add(at[parent]) : off.hips.clone().add(hips?.(t) ?? new Vector3());
      turn[bone] = parent ? turn[parent].clone().multiply(own) : own;
    }
    return { at, turn };
  });
}

/** How far a point is outside the area that a few points on the floor span. */
export function outside(p, points) {
  const sorted = [...points].sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const cross = (o, a, b) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const half = list => { const h = []; for (const q of list) { while (h.length > 1 && cross(h.at(-2), h.at(-1), q) <= 0) h.pop(); h.push(q); } return h.slice(0, -1); };
  const edge = sorted.length < 3 ? sorted : [...half(sorted), ...half(sorted.reverse())];
  let within = edge.length > 2, near = Infinity;
  edge.forEach((a, i) => {
    const b = edge[(i + 1) % edge.length], dx = b[0] - a[0], dy = b[1] - a[1];
    const u = MathUtils.clamp(((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy || 1), 0, 1);
    near = Math.min(near, Math.hypot(p[0] - a[0] - u * dx, p[1] - a[1] - u * dy));
    if (cross(a, b, p) < 0) within = false;
  });
  return within ? 0 : near;
}

const share = (list, part) => { const s = [...list].sort((a, b) => a - b); return s[Math.min(s.length - 1, Math.floor(s.length * part))] ?? 0; };
const round = (v, digits = 2) => Number(v.toFixed(digits));

/**
 * `move` is what animate() gives, or the tracks of a repeating move; `rig` comes from measure().
 * Lengths in cm, speeds in m/s, jolt in m/s². Smaller is calmer, except `seconds`.
 */
export function score(move, rig = null) {
  const frames = play(move, rig), toes = new Vector3(...(rig?.leftToes ?? SKELETON.leftToes[1]));
  const ankle = ['hips', 'leftUpperLeg', 'leftLowerLeg', 'leftFoot'].reduce((sum, b) => sum + (rig?.[b] ?? SKELETON[b][1])[1], 0);
  let worst = 0, off = 0, air = 0, slide = 0, before = {};
  for (const { at, turn } of frames) {
    const floor = [], now = {};
    for (const side of ['left', 'right']) {
      const foot = at[`${side}Foot`], toe = at[`${side}Toes`];
      const put = (p, from, q) => p.applyQuaternion(q).add(from);
      for (const x of [-.035, .035]) for (const p of [put(new Vector3(x, -ankle, -.05), foot, turn[`${side}Foot`]), put(new Vector3(x, -ankle, toes.z), foot, turn[`${side}Foot`]), put(new Vector3(x, -ankle - toes.y, .06), toe, turn[`${side}Toes`])])
        if (p.y < .02) floor.push([p.x, p.z]);
      now[side] = put(new Vector3(0, -ankle - toes.y, 0), toe, turn[`${side}Toes`]);
      // The ball of a foot that stays on the floor has to stay in its place.
      if (before[side] && now[side].y < .012 && before[side].y < .012) slide += Math.hypot(now[side].x - before[side].x, now[side].z - before[side].z);
    }
    before = now;
    if (!floor.length) { air++; continue; }
    const mass = centre(at), out = outside([mass.x, mass.z], floor);
    worst = Math.max(worst, out);
    if (out > .01) off++;
  }
  // Thirty steps a second: finer ones would measure rounding.
  const half = frames.filter((_, f) => f % 2 === 0), speeds = bone => half.slice(1).map((o, i) => o.at[bone].distanceTo(half[i].at[bone]) * FPS / 2);
  const jolts = bone => half.slice(2).map((o, i) => o.at[bone].clone().sub(half[i + 1].at[bone]).sub(half[i + 1].at[bone].clone().sub(half[i].at[bone])).length() * (FPS / 2) ** 2);
  const usual = list => share(list.filter(v => v > .05), .5), most = list => list.reduce((a, b) => Math.max(a, b), 0);
  const hands = [...speeds('leftHand'), ...speeds('rightHand')], head = speeds('head'), hips = speeds('hips');
  return {
    seconds: round(move.duration), off_balance_cm: round(worst * 100, 1), off_balance_percent: round(100 * off / frames.length, 1), air_percent: round(100 * air / frames.length, 1),
    hands_peak: round(most(hands)), hands_usual: round(usual(hands)), head_peak: round(most(head)), head_usual: round(usual(head)), hips_peak: round(most(hips)), hips_usual: round(usual(hips)),
    jolt: round(Math.max(share(jolts('leftHand'), .95), share(jolts('rightHand'), .95)), 1), foot_slide_cm: round(slide * 100, 1),
  };
}
