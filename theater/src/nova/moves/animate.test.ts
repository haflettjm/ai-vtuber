import { describe, expect, it } from 'vitest';
import { Euler, MathUtils, Quaternion, Vector3 } from 'three';
// @ts-expect-error plain JavaScript
import { animate } from './animate.js';
// @ts-expect-error plain JavaScript
import { centre } from './balance.js';
// @ts-expect-error plain JavaScript
import { SKELETON } from './vrmaBuilder.js';

type Keys = { t: number; r: number[] }[];
type Move = { duration: number; tracks: Record<string, Keys>; hips: { t: number; p: number[] }[] };
type Body = Record<string, Vector3> & { turn: Record<string, Quaternion> };
const BODY = Object.keys(SKELETON).filter(b => !/Thumb|Index|Middle|Ring|Little/.test(b));
const q = (r: number[]) => new Quaternion().setFromEuler(new Euler(...(r.map(MathUtils.degToRad) as [number, number, number]), 'XYZ'));
/** Where her bones are in frame f. */
function body(m: Move, f: number) {
  const out = { turn: {} } as Body;
  for (const bone of BODY) {
    const [parent, offset] = (SKELETON as any)[bone], own = q(m.tracks[bone]?.[f].r ?? [0, 0, 0]);
    out[bone] = parent ? new Vector3(...offset).applyQuaternion(out.turn[parent]).add(out[parent]) : new Vector3(...offset).add(new Vector3(...m.hips[f].p));
    out.turn[bone] = parent ? out.turn[parent].clone().multiply(own) : own;
  }
  return out;
}
const make = (duration: number, ...poses: any[]) => animate({ duration, poses }) as Move;
const all = (m: Move) => m.hips.map((_, f) => body(m, f));
const at = (m: Move, t: number) => body(m, Math.min(m.hips.length - 1, Math.round(t * 60)));
const speeds = (list: Body[], bone: string) => list.slice(1).map((b, i) => b[bone].distanceTo(list[i][bone]) * 60);
/** The corners of the soles that touch the floor. */
const soles = (b: Body) => ['left', 'right'].flatMap(s => [[-.035, -.05], [.035, -.05], [-.035, .1], [.035, .1], [-.035, .16], [.035, .16]].map(([x, z]) =>
  z > .1 ? new Vector3(x, -.03, .06).applyQuaternion(b.turn[`${s}Toes`]).add(b[`${s}Toes`]) : new Vector3(x, -.08, z).applyQuaternion(b.turn[`${s}Foot`]).add(b[`${s}Foot`]))).filter(p => p.y < .012);
/** How far her centre of mass is outside the area of her feet, looked at from every side. */
function falling(b: Body) {
  const feet = soles(b), mass = centre(b);
  if (!feet.length) return NaN;
  return Math.max(...Array.from({ length: 48 }, (_, i) => { const x = Math.cos(i * Math.PI / 24), z = Math.sin(i * Math.PI / 24); return mass.x * x + mass.z * z - Math.max(...feet.map(p => p.x * x + p.z * z)); }));
}

const MOVES: Record<string, any[]> = {
  'sway and lean': [{ t: .8, hp: [9, 0, 0], to: [10, 0, 20], lh: 'up' }, { t: 1.6, hp: [-9, -15, 0], to: [0, 0, -25] }, { t: 3, to: [30, 0, 0], rh: 'front', lh: 'front' }],
  'one leg': [{ t: .8, rl: 'cross', to: [0, 0, 15] }, { t: 2, ll: 'in', hd: [5, 0, 15] }, { t: 3, ll: 'flat', rl: 'pop' }, { t: 4, lk: [60], rl: 'flat' }],
  steps: [{ t: 1, go: [20, 0] }, { t: 2, go: [0, 20], ll: 'toe' }, { t: 3, rl: 'side' }, { t: 4, rl: 'behind' }],
  turns: [{ t: 1, tn: [180], ll: 'toe' }, { t: 2, tn: [125], hd: 'back', lh: 'waist' }],
  spin: [{ t: .5, lh: 'out', rh: 'out' }, { t: 1, tn: [360] }, { t: 2, tn: [0], rl: 'in' }],
  toes: [{ t: 1, ll: 'tip', lh: 'up', rh: 'up' }, { t: 3, hp: [5, 0, 0] }],
};

