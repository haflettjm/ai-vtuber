// Where her feet stand, when she steps, and which foot carries her.
import { MathUtils } from 'three';
import { bump, ease, hold, run } from './timing.js';

const { degToRad: rad, clamp } = MathUtils;
/** What a leg can do. out, ahead: where the foot stands, in metres from its own spot; yaw: toes outward in
 * degrees; heel: how far it is lifted, 0 to 1; knee: how far it turns in; free: the other leg carries her. */
export const LEGS = {
  flat: { out: .012, ahead: 0, yaw: 5, heel: 0, knee: 0 },
  toe: { out: .012, ahead: 0, yaw: 16, heel: .85, knee: .1, free: true },
  in: { out: .012, ahead: 0, yaw: -22, heel: .9, knee: 1, free: true },
  cross: { out: -.135, ahead: .1, yaw: 8, heel: .9, knee: .25, free: true },
  front: { out: .005, ahead: .17, yaw: 6, heel: 0, knee: 0 },
  behind: { out: .01, ahead: -.15, yaw: 12, heel: .8, knee: 0 },
  side: { out: .1, ahead: 0, yaw: 12, heel: 0, knee: 0 },
  tap: { out: .012, ahead: 0, yaw: 12, heel: .15, knee: .1, free: true },
  pop: { out: .012, ahead: 0, yaw: 0, heel: 0, knee: .3, free: true, up: true },
  tip: { out: .004, ahead: 0, yaw: 4, heel: 1, knee: 0 },
  wide: { out: .125, ahead: .01, yaw: 11, heel: 0, knee: -.12 },
  heel: { out: .015, ahead: .15, yaw: 10, heel: 0, toeUp: .48, knee: 0, free: true },
  curtsy: { out: -.11, ahead: -.14, yaw: 14, heel: .88, knee: .35, free: true },
  kick: { out: .015, ahead: .18, yaw: 4, heel: 0, knee: 0, free: true, up: true, kick: true },
};
/** Seconds that a step takes when nobody is in a hurry, with the time to bring her weight over from the other foot. */
export const pace = step => .66 + 1.7 * Math.hypot(step.to.x - step.from.x, step.to.z - step.from.z) + 2 * Math.max(0, (step.apart ?? 0) - .26);
export const SPIN = 270;
/** Seconds to lift a leg, and to bring her weight from one foot to the other. */
export const LIFT = .48, SHIFT = .32;
const SIDES = { left: 1, right: -1 };
const other = side => side === 'left' ? 'right' : 'left';

/** The spot of a foot for one stance: { x, z, yaw }. `rest` is where the left foot stands by itself. */
function spot(side, leg, base, rest) {
  const { out, ahead, yaw } = LEGS[leg], x = SIDES[side] * (rest.x + out), z = rest.z + ahead, c = Math.cos(rad(base.yaw)), s = Math.sin(rad(base.yaw));
  return { x: base.x + x * c + z * s, z: base.z - x * s + z * c, yaw: base.yaw + SIDES[side] * yaw };
}
// The front of the foot stays: she turns on it without a step.
const same = (a, b) => Math.hypot(a.x - b.x, a.z - b.z) < .02 && Math.abs(a.yaw - b.yaw) < 24;

/**
 * The steps between stances. A stance is { yaw, x, z, left, right, weight, up }: which way she faces, her place
 * on the floor, what each leg does, how much of her the left leg carries (0 to 1), and which leg is in the air.
 */
