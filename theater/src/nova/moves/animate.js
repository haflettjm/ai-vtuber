// Turns a few key poses into natural motion. The language model says where her hands go and what
// her body does; here that becomes smooth curves, planted feet and joints that follow each other.
import { Euler, MathUtils, Matrix4, Quaternion, Vector3 } from 'three';
import { SKELETON } from './vrmaBuilder.js';
import { FPS, bump, cover, ease, follow, run, soften } from './timing.js';
import { LEGS, LIFT, SHIFT, foot, pace, plan, walk } from './feet.js';
import { centre } from './balance.js';
import { looks } from './face.js';

const { clamp, degToRad: rad, radToDeg, smoothstep } = MathUtils;
const V = (x = 0, y = 0, z = 0) => new Vector3(x, y, z);
/** How long everything takes: 1 is natural, crisp tempo without stretching beats. */
const TEMPO = { slow: 1.24, easy: 1.0, quick: .8 }, LONGEST = 24;

// Fingers: bend in degrees of [index, middle, ring, little].
const HANDS = {
  relaxed: [11, 15, 20, 25], soft: [18, 24, 30, 36], open: [3, 3, 4, 6], spread: [1, 1, 2, 3],
  fist: [84, 86, 88, 88], point: [8, 82, 86, 88], peace: [7, 8, 84, 86],
  heart: [46, 78, 84, 86], pinch: [42, 22, 26, 30], thumbsup: [82, 85, 87, 88], tucked: [28, 33, 38, 44],
};
// Knuckle splay (spread/close) in degrees of [index, middle, ring, little].
const SPLAY = {
  relaxed: [2, .5, -1.5, -3.5], soft: [2.5, .5, -2, -4], open: [6, 1.8, -2.5, -6.5], spread: [11, 3.5, -4.5, -11],
  fist: [-1, 0, .5, 1.5], point: [0, -1, -1.5, -2], peace: [9, -8, -1, -2],
  heart: [3, -1, -1.5, -2], pinch: [2, 3, -1, -3], thumbsup: [-1, 0, .5, 1.5], tucked: [1, 0, -1, -2],
};
// Thumb joint rotations [x, y, z] in degrees for [Metacarpal, Proximal, Distal].
const THUMBS = {
  relaxed: [[-3.5, 7, -6], [-2, 5, -7], [0, 2.5, -4.5]],
  soft: [[-4, 10, -9], [-3, 8, -11], [0, 4, -8]],
  open: [[-2, 3, 4], [-1, 2, 2], [0, 1, 0]],
  spread: [[-1, -4, 12], [0, -2, 6], [0, 0, 2]],
  fist: [[-8, 28, -24], [-6, 26, -34], [0, 10, -28]],
  point: [[-7, 24, -20], [-5, 22, -28], [0, 8, -22]],
  peace: [[-8, 30, -22], [-6, 28, -32], [0, 12, -24]],
  heart: [[-4, 18, 8], [-2, 10, 4], [0, 4, -6]],
  pinch: [[-5, 22, -8], [-3, 16, -12], [0, 6, -14]],
  thumbsup: [[2, -6, 26], [0, -3, 12], [0, 0, 4]],
  tucked: [[-5, 14, -12], [-3, 11, -15], [0, 5, -10]],
};
// The fingers that go with a place when the pose does not say.
const GRIP = {
  crossed: 'tucked', hug: 'tucked', paws: 'fist', lips: 'point', wag: 'point',
  hair: 'pinch', beckon: 'relaxed', kiss: 'soft', blow: 'spread',
  wave: 'spread', shrug: 'open', crown: 'heart', heart: 'heart',
  chin: 'soft', cheek: 'soft', mouth: 'soft', ear: 'open', waist: 'soft', chest: 'soft', up: 'spread',
  overhead: 'open', clap: 'open',
};
// Hands that hold on to her hips or her head move along with them; the others move with her chest.
const HELD = { waist: 'hips', thigh: 'hips', back: 'hips', chin: 'head', mouth: 'head', cheek: 'head', ear: 'head', head: 'head', nape: 'head', hair: 'head', lips: 'head', kiss: 'head', crown: 'head' };

/** Rest offsets of the avatar on stage, scaled to the skeleton in the file. */
export function measure(vrm) {
  const top = vrm?.humanoid?.normalizedRestPose?.hips?.position?.[1];
  if (!top) return null;
  const rig = {};
  for (const bone in SKELETON) {
    if (bone === 'hips') { rig.hips = SKELETON.hips[1]; continue; }
    const rest = vrm.humanoid.normalizedRestPose[bone]?.position;
    // Optional bones that this avatar lacks add no length.
    if (!rest && /Toes/.test(bone)) continue;
    rig[bone] = rest ? rest.map(v => v * .9 / top) : /chest|neck|shoulder/i.test(bone) ? [0, 0, 0] : SKELETON[bone][1];
  }
  return rig;
}

const frame = (dir, pole) => {
  const x = dir.clone().normalize(), y = pole.clone().addScaledVector(x, -pole.dot(x)).normalize();
  return new Matrix4().makeBasis(x, y, V().crossVectors(x, y));
};
/** The rotation that takes a bone from its rest direction and bending side to new ones. */
const aim = (dir0, pole0, dir, pole) => new Quaternion().setFromRotationMatrix(frame(dir, pole).multiply(frame(dir0, pole0).transpose()));

/** Two bones that reach from `from` towards `to`; the joint between them points to `pole`. */
function reach(from, to, a, b, pole) {
  const line = to.clone().sub(from), dist = clamp(line.length(), Math.abs(a - b) + .02, (a + b) * .986);
  line.normalize();
  const side = pole.clone().addScaledVector(line, -pole.dot(line)).normalize();
  const cos = clamp((a * a + dist * dist - b * b) / (2 * a * dist), -1, 1);
  const upper = line.clone().multiplyScalar(cos).addScaledVector(side, Math.sqrt(1 - cos * cos));
  const lower = from.clone().addScaledVector(line, dist).sub(from.clone().addScaledVector(upper, a)).normalize();
  return [upper, lower, side];
}