describe('natural motion from key poses', () => {
  it('puts her hands where they were asked for', () => {
    const m = make(4, { t: 1, lh: 'waist', rh: 'chin' }, { t: 3, hd: [0, 0, 1] }), b = at(m, 2.2);
    expect(b.leftHand.x).toBeGreaterThan(.12); expect(b.leftHand.x).toBeLessThan(.26);
    expect(b.leftHand.y).toBeGreaterThan(.93); expect(b.leftHand.y).toBeLessThan(1.1);
    expect(b.leftLowerArm.x).toBeGreaterThan(b.leftHand.x + .05);
    expect(b.rightHand.distanceTo(b.head)).toBeLessThan(.26);
    expect(b.rightHand.x).toBeLessThan(0);
    expect(at(make(4, { t: 1, lh: 'up' }, { t: 3, hd: [5, 0, 0] }), 2.2).leftHand.y).toBeGreaterThan(1.65);
  });

  it('keeps a hand on her hip and a finger on her lips while she moves', () => {
    const list = all(make(5, { t: 1, lh: 'waist', rh: 'lips' }, { t: 2, hp: [9, 0, 0], hd: [10, 20, 15] }, { t: 3.5, hp: [-9, 0, 0], hd: [-5, -20, -15] })).slice(80, 200);
    for (const [hand, on] of [['leftHand', 'hips'], ['rightHand', 'head']]) {
      const far = list.map(b => b[hand].distanceTo(b[on]));
      expect(Math.max(...far) - Math.min(...far)).toBeLessThan(.04);
    }
  });

  it.each(Object.entries(MOVES))('keeps her weight over her feet: %s', (_, poses) => {
    for (const tempo of ['easy', 'quick', 'slow']) for (const b of all(animate({ duration: 5, tempo, poses }))) expect(falling(b)).toBeLessThan(.004);
  });

  it.each(Object.entries(MOVES))('is never hasty and never jerks: %s', (_, poses) => {
    const list = all(make(5, ...poses));
    for (const [bone, most] of [['leftHand', 2.4], ['rightHand', 2.4], ['head', 1.4], ['hips', 1.4]] as const) {
      const v = speeds(list, bone);
      expect(Math.max(...v)).toBeLessThan(most);
      expect(Math.max(...v.slice(1).map((x, i) => Math.abs(x - v[i])))).toBeLessThan(.3);
    }
  });

  it('gives a big change more time, and a quick move less', () => {
    const poses = [{ t: .2, lh: 'up' }, { t: .4, lh: 'rest' }, { t: .6, lh: 'up' }], [slow, easy, quick] = ['slow', 'easy', 'quick'].map(tempo => animate({ duration: 1.5, tempo, poses }).duration);
    expect(easy).toBeGreaterThan(3.5); expect(quick).toBeLessThan(easy * .9); expect(slow).toBeGreaterThan(easy * 1.05);
  });

  it('keeps both feet planted while the hips sway, bend and crouch', () => {
    const list = all(make(4, { t: .8, hp: [8, 0, 0], to: [10, 0, 12] }, { t: 1.8, hp: [-8, -15, 0] }, { t: 3, hp: [8, 0, 3] }));
    for (const foot of ['leftFoot', 'rightFoot']) expect(Math.max(...list.map(b => b[foot].distanceTo(list[0][foot])))).toBeLessThan(.012);
    expect(Math.min(...list.map(b => b.hips.y))).toBeLessThan(.8);
  });

  it('steps to a spot and back, one foot at a time', () => {
    const list = all(make(4, { t: 1.5, go: [20, 0] }, { t: 3, hd: [0, 10, 0] })), x = list.map(b => (b.leftFoot.x + b.rightFoot.x) / 2);
    expect(Math.max(...x)).toBeGreaterThan(.19); expect(Math.abs(x.at(-1)!)).toBeLessThan(.01);
    for (const b of list) expect(Math.min(b.leftFoot.y, b.rightFoot.y)).toBeLessThan(.1);
    // A foot travels only while it is off the floor.
    for (const foot of ['leftToes', 'rightToes']) list.slice(1).forEach((b, i) => { if (b[foot].y < .032) expect(b[foot].distanceTo(list[i][foot])).toBeLessThan(.004); });
  });

  it('goes up on her toes, crosses a leg, turns a knee in and kicks a foot up', () => {
    const flat = at(make(4, { t: 1, hd: [0, 0, 1] }), 2), hold = (pose: any) => at(make(4, { t: 1, ...pose }, { t: 3, hd: [0, 0, 1] }), 2.2);
    const toes = hold({ rl: 'tip' });
    expect(toes.leftFoot.y).toBeGreaterThan(flat.leftFoot.y + .03); expect(toes.hips.y).toBeGreaterThan(flat.hips.y + .03);
    expect(toes.leftToes.y).toBeCloseTo(flat.leftToes.y, 2);
    const cross = hold({ ll: 'cross' });
    expect(cross.leftToes.x).toBeLessThan(cross.rightToes.x + .06); expect(cross.leftToes.z).toBeGreaterThan(cross.rightToes.z + .06);
    const knee = hold({ rl: 'in' });
    expect(knee.rightLowerLeg.x).toBeGreaterThan(knee.rightFoot.x + .03);
    const pop = hold({ ll: 'pop' });
    expect(pop.leftFoot.y).toBeGreaterThan(.3); expect(pop.leftFoot.z).toBeLessThan(pop.leftLowerLeg.z - .2);
  });

  it('gives a standing pose a curve: shoulders lean against the hips', () => {
    const b = at(make(4, { t: 1, hp: [8, 0, 0], rl: 'toe' }, { t: 3, hd: [0, 0, 1] }), 2.2);
    expect(b.leftUpperLeg.y).toBeGreaterThan(b.rightUpperLeg.y + .015);
    expect(b.leftUpperArm.y).toBeLessThan(b.rightUpperArm.y - .015);
  });

  it('looks back over her shoulder, and does not bend over with her back to you', () => {
    const b = at(make(5, { t: 2.5, hd: 'back', to: [60, 0, 0], hp: [0, 0, -10] }, { t: 4, lh: 'waist' }), 4.2), ahead = (bone: string) => new Vector3(0, 0, 1).applyQuaternion(b.turn[bone]);
    expect(ahead('hips').z).toBeLessThan(-.2); expect(ahead('head').z).toBeGreaterThan(.6);
    expect(new Vector3(0, 1, 0).applyQuaternion(b.turn.upperChest).y).toBeGreaterThan(.93);
  });

  it('spins on one foot and ends facing the front', () => {
    const m = make(4, { t: .8, lh: 'out' }, { t: 2, tn: [360] }), list = all(m), ahead = new Vector3(0, 0, 1).applyQuaternion(list.at(-1)!.turn.hips);
    expect(ahead.z).toBeGreaterThan(.98);
    expect(Math.max(...list.map(b => b.leftToes.distanceTo(list[0].leftToes)))).toBeLessThan(.02);
    expect(Object.values(m.tracks).flat().every(k => k.r.every(Number.isFinite))).toBe(true);
  });

  it('jumps off the floor and lands on both feet', () => {
    const list = all(make(3, { t: 1, jump: [18] }, { t: 2, hd: [0, 0, 5] }));
    expect(Math.max(...list.map(b => Math.min(b.leftToes.y, b.rightToes.y)))).toBeGreaterThan(.15);
    expect(falling(list.at(-1)!)).toBeLessThan(0);
  });

  it('is back at ease when it ends, so nothing has to drop while it fades out', () => {
    const list = all(make(4, { t: 1, lh: 'up', rh: 'up', go: [20, 0], hp: [9, 0, 0] }, { t: 2, tn: [180], rl: 'cross' })), last = list.at(-1)!;
    for (const bone of ['leftHand', 'rightHand', 'head', 'leftFoot', 'rightFoot']) {
      for (const b of list.slice(-30)) expect(b[bone].distanceTo(last[bone])).toBeLessThan(.03);
      expect(Math.max(...speeds(list.slice(-30), bone))).toBeLessThan(.2);
    }
    expect(last.leftHand.y).toBeLessThan(.95);
  });

  it('makes a fist, waves, beckons and blows a kiss', () => {
    const m = make(4, { t: 1, rh: 'wave', lf: 'fist' }, { t: 3, rh: 'rest' }), turns = (v: number[]) => { const d = v.slice(1).map((a, i) => Math.sign(a - v[i])); return d.filter((a, i) => i && a !== d[i - 1]).length; };
    expect(Math.min(...m.tracks.leftIndexProximal.map(k => k.r[2]))).toBeLessThan(-80);
    expect(turns(all(m).slice(60, 150).map(b => b.rightHand.x))).toBeGreaterThan(2);
    const call = make(5, { t: 1, lh: 'beckon' }, { t: 4, hd: [0, 0, 5] }).tracks;
    expect(turns(call.leftIndexProximal.filter(k => k.t > 1.2 && k.t < 3.8).map(k => k.r[2]))).toBeGreaterThan(3);
    const kiss = all(make(4, { t: 1, rh: 'kiss' }, { t: 3, hd: [0, 0, 5] }));
    expect(kiss[65].rightHand.distanceTo(kiss[65].head)).toBeLessThan(.25);
    expect(kiss[125].rightHand.z).toBeGreaterThan(kiss[65].rightHand.z + .12);
  });

  it('closes her hands on the places that need it, and opens them again', () => {
    const move = make(3, { t: .6, lh: 'paws', rh: 'paws' }, { t: 1.8, lh: 'out' }), bend = (track: Keys, t: number) => Math.abs(track.filter(k => k.t <= t).at(-1)!.r[2]);
    expect(bend(move.tracks.leftIndexProximal, 1.2)).toBeGreaterThan(70);
    expect(bend(move.tracks.leftIndexProximal, 2.8)).toBeLessThan(30);
    expect(bend(move.tracks.rightIndexProximal, 2.3)).toBeGreaterThan(70);
  });
});