export function plan(stances, rest) {
  const at = { left: spot('left', 'flat', stances[0], rest), right: spot('right', 'flat', stances[0], rest) };
  let facing = stances[0].yaw;
  return stances.map((s, i) => {
    if (!i) return { steps: [], spin: null, start: { ...at } };
    const before = stances[i - 1], turn = s.yaw - before.yaw;
    if (Math.abs(turn) >= SPIN) {
      // A full turn goes on the ball of one foot, with the other foot close to it.
      const on = LEGS[s.left].free ? 'right' : LEGS[s.right].free ? 'left' : turn > 0 ? 'left' : 'right';
      const full = Math.round(turn / 360) * 360 || Math.sign(turn) * 360;
      facing = s.yaw;
      at[on] = { ...at[on], yaw: at[on].yaw + full };
      const goal = spot(other(on), s[other(on)], { ...s, yaw: facing }, rest), steps = [], from = at[other(on)];
      at[other(on)] = goal;
      const own = spot(on, s[on], { ...s, yaw: facing }, rest);
      if (!same(at[on], own) && !LEGS[s[other(on)]].free) { steps.push({ side: on, from: at[on], to: own }); at[on] = own; }
      return { steps, spin: { on, by: full, yaw: before.yaw, from, to: goal } };
    }
    // Small turns come from the hips; the feet stay.
    if (Math.abs(s.yaw - facing) > 32 || (Math.abs(s.yaw % 360) < 1 && s.yaw !== facing)) facing = s.yaw;
    const base = { x: s.x, z: s.z, yaw: facing }, goal = { left: spot('left', s.left, base, rest), right: spot('right', s.right, base, rest) };
    const swing = goal.left.yaw - at.left.yaw;
    const todo = ['left', 'right'].filter(side => !same(at[side], goal[side]) && !(LEGS[s[side]].up && same(at[side], spot(side, 'flat', base, rest))));
    const pivots = ['left', 'right'].filter(side => !todo.includes(side) && same(at[side], goal[side]) && at[side].yaw !== goal[side].yaw).map(side => { const from = at[side]; at[side] = { ...from, yaw: goal[side].yaw }; return { side, from, to: at[side] }; });
    if (!todo.length) return { steps: [], spin: null, pivots };
    if (s.jump > 0 && !LEGS[s.left].free && !LEGS[s.right].free) {
      const hop = todo.map(side => {
        const from = at[side];
        at[side] = goal[side];
        return { side, from, to: goal[side] };
      });
      return { steps: [], spin: null, pivots, hop };
    }
    const free = ['left', 'right'].find(side => LEGS[s[side]].free);
    let order = todo;
    if (todo.length === 2) {
      const side = (s.x - before.x) * Math.cos(rad(before.yaw)) - (s.z - before.z) * Math.sin(rad(before.yaw));
      const first = Math.abs(swing) > 32 ? (swing > 0 ? 'left' : 'right') : Math.abs(side) > .03 ? (side > 0 ? 'left' : 'right') : before.weight > .5 ? 'right' : 'left';
      const count = Math.abs(swing) > 100 ? 3 : 2;
      // The leg that ends up free steps last, so she already stands on the other one.
      const last = free ?? (count % 2 ? first : other(first));
      order = Array.from({ length: count }, (_, k) => (count - 1 - k) % 2 ? other(last) : last);
    }
    const old = { x: before.x, z: before.z, yaw: at.left.yaw - LEGS[before.left].yaw };
    const steps = order.map((side, k) => {
      const done = order.indexOf(side, k + 1) < 0, half = { x: (old.x + base.x) / 2, z: (old.z + base.z) / 2, yaw: (old.yaw + base.yaw) / 2 };
      const to = done ? goal[side] : spot(side, 'flat', half, rest), from = at[side];
      const apart = Math.hypot(from.x - at[other(side)].x, from.z - at[other(side)].z);
      at[side] = to;
      return { side, from, to, apart };
    });
    return { steps, spin: null, pivots };
  });
}