/** Places for a wrist, seen from the upper chest: [outward, up, forward] in metres, how the palm turns,
 * whether the elbow points out (0) or down (1), wrist curl toward the palm, and radial/ulnar wrist tilt. */
function places(at) {
  const { shoulder, head, hips, arm } = at, s = arm / .46;
  const p = (x, y, z, turn = 0, drop = 0, curl = 0, tilt = 0) => [x, y, z, turn, drop, curl, tilt];
  return {
    rest: p(shoulder.x + .09 * s, shoulder.y - .44 * s, .04, 8, 0, 5, -3),
    waist: p(hips.x + .115, hips.y + .12, .03, 28, .25, 26, -12),
    thigh: p(hips.x + .06, hips.y - .1, .15, 16, .15, 12, -5),
    back: p(.06, hips.y + .1, -.15, 20, .2, -12, -6),
    chest: p(.05, shoulder.y - .1, .2, 16, .5, 18, 8),
    heart: p(.045, shoulder.y - .1, .19, 18, .5, 20, 10),
    crossed: p(-.09, shoulder.y - .17, .2, 0, .2, 42, 4),
    hug: p(-.1, shoulder.y - .1, .17, 0, .6, 45, 6),
    paws: p(.13, shoulder.y - .03, .19, 10, 1, 44, -6),
    crown: p(.07, head.y + .3, .05, 12, 0, 32, 10),
    chin: p(.07, head.y - .17, .13, -32, 1, 20, 10),
    mouth: p(.09, head.y - .125, .15, -18, .9, 14, 8),
    cheek: p(.15, head.y - .1, .11, -18, 1, 16, 12),
    ear: p(.2, head.y + .02, .06, -10, .8, 8, 8),
    head: p(.12, head.y + .2, .06, 18, .2, 16, 6),
    nape: p(.12, head.y + .08, -.1, 24, .3, 18, 4),
    hair: p(.17, head.y - .12, .12, -22, .9, 18, 10),
    lips: p(.05, head.y - .125, .16, -14, 1, 10, 8),
    kiss: p(.075, head.y - .125, .15, -28, .9, 18, 6),
    blow: p(.08, head.y - .1, .36, -78, .7, -16, 8),
    beckon: p(shoulder.x + .02, shoulder.y - .05, .33, -85, .8, 8, 0),
    wag: p(shoulder.x - .01, shoulder.y + .02, .26, -8, .9, -6, 0),
    up: p(shoulder.x + .07, shoulder.y + .42 * s, .06, -10, .1, -8, 6),
    overhead: p(.04, head.y + .34 * s, .07, 72, .08, -4, 8),
    clap: p(.03, shoulder.y - .06, .24, 78, .55, 6, 4),
    out: p(shoulder.x + .42 * s, shoulder.y + .02, .1, -14, .15, -6, -4),
    front: p(shoulder.x - .02, shoulder.y - .02, .42 * s, -20, .3, -6, 0),
    shrug: p(shoulder.x + .24 * s, shoulder.y - .16 * s, .2, -82, .45, -10, -10),
    wave: p(shoulder.x + .16 * s, shoulder.y + .22 * s, .14, -10, .8, -8, 0),
  };
}

const SHAPE = ['to', 'hd', 'lh', 'rh'], NONE = { to: [0, 0, 0], hd: [0, 0, 0] };
const far = (a, b, n = 3) => Math.hypot(...a.slice(0, n).map((x, i) => b[i] - x));
/** Seconds that a change takes at an easy pace. */
const LONG = { lh: d => .38 + .78 * d, rh: d => .38 + .78 * d, hd: d => .42 + d / 105, to: d => .46 + d / 82, tn: d => .48 + d / 135, y: d => .38 + 1.55 * d };