it('wags a finger', () => {
  const x = all(make(4, { t: 1, rh: 'wag' }, { t: 3, hd: [0, 0, 5] })).slice(80, 150).map(b => b.rightHand.x);
  expect(Math.max(...x) - Math.min(...x)).toBeGreaterThan(.05);
});

it('animates all 6 thumb joints, finger splay, and wrist/finger action life', () => {
  const m = make(4.5, { t: .8, lf: 'peace', rf: 'fist', rh: 'wave' }, { t: 2.2, lh: 'hair', lf: 'pinch', rf: 'thumbsup' }, { t: 3.4, lf: 'relaxed', rf: 'relaxed' });
  for (const bone of ['leftThumbMetacarpal', 'leftThumbProximal', 'leftThumbDistal', 'rightThumbMetacarpal', 'rightThumbProximal', 'rightThumbDistal']) {
    expect(m.tracks[bone]?.length).toBeGreaterThan(10);
    expect(m.tracks[bone].every(k => k.r.every(Number.isFinite))).toBe(true);
  }
  const peaceAt = (track: Keys, t: number) => track.filter(k => k.t <= t).at(-1)!.r;
  // Peace spreads index and middle knuckles apart (opposite Y splay).
  expect(peaceAt(m.tracks.leftIndexProximal, 1.0)[1]).toBeGreaterThan(4);
  expect(peaceAt(m.tracks.leftMiddleProximal, 1.0)[1]).toBeLessThan(-4);
  // Fist opposes thumb across the palm.
  expect(Math.abs(peaceAt(m.tracks.rightThumbProximal, 1.0)[1])).toBeGreaterThan(15);
  // Hair twirl moves wrist tilt (Y) dynamically.
  const hairWristY = m.tracks.leftHand.filter(k => k.t > 2.2 && k.t < 3.2).map(k => k.r[1]);
  expect(Math.max(...hairWristY) - Math.min(...hairWristY)).toBeGreaterThan(5);
});