/** Turns the plan into values per frame, now that the time of every pose is known. */
export function walk(stances, plans, times, count, tempo) {
  const pair = () => ({ left: [], right: [] }), start = plans[0].start, moves = pair(), heel = pair(), toeUp = pair(), knee = pair(), up = pair(), taps = pair();
  // `must` is when one leg alone carries her, `wish` is what the poses say about her weight.
  const spins = [], turns = [], must = [], wish = [];
  const alone = (side, a, b) => must.push({ a, b, w: side === 'left' ? .95 : .05 });
  stances.forEach((s, i) => {
    if (!i) return;
    const before = stances[i - 1], { steps, spin, pivots = [] } = plans[i], b = times[i], long = steps.reduce((sum, step) => sum + pace(step), 0) * tempo;
    let a = times[i - 1];
    for (const side of ['left', 'right']) {
      const was = LEGS[before[side]], is = LEGS[s[side]];
      if (before.up === side && s.up !== side) { up[side].push({ from: 1, to: 0, a, b: a + LIFT }); must.at(-1).b = a + LIFT - .06; a += LIFT - .06; }
      if (before.up !== side && s.up === side) { up[side].push({ from: 0, to: 1, a: b - LIFT, b }); alone(other(side), b - LIFT + .06, b); }
      const early = Math.min(b - .1, Math.max(times[i - 1], b - .65));
      if (was.heel !== is.heel) heel[side].push({ from: was.heel, to: is.heel, a: early, b });
      if ((was.toeUp ?? 0) !== (is.toeUp ?? 0)) toeUp[side].push({ from: was.toeUp ?? 0, to: is.toeUp ?? 0, a: early, b });
      if (was.knee !== is.knee) knee[side].push({ from: was.knee, to: is.knee, a: early, b: b + .05 });
      if (s[side] === 'tap') taps[side].push([b, times[i + 1] ?? b + 1]);
    }
    if (s.up && s.up === before.up) must.at(-1).b = b;
    if (spin) {
      spin.a = a + SHIFT; spin.b = b - Math.min(long, (b - a) / 3);
      alone(spin.on, spin.a + .02, spin.b - .05);
      heel[spin.on].push({ from: 0, to: 1, a: a + .1, b: spin.a + .15 }, { from: 0, to: -1, a: spin.b - .15, b: spin.b + .2 });
      spins.push(spin); turns[i] = [spin.a - .05, spin.b - .1];
      a = spin.b;
    }
    if (steps.length) {
      const fit = Math.min(1, (b - a) / long) * tempo;
      let from = b - long / tempo * fit;
      if (!spin) turns[i] = [from, b];
      for (const step of steps) {
        const to = from + pace(step) * fit, lift = from + (to - from) * .5;
        alone(other(step.side), lift + .03, to - .04);
        moves[step.side].push({ ...step, a: lift, b: to, far: Math.hypot(step.to.x - step.from.x, step.to.z - step.from.z) });
        from = to;
      }
    }
    if (plans[i].hop?.length) {
      const half = Math.sqrt(2 * Math.max(.06, s.jump) / 9.81) * 1.12;
      for (const h of plans[i].hop) {
        moves[h.side].push({ ...h, a: Math.max(a, b - half * .88), b: b + half * .88, stay: true });
      }
    }
    for (const p of pivots) moves[p.side].push({ ...p, a: Math.max(a, b - .7), b, stay: true });
    const nextHasStep = Boolean(plans[i + 1]?.steps?.length || plans[i + 1]?.spin || stances[i + 1]?.up);
    const leadOut = nextHasStep ? .85 * tempo : .22 * tempo;
    if (!s.up) wish.push({ a: b - .06, b: Math.max(b, (times[i + 1] ?? b + 1) - leadOut), w: s.weight, tight: !nextHasStep });
  });
  // She gets to where a pose wants her weight only if there is time between the steps.
  const rests = [{ a: 0, b: .05, w: stances[0].weight }];
  const pad = SHIFT;
  for (const p of wish) {
    const a = Math.max(p.a, ...must.filter(m => m.a < p.a + .25).map(m => m.b + pad)), b = Math.min(Math.max(a, p.b), ...must.filter(m => m.a >= p.a + .25).map(m => m.a - pad));
    if (b >= a && a > rests.at(-1).b + (p.tight ? .06 : .24)) rests.push({ a, b, w: p.w, tight: p.tight });
  }
  const knots = [];
  for (const { a, b, w, tight } of [...must, ...rests].sort((x, y) => x.a - y.a)) {
    const last = knots.at(-1);
    if (last) {
      const ramp = (.4 + .5 * Math.abs(w - last[1])) * tempo;
      const clampedRamp = tight ? Math.min(ramp, Math.max(.18, a - last[0])) : ramp;
      knots.push([Math.max(last[0], a - clampedRamp), last[1]]);
    }
    knots.push([Math.max(last?.[0] ?? 0, a), w], [Math.max(last?.[0] ?? 0, b), w]);
  }
  const track = {};
  for (const side of ['left', 'right']) {
    // The foot is up before it travels and has arrived before it is down.
    const line = key => run(start[side][key], moves[side].map(m => { const edge = m.stay ? 0 : (m.b - m.a) * .13; return { from: m.from[key], to: m.to[key], a: m.a + edge, b: m.b - edge }; }), count);
    track[side] = { x: line('x'), z: line('z'), yaw: line('yaw'), heel: run(0, heel[side], count), toeUp: run(0, toeUp[side], count), knee: run(0, knee[side], count), up: run(0, up[side], count), air: moves[side] };
  }
  return { ...track, taps, spins, turns, weight: hold(knots, count) };
}