/** Reads the poses into complete stances: each one says where every part is. */
function read(spec, spots, shoulder) {
  const hand = (name, v) => {
    // Right on her shoulder is no place for a hand: she means that the arm hangs loose.
    if (typeof v !== 'string' && Math.hypot(...v) < 16) v = 'rest';
    if (typeof v !== 'string') return { spot: [shoulder.x + v[0] / 100, shoulder.y + v[1] / 100, v[2] / 100, 0, .5, 0, 0], with: 'chest', word: '' };
    const spot = spots[v] ?? spots.rest, under = name === 'rh' && (v === 'crossed' || v === 'hug');
    // One arm lies over the other.
    return { spot: under ? spot.map((n, i) => n - ([0, .05, .035][i] ?? 0)) : spot, with: HELD[v] ?? 'chest', word: v };
  };
  const rest = { t: 0, yaw: 0, x: 0, z: 0, left: 'flat', right: 'flat', weight: .5, sway: 0, up: null, high: 0, low: 0, push: 0, jump: 0, to: [0, 0, 0], hd: [0, 0, 0], lh: hand('lh', 'rest'), rh: hand('rh', 'rest'), over: 0 };
  const list = [rest];
  let yaw = 0, side = 0;
  for (const pose of spec.poses) {
    const s = { ...list.at(-1), t: pose.t, jump: 0 };
    if (pose.hp) { side = pose.hp[0]; s.low = Math.max(0, -pose.hp[1]) / 100; s.push = pose.hp[2]; }
    if (pose.jump) s.jump = clamp(pose.jump[0], 6, 30) / 100;
    if (pose.tn) yaw = pose.tn[0];
    if (pose.go) { s.x = clamp(pose.go[0] / 100, -.2, .2); s.z = clamp(pose.go[1] / 100, -.16, .2); }
    if (pose.to) s.to = pose.to;
    if (pose.hd) s.over = pose.hd === 'back' ? 1 : 0;
    if (Array.isArray(pose.hd)) s.hd = pose.hd;
    s.yaw = yaw;
    for (const name of ['lh', 'rh']) if (name in pose) s[name] = hand(name, pose[name]);
    for (const [key, name] of [['ll', 'left'], ['rl', 'right']]) if (pose[key] in LEGS) s[name] = pose[key];
    // Reset opposite foot when alternating front/behind steps without explicitly clearing it.
    if ((pose.rl === 'front' || pose.rl === 'behind') && !pose.ll && s.left === pose.rl) s.left = 'flat';
    if ((pose.ll === 'front' || pose.ll === 'behind') && !pose.rl && s.right === pose.ll) s.right = 'flat';
    // Hips that go up take her onto her toes.
    const rise = pose.hp && !pose.jump ? pose.hp[1] : 0;
    for (const name of ['left', 'right']) if (rise > 3 && s[name] === 'flat') s[name] = 'tip'; else if (pose.hp && rise <= 0 && s[name] === 'tip' && !pose.ll && !pose.rl) s[name] = 'flat';
    if (pose.ll === 'tip' && !pose.rl) s.right = 'tip'; else if (pose.rl === 'tip' && !pose.ll) s.left = 'tip';
    // Knee lifts are per-pose so omitting lk/rk puts the foot cleanly back on the floor.
    const lk = pose.lk?.[0] ?? 0, rk = pose.rk?.[0] ?? 0;
    const lifted = lk > 12 ? 'left' : rk > 12 ? 'right' : LEGS[s.left].up ? 'left' : LEGS[s.right].up ? 'right' : null;
    if (LEGS[s.left].free && LEGS[s.right].free) s[pose.ll in LEGS && !(pose.rl in LEGS) ? 'right' : 'left'] = 'flat';
    s.up = lifted; s.high = lifted === 'left' ? (lk > 12 ? Math.max(38, lk) : 0) : lifted === 'right' ? (rk > 12 ? Math.max(38, rk) : 0) : 0;
    if (lifted && LEGS[s[lifted === 'left' ? 'right' : 'left']].free) s[lifted === 'left' ? 'right' : 'left'] = 'flat';
    const free = lifted ?? (LEGS[s.left].free ? 'left' : LEGS[s.right].free ? 'right' : null), size = clamp(Math.abs(side), 0, 16);
    s.sway = free ? (free === 'left' ? -1 : 1) * Math.max(size, 6) : clamp(side, -16, 16);
    s.weight = free ? (free === 'left' ? .06 : .94) : clamp(.5 + s.sway / 18 * .42, .08, .92);
    // A look over the shoulder needs her body turned most of the way, but not further than her neck can follow.
    if (s.over) {
      const turned = ((yaw + 180) % 360 + 360) % 360 - 180, way = turned < 0 ? -1 : 1;
      yaw += way * clamp(Math.abs(turned), 105, 130) - turned;
      s.yaw = yaw; s.to = [clamp(s.to[0], -14, 18), -way * 32, s.to[2]]; s.hd = [2, -way * 58, way * 6];
    } else {
      s.to = [clamp(s.to[0] + Math.max(0, -s.push) * 1.15, -26, 56), s.to[1], s.to[2]];
    }
    const prev = list.at(-1);
    const isJackHop = (s.left === 'wide' && s.right === 'wide' && prev.left === 'flat' && prev.right === 'flat')
      || (s.left === 'flat' && s.right === 'flat' && prev.left === 'wide' && prev.right === 'wide');
    const symArmsUp = (s.lh.spot[1] > .20 && s.rh.spot[1] > .20) || (prev.lh.spot[1] > .20 && prev.rh.spot[1] > .20);
    if (!s.jump && isJackHop && symArmsUp) {
      s.jump = .11;
    }
    list.push(s);
  }
  // A kiss leaves her lips and flies to you.
  for (const name of ['lh', 'rh']) for (let i = 1; i < list.length; i++) {
    if (list[i][name].word !== 'kiss' || list[i - 1][name].word === 'kiss') continue;
    const send = list[i].t + .75, next = list.findIndex((s, k) => k > i && (s[name].word !== 'kiss' || s.t > send - .2));
    if (next < 0 || list[next].t > send + .4) list.splice(next < 0 ? list.length : next, 0, { ...list[next < 0 ? list.length - 1 : next - 1], t: send, jump: 0 });
    for (let k = next < 0 ? list.length - 1 : next; k < list.length && list[k][name].word === 'kiss'; k++) list[k] = { ...list[k], [name]: hand(name, 'blow') };
  }
  return list;
}