it('moves hips in 3D contrapposto without losing balance', () => {
  const m = make(4.5, { t: 1, hp: [8, -6, -7], to: [12, 8, -5] }, { t: 2.5, hp: [-8, -4, 6], to: [-6, -8, 6] });
  const list = all(m);
  for (const b of list) expect(falling(b)).toBeLessThan(.004);
  const pelvisEuler = (f: number) => new Euler().setFromQuaternion(list[f].turn.hips, 'YXZ');
  const xs = list.map((_, f) => pelvisEuler(f).x);
  const ys = list.map((_, f) => pelvisEuler(f).y);
  const zs = list.map((_, f) => pelvisEuler(f).z);
  expect(Math.max(...xs) - Math.min(...xs)).toBeGreaterThan(.06);
  expect(Math.max(...ys) - Math.min(...ys)).toBeGreaterThan(.06);
  expect(Math.max(...zs) - Math.min(...zs)).toBeGreaterThan(.15);
});

it('keeps balance across wide, heel, curtsy, and kick leg stances', () => {
  const poses = [
    { t: .9, ll: 'wide', rl: 'wide', lh: 'waist', rh: 'out' },
    { t: 2.0, ll: 'flat', rl: 'heel', hp: [6, 0, 0] },
    { t: 3.1, ll: 'flat', rl: 'curtsy', hp: [6, -6, 0] },
    { t: 4.2, ll: 'flat', rl: 'kick', hp: [6, 0, 0] },
  ];
  const m = animate({ duration: 5.2, tempo: 'easy', poses }) as Move;
  const list = all(m);
  for (const b of list) expect(falling(b)).toBeLessThan(.004);
  // Final frame settles back at rest.
  const last = list.at(-1)!;
  expect(Math.abs(last.leftFoot.x - list[0].leftFoot.x)).toBeLessThan(.02);
  expect(Math.abs(last.rightFoot.x - list[0].rightFoot.x)).toBeLessThan(.02);
});