/** One foot in frame f: { x, z, yaw, heel, knee, up, high, off }. `facing` is where her hips point, in degrees. */
export function foot(steps, side, f, t, facing) {
  const s = steps[side], out = { x: s.x[f], z: s.z[f], yaw: s.yaw[f], heel: clamp(s.heel[f], 0, 1), toeUp: clamp(s.toeUp[f], 0, 1), knee: s.knee[f], up: clamp(s.up[f], 0, 1), high: 0, off: 0 };
  for (const p of s.air) {
    const u = (t - p.a) / (p.b - p.a);
    if (u <= 0 || u >= 1 || p.stay) continue;
    out.high += (.028 + .125 * Math.min(p.far, .3)) * bump(u);
    // The heel leaves first and the toes land first.
    out.heel = clamp(out.heel + .75 * bump(clamp(u * 1.25 + .1, 0, 1)), 0, 1);
    out.off = Math.max(out.off, bump(u));
  }
  for (const p of steps.spins) {
    const turned = clamp((facing - p.yaw) / p.by, 0, 1);
    if (side === p.on) { out.yaw += p.by * turned; continue; }
    const u = (t - p.a) / (p.b - p.a);
    if (u <= 0) continue;
    if (u >= 1) { out.x += p.to.x - p.from.x; out.z += p.to.z - p.from.z; out.yaw += p.to.yaw - p.from.yaw; continue; }
    // The free foot stays close to the ankle and goes round with her.
    const on = foot(steps, p.on, f, t, facing), sign = SIDES[side], c = Math.cos(rad(facing)), n = Math.sin(rad(facing));
    const x = sign * .085, z = -.045, start = ease(u / .3), stop = ease((u - .7) / .3), go = start * (1 - stop);
    out.x = p.from.x * (1 - start) + p.to.x * stop + (on.x + x * c + z * n) * go;
    out.z = p.from.z * (1 - start) + p.to.z * stop + (on.z - x * n + z * c) * go;
    out.yaw = p.from.yaw + (p.to.yaw - p.from.yaw) * (turned + (1 - turned) * stop);
    out.high = .07 * ease(u / .25) * ease((1 - u) / .25); out.off = ease(u / .15) * ease((1 - u) / .15); out.heel = clamp(out.heel + .8 * out.off, 0, 1);
  }
  for (const [a, b] of steps.taps[side]) if (t > a && t < b) out.heel = clamp(out.heel + .75 * Math.max(0, Math.sin((t - a) * 2 * Math.PI * 1.25)) * ease((t - a) / .3) * ease((b - t) / .3), 0, 1);
  return out;
}