export function animate(spec, rig = null) {
  const off = Object.fromEntries(Object.keys(SKELETON).map(b => [b, V(...(rig?.[b] ?? SKELETON[b][1]))]));
  const chestTop = off.spine.clone().add(off.chest).add(off.upperChest);
  const shoulder = off.leftShoulder.clone().add(off.leftUpperArm), head = off.neck.clone().add(off.head);
  const armA = off.leftLowerArm.length(), armB = off.leftHand.length(), legA = off.leftLowerLeg.length(), legB = off.leftFoot.length(), leg = legA + legB;
  const spots = places({ shoulder, head, hips: V(off.leftUpperLeg.x, -chestTop.y, 0), arm: armA + armB });
  let tempo = TEMPO[spec.tempo] ?? 1;

  // The poses, and the way back to standing at ease, so that nothing has to fall into place afterwards.
  const stances = read(spec, spots, shoulder), last = stances.at(-1), rest = stances[0];
  stances.push({ ...rest, t: last.t + clamp(spec.duration - last.t, .65, 1.1), yaw: Math.round(last.yaw / 360) * 360 });
  const toes = off.leftToes, ankle = off.hips.y + off.leftUpperLeg.y + off.leftLowerLeg.y + off.leftFoot.y;
  const plans = plan(stances, { x: off.leftUpperLeg.x + off.leftLowerLeg.x + off.leftFoot.x + toes.x, z: off.leftUpperLeg.z + off.leftLowerLeg.z + off.leftFoot.z + toes.z });

  // Every change gets the time that a body needs for it. The rest of the move keeps its beat.
  const rhythmic = stances.length >= 7;
  const scale = rhythmic ? .50 : (spec.tempo === 'slow' ? .80 : .74);
  const stepScale = rhythmic ? (spec.tempo === 'quick' ? .46 : .58) : 1.0;
  const schedule = () => {
    const times = [0];
    for (let i = 1; i < stances.length; i++) {
      const a = stances[i - 1], b = stances[i], { steps, spin, hop } = plans[i];
      let need = rhythmic ? .22 : .3;
      for (const name of SHAPE) need = Math.max(need, far(a[name].spot ?? a[name], b[name].spot ?? b[name]) > .001 ? scale * LONG[name](far(a[name].spot ?? a[name], b[name].spot ?? b[name])) : 0);
      need = Math.max(need, a.low !== b.low ? scale * LONG.y(Math.abs(a.low - b.low)) : 0, a.yaw !== b.yaw && !spin ? scale * LONG.tn(Math.abs(a.yaw - b.yaw)) : 0, a.weight !== b.weight ? .32 + .32 * Math.abs(a.weight - b.weight) : 0);
      let feet = steps.reduce((sum, step) => sum + pace(step), 0) * stepScale + (spin ? SHIFT + 1.2 + Math.abs(spin.by) / 280 : 0);
      if (b.jump) feet = Math.max(feet, (hop?.length ? .46 : .85) / tempo);
      if (a.jump && !hop?.length) feet += .24;
      // Only enforce leg-lift and weight-shift floors when a leg actually switches floor state.
      const swap = a.up !== b.up;
      if (a.up && swap) feet += LIFT;
      if (b.up && swap) feet += SHIFT + LIFT + (a.up ? .18 : 0);
      times.push(times[i - 1] + Math.max(b.t - a.t, Math.max(need, feet) * tempo));
    }
    return times;
  };
  let times = schedule();
  // She does not keep anyone waiting: a long move loses some of its laziness.
  if (times.at(-1) > LONGEST && tempo > .78) { tempo = Math.max(.78, tempo * LONGEST / times.at(-1)); times = schedule(); }
  // Brief settle before fade-out without padding dead stillness onto the end of every clip.
  const home = times.at(-1), duration = home + (plans.at(-1).steps.length ? .85 : .65), count = Math.ceil(duration * FPS) + 1;
  const when = t => { let k = 1; while (k < stances.length - 1 && stances[k].t < t) k++; return times[k - 1] + clamp((t - stances[k - 1].t) / (stances[k].t - stances[k - 1].t), 0, 1) * (times[k] - times[k - 1]); };
  const steps = walk(stances, plans, times, count, tempo * stepScale);

  // The hips arrive first, then chest and head, and the hands last, one after the other.
  const late = { y: -.06, sway: -.06, to: -.02, hd: .05, lh: 0, rh: .07 };
  const moves = (name, get, long) => stances.slice(1).flatMap((s, k) => {
    const from = get(stances[k]), to = get(s);
    if (from === to) return [];
    const b = times[k + 1] + (late[name] ?? 0), time = Math.max(.3, Math.min(long(k) * tempo, times[k + 1] - times[k] + (k ? .12 : 0)));
    return [{ from, to, a: Math.max(0, b - time), b }];
  });
  const c = {};
  const quickBoost = spec.tempo === 'quick' ? 1.14 : (rhythmic ? 1.10 : 1.0);
  const line = (key, name, get, long, hz, damping) => { const raw = run(get(rest), moves(name, get, long), count); c[key] = hz ? follow(raw, hz * quickBoost, damping) : raw; };
  for (const [name, hz, damping] of [['to', 2.35, .82], ['hd', 2.55, .80]]) NONE[name].forEach((_, i) =>
    line(name + i, name, s => s[name][i], k => LONG[name](far(stances[k][name], stances[k + 1][name])), hz, damping));
  line('low', 'y', s => s.low, k => LONG.y(Math.abs(stances[k].low - stances[k + 1].low)), 2.75, .88);
  line('push', 'y', s => s.push, () => .65, 2.7, .86);
  line('sway', 'sway', s => s.sway, () => .68, 2.7, .84);
  c.high = follow(run(0, stances.slice(1).flatMap((s, k) => s.high === stances[k].high ? [] : [{ from: stances[k].high, to: s.high, ...(s.high ? { a: times[k + 1] - LIFT, b: times[k + 1] } : { a: times[k], b: times[k] + LIFT }) }]), count), 3.1 * quickBoost, .92);
  c.pop = follow(run(0, stances.slice(1).flatMap((s, k) => { const v = x => x.up && !x.high ? 1 : 0, a = v(stances[k]), b = v(s); return a === b ? [] : [b ? { from: a, to: b, a: times[k + 1] - LIFT, b: times[k + 1] } : { from: a, to: b, a: times[k], b: times[k] + .36 }]; }), count), 3.0 * quickBoost, .92);
  c.kick = follow(run(0, stances.slice(1).flatMap((s, k) => { const v = x => x.up && LEGS[x[x.up]]?.kick ? 1 : 0, a = v(stances[k]), b = v(s); return a === b ? [] : [b ? { from: a, to: b, a: times[k + 1] - LIFT, b: times[k + 1] } : { from: a, to: b, a: times[k], b: times[k] + .36 }]; }), count), 3.0 * quickBoost, .92);
  c.yaw = follow(run(0, stances.slice(1).flatMap((s, k) => {
    if (s.yaw === stances[k].yaw) return [];
    const [a, b] = steps.turns[k + 1] ?? [Math.max(times[k], times[k + 1] - LONG.tn(Math.abs(s.yaw - stances[k].yaw)) * tempo), times[k + 1]];
    return [{ from: stances[k].yaw, to: s.yaw, a, b }];
  }), count), 2.65 * quickBoost, .96);
  const hasHops = plans.some(p => p.hop?.length);
  const armHz = hasHops ? 3.2 : 2.75;
  for (const name of ['lh', 'rh']) {
    const long = k => LONG[name](far(stances[k][name].spot, stances[k + 1][name].spot));
    for (let i = 0; i < 7; i++) line(name + i, name, s => s[name].spot[i], long, armHz, .86);
    for (const part of ['hips', 'head']) line(name + part, name, s => s[name].with === part ? 1 : 0, long);
    // Hands travel in arcs: outward and a little forward, and wide around the hip on the way to her back.
    c[name + 'arc'] = new Float64Array(count); c[name + 'round'] = new Float64Array(count); c[name + 'lift'] = new Float64Array(count);
    moves(name, s => stances.indexOf(s), long).forEach(({ from, to, a, b }) => {
      const p = stances[from][name].spot, q = stances[to][name].spot, d = far(p, q), behind = (p[2] < -.05) !== (q[2] < -.05) && Math.min(p[1], q[1]) < shoulder.y - .1;
      const freeArc = (!stances[from][name].with || stances[from][name].with === 'chest') && (!stances[to][name].with || stances[to][name].with === 'chest');
      if (d < .02) return;
      for (let f = Math.floor(a * FPS); f < Math.min(count, b * FPS); f++) {
        const u = bump((f / FPS - a) / (b - a));
        c[name + 'arc'][f] += .15 * d * u;
        if (behind) c[name + 'round'][f] += .13 * u;
        if (freeArc) c[name + 'lift'][f] += .07 * d * u;
      }
    });
  }
  const swayChanges = stances.slice(1).filter((s, k) => Math.abs(s.sway - stances[k].sway) >= 8).length, grooveAmp = swayChanges >= 2 ? 2.8 : 1.4;

  // Jumps: down, off the floor for as long as gravity takes, and down again to catch herself.
  const jumps = stances.flatMap((s, i) => s.jump ? [{ t: times[i], h: s.jump, half: Math.sqrt(2 * s.jump / 9.81) * 1.12 }] : []);
  const waves = Object.fromEntries(['lh', 'rh'].map(name => [name, stances.flatMap((s, i) => ['wave', 'wag', 'beckon', 'hair'].includes(s[name].word) && stances[i - 1][name].word !== s[name].word
    ? [{ kind: s[name].word, a: times[i] - .15, b: times[stances.findIndex((n, k) => k > i && n[name].word !== s[name].word)] - .5 }] : [])]));

  const out = {}, hips = [], body = [], add = (bone, t, q) => (out[bone] ??= []).push({ t, q });
  const turn = (x, y, z) => new Quaternion().setFromEuler(new Euler(rad(x), rad(y), rad(z), 'YXZ'));
  const FORE = V(0, 0, 1), BACK = V(0, 0, -1), past = { left: [], right: [] }, root = V(), mass = V();
  // Shoes with a heel already stand steep, so less is left to go up on the toes.
  const steep = radToDeg(Math.atan2(-toes.y, Math.max(.01, toes.z))), most = clamp(86 - steep, 24, 42);
  const at = {}, spine = ['spine', 'chest', 'upperChest'];
  for (let f = 0; f < count; f++) {
    const t = Math.min(f / FPS, duration), get = (name, i = '') => c[name + i][f], back = (name, seconds) => c[name][Math.max(0, f - Math.round(seconds * FPS))];
    const edge = smoothstep(t, 0, .5) * smoothstep(duration - t, .1, .7);
    // Nobody stands still: breath and a slow drift keep a held pose alive.
    const breath = Math.sin(t * 1.7) * edge * 1.45, drift = Math.sin(t * 1.05 + 1) * edge * 1.35;
    let air = 0, dip = 0, tuck = 0;
    for (const j of jumps) {
      const u = (t - j.t) / j.half;
      if (Math.abs(u) < 1) { air = j.h * (1 - u * u); tuck = smoothstep(1 - Math.abs(u), 0, .5); }
      dip += .1 * (bump(clamp((t - j.t + j.half + .5) / .62, 0, 1)) + .9 * bump(clamp((t - j.t - j.half + .06) / .62, 0, 1)));
    }

    const sway = get('sway'), push = get('push');
    const facing = get('yaw'), yaw = turn(0, facing, 0), roll = clamp(sway * 1.15, -15, 15) + .65 * drift;
    const [bend, twist, tilt] = [get('to', 0), get('to', 1), -get('to', 2)];
    const pelvisYaw = clamp(-sway * .4, -6, 6) + grooveAmp * Math.cos(t * 2.1) * edge;
    const pelvisPitch = clamp(-push * 1.15 + get('low') * 28, -26, 30);
    const pelvis = yaw.clone().multiply(turn(bend * .16 + pelvisPitch + dip * 60, pelvisYaw, roll));
    // Chest and head come round a little after the hips.
    const drag = clamp((back('yaw', .1) - facing) * .5, -16, 16), look = clamp((back('yaw', .2) - facing) * .6, -34, 34) - drag;
    // The ribs answer the hips, keeping contrapposto S-curve clear while pelvic pitch/yaw flow upward.
    const parts = [[.36, .5], [.33, .32], [.31, .18]], turns = {};
    spine.forEach((bone, i) => {
      const [part, counter] = parts[i];
      turns[bone] = turn(bend * part * .9 - pelvisPitch * part * .78 - (i === 1 ? 1 * breath : 0) + dip * 40 * part, (twist + drag) * part - pelvisYaw * part * .75, tilt * part - roll * 1.55 * counter);
    });
    const nod = [get('hd', 0) - .35 * bend - dip * 60 + .5 * breath, get('hd', 1) + look + 1.2 * drift, -get('hd', 2) + roll * .45];
    turns.neck = turn(...nod.map(n => n * .4)); turns.head = turn(...nod.map(n => n * .6));

    // Her upper body, seen from her hips.
    at.hips = V();
    let q = pelvis;
    const face = {};
    let from = at.hips;
    for (const bone of [...spine, 'neck', 'head']) { at[bone] = from.clone().add(off[bone].clone().applyQuaternion(q)); q = q.clone().multiply(turns[bone]); face[bone] = q; from = at[bone]; add(bone, t, turns[bone]); }
    const chest = face.upperChest, un = chest.clone().invert();

    // Both arms are worked out as the left one and mirrored for the right.
    for (const [side, sign, name] of [['left', 1, 'lh'], ['right', -1, 'rh']]) {
      const goal = V(get(name, 0), get(name, 1), get(name, 2)), wide = shoulder.x + .035, deep = .125;
      const wave = waves[name].find(w => t > w.a && t < w.b), amount = wave ? smoothstep(t, wave.a, wave.a + .4) * smoothstep(wave.b - t, 0, .35) : 0, beat = wave ? (t - wave.a) * 2 * Math.PI : 0;
      if (wave?.kind === 'wave') goal.x += .07 * Math.sin(beat * 1.45) * amount;
      if (wave?.kind === 'wag') goal.x += .045 * Math.sin(beat * 1.3) * amount;
      if (wave?.kind === 'hair') goal.add(V(.014 * Math.sin(beat * .8), .016 * Math.cos(beat * .8), 0).multiplyScalar(amount));
      goal.x += get(name, 'arc') * .8 + get(name, 'round'); goal.y += get(name, 'lift'); goal.z += get(name, 'arc') * .7;
      goal.y += .004 * breath; goal.z += .003 * drift;
      // A fast turn pulls the arms in.
      goal.x -= Math.max(0, goal.x - .16) * .4 * smoothstep(Math.abs(c.yaw[Math.min(count - 1, f + 3)] - c.yaw[Math.max(0, f - 3)]) * FPS / 6, 90, 230);
      // Hands go round her body, not through it.
      if (goal.y < shoulder.y + .03) {
        const inside = Math.hypot(goal.x / wide, goal.z / deep);
        if (inside < 1) goal.z += (goal.z < -.04 ? -1 : 1) * (Math.sqrt(1 - Math.min(1, (goal.x / wide) ** 2)) * deep - Math.abs(goal.z)) * smoothstep(1 - inside, 0, .3);
      }
      // A hand on her hip or cheek stays there while she moves.
      const flip = V(sign, 1, 1), hand = goal.clone();
      const seen = (place, turned, zero) => goal.clone().sub(zero).multiply(flip).applyQuaternion(turned).add(place).sub(at.upperChest).applyQuaternion(un).multiply(flip).sub(goal);
      hand.addScaledVector(seen(at.hips, pelvis, chestTop.clone().negate()), clamp(get(name, 'hips'), 0, 1));
      hand.addScaledVector(seen(at.head, face.head, head), clamp(get(name, 'head'), 0, 1));

      const high = (hand.y - shoulder.y) / (armA + armB);
      const swagger = rhythmic && swayChanges >= 2 ? clamp(sign * sway * .22, -3.5, 3.5) * edge : 0;
      const shrugged = turn(0, swagger * .6, clamp(high * 22 + swagger, -3, 17) + 1.2 * breath);
      const joint = off.leftShoulder.clone().add(off.leftUpperArm.clone().applyQuaternion(shrugged));
      // Elbows hang down and back, and point outward when the hand is high or on the hip.
      const outward = V(1, -.35, -.35), hanging = V(.35, -.6, -1), low = smoothstep(-high, .55, .95);
      const [a, b, pole] = reach(joint, hand, armA, armB, outward.lerp(V(.45, -1, -.1), clamp(get(name, 4), 0, 1)).lerp(hanging, low));
      const upper = aim(off.leftLowerArm, BACK, a, pole), lower = aim(off.leftHand, BACK, b, pole);
      const palm = new Quaternion().setFromAxisAngle(V(1, 0, 0), rad(get(name, 3)));
      const lowerPalm = lower.clone().multiply(new Quaternion().slerp(palm, .5));
      const both = r => sign > 0 ? r : new Quaternion(r.x, -r.y, -r.z, r.w);
      add(`${side}Shoulder`, t, both(shrugged));
      add(`${side}UpperArm`, t, both(shrugged.clone().invert().multiply(upper)));
      add(`${side}LowerArm`, t, both(upper.clone().invert().multiply(lowerPalm)));
      // A loose wrist: the hand trails a little behind the arm.
      past[side].push(lowerPalm.clone());
      const trail = lowerPalm.clone().invert().multiply(past[side][Math.max(0, f - 6)]);
      const curl = get(name, 5) + (wave?.kind === 'beckon' ? 14 * Math.max(0, Math.sin(beat * .9)) * amount : wave?.kind === 'hair' ? 10 * Math.sin(beat * 1.2) * amount : 0);
      const wristTilt = get(name, 6) + (wave?.kind === 'wave' ? 16 * Math.sin(beat * 1.45 - .55) * amount : wave?.kind === 'wag' ? 14 * Math.sin(beat * 1.3 - .35) * amount : wave?.kind === 'hair' ? 11 * Math.cos(beat * 1.2) * amount : 0);
      add(`${side}Hand`, t, both(new Quaternion().setFromEuler(new Euler(0, rad(wristTilt), -rad(curl), 'YZX')).multiply(new Quaternion().slerp(palm, .5)).multiply(new Quaternion().slerp(trail, .55))));
      const elbow = joint.clone().addScaledVector(a, armA), wrist = elbow.clone().addScaledVector(b, armB);
      for (const [bone, p] of [['UpperArm', joint], ['LowerArm', elbow], ['Hand', wrist]]) at[side + bone] = p.multiply(flip).applyQuaternion(chest).add(at.upperChest);
    }

    // Where the feet are.
    const weightVel = Math.abs(steps.weight[Math.min(count - 1, f + 4)] - steps.weight[Math.max(0, f - 4)]) * (FPS / 8);
    const transferDip = Math.min(.022, weightVel * .014) * edge;
    const legs = ['left', 'right'].map(side => {
      const sign = side === 'left' ? 1 : -1, s = foot(steps, side, f, t, facing), heel = Math.max(s.heel, air ? tuck : 0) * most;
      const toeLift = (s.toeUp ?? 0) * 24;
      const shin = turn(0, s.yaw, 0).multiply(turn(heel - toeLift, 0, 0));
      const joint = off[`${side}Toes`], sole = V(s.x, ankle + joint.y + s.high + air + .03 * tuck + Math.sin(rad(toeLift)) * Math.max(.08, toes.z), s.z);
      const place = sole.clone().sub(joint.clone().applyQuaternion(shin));
      return { side, sign, ...s, turned: shin, place, bent: heel, toeLift, hip: off[`${side}UpperLeg`].clone().applyQuaternion(pelvis), ahead: V(0, 0, 1).applyQuaternion(turn(0, (s.yaw - facing) * .72 + facing - sign * 30 * s.knee, 0)) };
    });
    const hipFlex = Math.min(.028, .016 * Math.hypot(get('sway'), get('push')) / 12) * edge;
    body.push({ t, yaw, pelvis, legs, air, tuck, down: get('low') + dip + transferDip + hipFlex, high: get('high'), pop: get('pop'), kick: get('kick'), share: steps.weight[f] + .012 * drift, at: { ...at, hips: at.hips.clone() } });
  }

  // What has to carry her: the whole shoe, or only its front from before the heel leaves until after it lands.
  const fore = [0, 1].map(i => cover(body.map(b => smoothstep(b.legs[i].heel, 0, .12)), .13));
  const path = body.map(({ legs, share }, f) => {
    const zPush = clamp(c.push[f] * .0055, -.010, .090);
    const [l, r] = legs.map((l, i) => V(0, 0, toes.z * -.35 + zPush + (toes.z * .35 + .022 - Math.max(0, zPush * .5)) * fore[i][f]).applyQuaternion(turn(0, l.yaw, 0)).add(V(l.x, 0, l.z)));
    // On one leg her weight stays at the inner side of that foot, which is the shorter way.
    const margin = Math.min(.5, .022 / l.distanceTo(r));
    return r.lerp(l, clamp(share, margin, 1 - margin));
  });
  const goals = ['x', 'z'].map(axis => soften(path.map(p => p[axis]), .07));
  /** Puts her weight over the feet in frame f. Returns how high her hips can be there, or keeps them at `y`. */
  const stand = (f, y = null) => {
    const { yaw, legs, air, at, high, pop, kick = 0 } = body[f];
    const popOnly = Math.max(0, pop - kick);
    let top = 0;
    for (let round = 0; round < 5; round++) {
      if (y === null) {
        // Her hips go as high as the legs reach.
        let sum = 0;
        top = 0;
        for (const l of legs) {
          const flat = Math.hypot(l.place.x - root.x - l.hip.x, l.place.z - root.z - l.hip.z), long = leg * .978;
          const reached = l.place.y - air - l.hip.y + Math.sqrt(Math.max(.01, long * long - flat * flat)), w = Math.exp(-reached / .006) * (1 - l.up) + 1e-12 * Math.exp(-reached / .006);
          top += w * reached; sum += w;
        }
        top /= sum;
      }
      root.y = (y ?? top) + air - body[f].down - .012;
      for (const l of legs) {
        const start = l.hip.clone().add(root), ahead = V(0, 0, 1).applyQuaternion(yaw), low = V(0, -1, 0);
        // A knee that comes up in front, a foot that kicks back, or a playful forward kick.
        const k = rad(high), thigh = low.clone().multiplyScalar(Math.cos(k)).addScaledVector(ahead, Math.sin(k) - .1 * popOnly + .62 * kick).normalize();
        const calf = low.clone().multiplyScalar(1 - .85 * popOnly - .42 * kick).addScaledVector(ahead, -.12 - .3 * Math.sin(k) - .95 * popOnly + .75 * kick).normalize();
        const hang = start.clone().addScaledVector(thigh, legA).addScaledVector(calf, legB);
        if (l.up > 0) hang.y = Math.max(hang.y, l.place.y + .22);
        const footTarget = l.place.clone().lerp(hang, l.up);
        [l.a, l.b, l.pole] = reach(start, footTarget, legA, legB, l.ahead);
        at[`${l.side}UpperLeg`] = l.hip; at[`${l.side}LowerLeg`] = l.hip.clone().addScaledVector(l.a, legA);
        at[`${l.side}Foot`] = at[`${l.side}LowerLeg`].clone().addScaledVector(l.b, legB);
      }
      centre(at, mass).add(root);
      root.x += goals[0][f] - mass.x; root.z += goals[1][f] - mass.z;
      const oldY = root.y;
      for (const l of legs) {
        if (l.up < .05 && l.off < .05) {
          const flat = Math.hypot(l.place.x - root.x - l.hip.x, l.place.z - root.z - l.hip.z), maxReach = leg * .980;
          if (flat < maxReach) root.y = Math.min(root.y, l.place.y - l.hip.y + Math.sqrt(maxReach * maxReach - flat * flat));
        }
      }
      if (oldY - root.y > .0005) {
        for (const l of legs) {
          const start = l.hip.clone().add(root), ahead = V(0, 0, 1).applyQuaternion(yaw), low = V(0, -1, 0);
          const k = rad(high), thigh = low.clone().multiplyScalar(Math.cos(k)).addScaledVector(ahead, Math.sin(k) - .1 * popOnly + .62 * kick).normalize();
          const calf = low.clone().multiplyScalar(1 - .85 * popOnly - .42 * kick).addScaledVector(ahead, -.12 - .3 * Math.sin(k) - .95 * popOnly + .75 * kick).normalize();
          const hang = start.clone().addScaledVector(thigh, legA).addScaledVector(calf, legB);
          if (l.up > 0) hang.y = Math.max(hang.y, l.place.y + .22);
          const footTarget = l.place.clone().lerp(hang, l.up);
          [l.a, l.b, l.pole] = reach(start, footTarget, legA, legB, l.ahead);
          at[`${l.side}UpperLeg`] = l.hip; at[`${l.side}LowerLeg`] = l.hip.clone().addScaledVector(l.a, legA);
          at[`${l.side}Foot`] = at[`${l.side}LowerLeg`].clone().addScaledVector(l.b, legB);
        }
      }
    }
    return top;
  };
  root.set(goals[0][0], 0, goals[1][0]);
  // Every frame first, so that her hips are already going down when a leg is about to need it.
  const heights = cover(body.map((_, f) => -stand(f)), .13).map(y => -y);
  root.set(goals[0][0], 0, goals[1][0]);
  body.forEach(({ t, pelvis, legs, tuck }, f) => {
    stand(f, heights[f]);
    hips.push({ t, p: [root.x, root.y - off.hips.y, root.z] });
    add('hips', t, pelvis);
    for (const l of legs) {
      const upper = aim(off[`${l.side}LowerLeg`], FORE, l.a, l.pole), lower = aim(off[`${l.side}Foot`], FORE, l.b, l.pole);
      add(`${l.side}UpperLeg`, t, pelvis.clone().invert().multiply(upper));
      add(`${l.side}LowerLeg`, t, upper.clone().invert().multiply(lower));
      const loose = lower.clone().multiply(turn(most * .8, 0, 0)), turned = l.turned.clone().slerp(loose, l.up);
      add(`${l.side}Foot`, t, lower.clone().invert().multiply(turned));
      add(`${l.side}Toes`, t, turn(-l.bent * (1 - l.up) * (1 - tuck) * (1 - .7 * l.off), 0, 0));
    }
  });

  const tracks = {}, e = new Euler();
  for (const bone in out) tracks[bone] = out[bone].map(({ t, q }) => { e.setFromQuaternion(q, 'XYZ'); return { t, r: [radToDeg(e.x), radToDeg(e.y), radToDeg(e.z)] }; });
  fingers(spec, tracks, when, duration, waves);
  const heads = moves('hd', s => stances.indexOf(s), k => LONG.hd(far(stances[k].hd, stances[k + 1].hd))).map(({ from, to, a }) =>
    ({ a, x: stances[to].hd[1] - stances[from].hd[1] + clamp(stances[to].yaw - stances[from].yaw, -40, 40), y: stances[to].hd[0] - stances[from].hd[0] }));
  // Her face is not part of the file: the stage mixes it with her mood and her words.
  return { name: spec.name, duration, loop: false, tracks, hips, looks: looks(spec.poses, when, home, heads, Object.keys(spec.expressions ?? {})[0]) };
}