it('keeps rhythmic hip-pop dance crisp with soft knees and planted feet', () => {
  const poses = [
    { t: .6, hp: [8, -4, 4], to: [4, -6, -4], lh: 'waist', rh: 'out' },
    { t: 1.2, hp: [-8, -6, -4], to: [8, 6, 4], lh: 'out', rh: 'waist' },
    { t: 1.8, hp: [9, -3, 6], to: [2, -8, -5], lh: 'waist', rh: 'up' },
    { t: 2.4, hp: [-9, -8, -5], to: [10, 8, 5], lh: 'up', rh: 'waist' },
    { t: 3.0, hp: [7, -4, 5], to: [4, -5, -4], lh: 'waist', rh: 'out' },
    { t: 3.6, hp: [-7, -5, -4], to: [6, 5, 4], lh: 'out', rh: 'waist' },
    { t: 4.2, hp: [6, -2, 3], to: [3, -4, -3], lh: 'waist', rh: 'chest' },
  ];
  const m = animate({ duration: 4.8, tempo: 'quick', poses }) as Move;
  expect(m.duration / 4.8).toBeLessThan(1.35);
  const list = all(m);
  for (const b of list) expect(falling(b)).toBeLessThan(.004);
  const pelvisEuler = (f: number) => new Euler().setFromQuaternion(list[f].turn.hips, 'YXZ');
  const rolls = list.map((_, f) => pelvisEuler(f).z);
  expect(Math.max(...rolls) - Math.min(...rolls)).toBeGreaterThan(.15);
  for (const foot of ['leftFoot', 'rightFoot']) {
    expect(Math.max(...list.map(b => b[foot].distanceTo(list[0][foot])))).toBeLessThan(.015);
  }
});

it('builds a ~20 second multi-section Dougie routine without compressing to 15s', () => {
  const poses = [
    { t: .9, ll: 'wide', rl: 'wide', hp: [8, -6, 2], lh: 'chest', rh: 'out', hd: [0, 0, 8], fc: ['grin'] },
    { t: 1.7, hp: [10, -6, 2], to: [6, -8, 10], lh: 'chest', rh: 'out' },
    { t: 2.5, hp: [14, -14, 4], to: [10, -10, 14], lh: 'head', rh: 'waist', hd: [6, -10, 10], fc: ['smirk', 'brow'] },
    { t: 3.3, hp: [10, -8, 2], to: [6, -6, 10], lh: 'nape', rh: 'out' },
    { t: 4.1, hp: [-10, -6, 2], to: [6, 8, -10], lh: 'out', rh: 'chest', hd: [0, 0, -8] },
    { t: 4.9, hp: [-14, -14, 4], to: [10, 10, -14], lh: 'waist', rh: 'head', hd: [6, 10, -10], fc: ['wink'] },
    { t: 5.7, hp: [-10, -8, 2], to: [6, 6, -10], rh: 'nape', lh: 'out' },
    { t: 6.6, hp: [11, -10, 3], to: [8, -8, 12], lh: 'head', rh: 'out' },
    { t: 7.4, hp: [9, -6, 2], to: [5, -6, 10], lh: 'nape', rh: 'waist' },
    { t: 8.2, hp: [-11, -10, 3], to: [8, 8, -12], rh: 'head', lh: 'out' },
    { t: 9.0, hp: [-9, -6, 2], to: [5, 6, -10], rh: 'nape', lh: 'waist' },
    { t: 10.0, hp: [0, -24, -8], to: [18, 0, 0], lh: 'up', rh: 'up', fc: ['grin'] },
    { t: 10.9, hp: [12, -12, 4], to: [8, -8, 10], lh: 'waist', rh: 'out' },
    { t: 11.8, hp: [-12, -12, 4], to: [8, 8, -10], lh: 'out', rh: 'waist' },
    { t: 13.5, tn: [360], hp: [0, -4, 0], lh: 'out', rh: 'out' },
    { t: 14.8, hp: [10, -8, 2], to: [6, -8, 10], lh: 'head', rh: 'waist' },
    { t: 15.6, hp: [12, -12, 4], to: [8, -10, 12], lh: 'nape', rh: 'chin', fc: ['smirk', 'brow'] },
    { t: 16.5, hp: [-10, -8, 2], to: [6, 8, -10], rh: 'head', lh: 'waist' },
    { t: 17.3, hp: [-8, -6, 2], to: [4, 6, -8], rh: 'nape', lh: 'out' },
    { t: 18.2, hp: [8, 0, 0], rl: 'toe', lh: 'waist', rh: 'cheek', rf: 'peace', fc: ['wink'] },
  ];
  const m = animate({ duration: 19.0, tempo: 'easy', poses }) as Move;
  expect(m.duration).toBeGreaterThanOrEqual(17.5);
  expect(m.duration).toBeLessThanOrEqual(24.5);
  const list = all(m);
  for (const b of list) expect(falling(b)).toBeLessThan(.004);
  const maxHandY = Math.max(...list.map(b => Math.max(b.leftHand.y, b.rightHand.y)));
  const maxHeadY = Math.max(...list.map(b => b.head.y));
  expect(maxHandY).toBeGreaterThan(maxHeadY);
  const shSpan = Math.max(...list.map(b => new Euler().setFromQuaternion(b.turn.leftShoulder, 'XYZ').z))
    - Math.min(...list.map(b => new Euler().setFromQuaternion(b.turn.leftShoulder, 'XYZ').z));
  expect(shSpan).toBeGreaterThan(.04);
});