/** The fingers and thumbs follow the poses, and close by themselves where a place needs it. */
function fingers(spec, tracks, when, duration, waves) {
  const sampleCount = Math.ceil(duration * 30);
  for (const [hand, name, side, sign] of [['lh', 'lf', 'left', 1], ['rh', 'rf', 'right', -1]]) {
    const shapes = [[0, 'relaxed', false]];
    for (const pose of spec.poses) {
      const grip = GRIP[pose[hand]];
      if (name in pose) shapes.push([when(pose.t), pose[name], false]);
      else if (hand in pose && (grip || shapes.at(-1)[2])) shapes.push([when(pose.t), grip ?? 'relaxed', !!grip]);
    }
    shapes.push([duration - .75, 'relaxed', false]);
    const call = waves[hand].find(w => w.kind === 'beckon');
    const waveAct = waves[hand].find(w => w.kind === 'wave');
    const hairAct = waves[hand].find(w => w.kind === 'hair');
    const sideLag = side === 'right' ? .8 : 0;
    ['Index', 'Middle', 'Ring', 'Little'].forEach((finger, i) => {
      const bends = shapes.map(([, shape]) => (HANDS[shape] ?? HANDS.relaxed)[i]);
      const splays = shapes.map(([, shape]) => (SPLAY[shape] ?? SPLAY.relaxed)[i]);
      const rawBend = run(bends[0], shapes.slice(1).map(([t], k) => ({ from: bends[k], to: bends[k + 1], a: t - .4 + i * .03, b: t + i * .03 })), sampleCount * 2 + 1);
      const rawSplay = run(splays[0], shapes.slice(1).map(([t], k) => ({ from: splays[k], to: splays[k + 1], a: t - .4 + i * .025, b: t + i * .025 })), sampleCount * 2 + 1);
      const list = Array.from({ length: sampleCount + 1 }, (_, k) => {
        const t = Math.min(duration, k / 30);
        const edge = smoothstep(t, 0, .45) * smoothstep(duration - t, .15, .75);
        let bend = rawBend[k * 2] + 1.8 * Math.sin(t * 1.7 - i * .35 - sideLag) * edge;
        let splay = rawSplay[k * 2];
        // Come here: the first finger curls again and again, the others stay closed.
        if (call) {
          const w = ease((t - call.a) / .4) * ease((call.b + .4 - t) / .4);
          bend += ((i ? 78 : 12 + 62 * (.5 - .5 * Math.cos((t - call.a) * 2 * Math.PI * .9))) - bend) * w;
        }
        if (waveAct) {
          const w = smoothstep(t, waveAct.a, waveAct.a + .4) * smoothstep(waveAct.b - t, 0, .35);
          const beat = (t - waveAct.a) * 2 * Math.PI * 1.45;
          bend += 4 * (1 - Math.cos(beat - i * .35)) * w;
          splay += (1.5 - i) * 1.2 * Math.sin(beat) * w;
        }
        if (hairAct && i < 2) {
          const w = smoothstep(t, hairAct.a, hairAct.a + .4) * smoothstep(hairAct.b - t, 0, .35);
          bend += (i === 0 ? 1 : -1) * 9 * Math.sin((t - hairAct.a) * 2 * Math.PI * 1.2) * w;
        }
        return { t, bend, splay };
      });
      tracks[`${side}${finger}Proximal`] = list.map(({ t, bend, splay }) => ({ t, r: [0, sign * splay, -sign * bend] }));
      tracks[`${side}${finger}Intermediate`] = list.map(({ t, bend }) => ({ t, r: [0, 0, -sign * Math.min(96, bend * 1.08)] }));
      tracks[`${side}${finger}Distal`] = list.map(({ t, bend }) => ({ t, r: [0, 0, -sign * bend * .68] }));
    });
    // All 3 thumb joints follow the hand shape with subtle opposition life.
    ['Metacarpal', 'Proximal', 'Distal'].forEach((part, j) => {
      const curves = [0, 1, 2].map(axis => {
        const vals = shapes.map(([, shape]) => (THUMBS[shape] ?? THUMBS.relaxed)[j][axis]);
        return run(vals[0], shapes.slice(1).map(([t], k) => ({ from: vals[k], to: vals[k + 1], a: t - .42 + j * .03, b: t + j * .03 })), sampleCount * 2 + 1);
      });
      tracks[`${side}Thumb${part}`] = Array.from({ length: sampleCount + 1 }, (_, k) => {
        const t = Math.min(duration, k / 30);
        const edge = smoothstep(t, 0, .45) * smoothstep(duration - t, .15, .75);
        let x = curves[0][k * 2], y = curves[1][k * 2], z = curves[2][k * 2];
        const breathWave = 1.4 * Math.sin(t * 1.7 - sideLag) * edge;
        y += breathWave;
        if (hairAct) {
          const w = smoothstep(t, hairAct.a, hairAct.a + .4) * smoothstep(hairAct.b - t, 0, .35);
          const beat = (t - hairAct.a) * 2 * Math.PI * 1.2;
          x += 4 * Math.sin(beat) * w;
          y += 5 * Math.cos(beat) * w;
        }
        return { t, r: [x, sign * y, sign * z] };
      });
    });
  }
}