it('traces a 3D horizontal hip circle during a rhythmic hip grind while keeping feet planted and balanced', () => {
  const poses = [
    { t: 0.8, hp: [8, -6, 0], to: [0, 0, 8], lh: 'up', rh: 'up' },
    { t: 1.7, hp: [0, -10, 6], to: [0, 0, 8] },
    { t: 2.6, hp: [-8, -12, 4], to: [-6, 0, 6] },
    { t: 3.5, hp: [-10, -10, -4], to: [0, 0, 10] },
    { t: 4.4, hp: [0, -8, -8], to: [6, 0, 8] },
    { t: 5.3, hp: [8, -10, -4], to: [0, 0, 6] },
    { t: 6.2, hp: [10, -12, 4], to: [-6, 0, 4] },
  ];
  const m = animate({ duration: 7.2, tempo: 'slow', poses }) as Move;
  const list = all(m);
  const hipsX = list.map(b => b.hips.x);
  const hipsZ = list.map(b => b.hips.z);
  expect(Math.max(...hipsX) - Math.min(...hipsX)).toBeGreaterThan(.13);
  expect(Math.max(...hipsZ) - Math.min(...hipsZ)).toBeGreaterThan(.07);
  for (const foot of ['leftFoot', 'rightFoot'] as const) {
    expect(Math.max(...list.map(b => b[foot].distanceTo(list[0][foot])))).toBeLessThan(.015);
  }
  for (const b of list) expect(falling(b)).toBeLessThan(.004);
});

it('hops both feet wide and back together simultaneously for jumping jacks on tempo', () => {
  const poses = [
    { t: 0.7, hp: [0, -4, 0], ll: 'wide', rl: 'wide', lh: [0, 45, 0], rh: [0, 45, 0] },
    { t: 1.4, hp: [0, 0, 0], ll: 'flat', rl: 'flat', lh: 'rest', rh: 'rest' },
    { t: 2.1, hp: [0, -4, 0], ll: 'wide', rl: 'wide', lh: [0, 45, 0], rh: [0, 45, 0] },
    { t: 2.8, hp: [0, 0, 0], ll: 'flat', rl: 'flat', lh: 'rest', rh: 'rest' },
    { t: 3.5, hp: [0, -4, 0], ll: 'wide', rl: 'wide', lh: [0, 45, 0], rh: [0, 45, 0] },
    { t: 4.2, hp: [0, 0, 0], ll: 'flat', rl: 'flat', lh: 'rest', rh: 'rest' },
    { t: 4.9, hp: [0, -4, 0], ll: 'wide', rl: 'wide', lh: [0, 45, 0], rh: [0, 45, 0] },
    { t: 5.6, hp: [0, 0, 0], ll: 'flat', rl: 'flat', lh: 'rest', rh: 'rest' },
  ];
  const m = animate({ duration: 6.5, tempo: 'easy', poses }) as Move;
  expect(m.duration).toBeLessThan(9.5);
  const list = all(m);
  const maxSpread = Math.max(...list.map(b => b.leftFoot.x - b.rightFoot.x));
  expect(maxSpread).toBeGreaterThan(.38);
  const maxHandY = Math.max(...list.map(b => Math.max(b.leftHand.y, b.rightHand.y)));
  expect(maxHandY).toBeGreaterThan(1.58);
  for (const b of list) {
    if (Math.min(b.leftToes.y, b.rightToes.y) > .03) {
      expect(Math.abs(b.leftToes.y - b.rightToes.y)).toBeLessThan(.015);
    } else {
      expect(falling(b)).toBeLessThan(.004);
    }
  }
});
