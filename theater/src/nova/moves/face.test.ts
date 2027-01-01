import { describe, expect, it } from 'vitest';
// @ts-expect-error plain JavaScript
import { animate } from './animate.js';
// @ts-expect-error plain JavaScript
import { FaceLayer, glide } from './faceLayer.js';
// @ts-expect-error plain JavaScript
import { WORDS, looks } from './face.js';

type Look = { t: number; w?: string[]; s?: number; x?: number; y?: number };
const same = (t: number) => t, faces = (l: Look[]) => l.filter(x => x.w), eyes = (l: Look[]) => l.filter(x => 'x' in x);

/** An avatar with these shapes and a face that adds up what every expression asks for. */
function avatar(...names: string[]) {
  const mesh = { morphTargetDictionary: Object.fromEntries(names.map((n, i) => [n, i])), morphTargetInfluences: names.map(() => 0) };
  const known = new Map<string, any>([['blink', { value: 0 }], ['happy', { value: 0 }], ['blinkLeft', { value: 0 }]]);
  return {
    mesh, lookAt: { yaw: 0, pitch: 0 }, scene: { traverse: (f: any) => f(mesh) },
    expressionManager: {
      getExpression: (n: string) => known.get(n) ?? null, registerExpression: (e: any) => known.set(e.expressionName, Object.assign(e, { value: 0 })),
      getValue: (n: string) => known.get(n)?.value ?? null, setValue: (n: string, v: number) => { if (known.has(n)) known.get(n).value = Math.min(1, Math.max(0, v)); },
    },
  };
}
const ARTIST = ['Mouth - Smile', 'Mouth - Smile Wide', 'Mouth - Smirk', 'Mouth - Frown', 'Mouth - Pucker', 'Ah', 'Oh', 'Tongue - Out', 'Eye - Blink Happy L', 'Eye - Blink Happy R', 'Eye - Surprise', 'Brow - Think', 'Brow - Surprise'];
const value = (v: any, name: string) => v.expressionManager.getValue(`move:${name}`);

describe('the faces of a move', () => {
  it('start before the body arrives and end with the usual face', () => {
    const list: Look[] = looks([{ t: 1, fc: ['smirk', 'brow'] }, { t: 2.5, fc: ['soft', 'pout', 'grin'] }], same, 4);
    expect(faces(list).map(l => l.w)).toEqual([['smirk', 'brow'], ['pout'], []]);
    expect(faces(list)[0].t).toBeGreaterThan(.4); expect(faces(list)[0].t).toBeLessThan(.8);
    expect(faces(list)[1].s).toBe(.7);
    expect(list.map(l => l.t)).toEqual([...list.map(l => l.t)].sort((a, b) => a - b));
    expect(faces(list).at(-1)!.t).toBeLessThan(4);
  });
  it('wink when the kiss flies off, and nothing cuts that short', () => {
    for (const fc of [['kiss', 'wink'], ['wink'], ['smile'], undefined]) {
      const list = faces(looks([{ t: 1, rh: 'kiss', ...(fc && { fc }) }, { t: 1.9, rh: 'waist', ...(fc && { fc: ['grin', 'wink'] }) }], same, 4));
      expect(list[0].w).toEqual(['kiss']);
      expect(list[1].w).toEqual(['smile', 'wink']);
      expect(list[1].t).toBeCloseTo(1.65);
      expect(list[2].t - list[1].t).toBeGreaterThan(.6);
      expect(list[2].w).toEqual(fc ? ['grin'] : []);
    }
  });
  it('come from her hands when the poses name none, and stay away when there is nothing to say', () => {
    expect(faces(looks([{ t: 1, rh: 'wag' }], same, 3))[0].w).toEqual(['smirk', 'brow']);
    expect(looks([{ t: 1, rh: 'waist' }], same, 3)).toEqual([]);
  });
  it('let the eyes go ahead of the head and come back', () => {
    const list = eyes(looks([{ t: 1, hd: [0, 30, 0] }], same, 3, [{ a: .4, x: 30, y: 0 }]));
    expect(list[0]).toEqual({ t: .25, x: 21, y: 0 });
    expect(list[1]).toEqual({ t: .7, x: 0, y: 0 });
    expect(eyes(looks([{ t: 1, hd: [0, -20, 0], fc: ['away'] }], same, 3))[0].x).toBeLessThan(0);
  });
  it('stay drowsy in a calm move', () => {
    const list: Look[] = looks([{ t: 1, hd: [0, -9, 0], fc: ['half'] }, { t: 2, fc: ['pout'] }, { t: 3, fc: ['gasp'] }], same, 4, [], 'relaxed');
    expect(faces(list).map(l => l.w)).toEqual([['half'], ['pout', 'half'], ['half'], []]);
    expect(eyes(list)[0].x).toBeLessThan(-20);
  });
  it('travel with the finished move, not in its file', () => {
    const move = animate({ duration: 3, poses: [{ t: 1, hd: [0, 25, 0], fc: ['pout'] }], expressions: { sad: [{ t: 0, w: .7 }] } });
    expect(move.expressions).toBeUndefined();
    expect(faces(move.looks)[0].w).toEqual(['pout']);
    expect(move.looks.every((l: Look) => l.t >= 0 && l.t < move.duration)).toBe(true);
  });
});

describe('the face on the avatar', () => {
  const list: Look[] = [{ t: .2, w: ['grin', 'wink'], s: 1 }, { t: 2, w: ['gasp', 'wide'], s: 1 }, { t: 3, w: [], s: 1 }];
  /** Plays the list and gives the values of every frame. */
  const play = (v: any, l = list, seconds = 5, speaking = false) => {
    const layer = new FaceLayer(v), out: Record<string, number>[] = [];
    for (let t = 0; t < seconds; t += 1 / 60) {
      v.expressionManager.setValue('blink', .8);
      layer.update(1 / 60, l, t, speaking);
      out.push({ over: layer.over.mouth, blink: v.expressionManager.getValue('blink'), ...Object.fromEntries(ARTIST.map(n => [n, value(v, n) ?? 0])) });
    }
    return out;
  };
  it('never jumps, never sticks and winks only for a moment', () => {
    const out = play(avatar(...ARTIST));
    for (const n of ARTIST) for (let f = 1; f < out.length; f++) expect(Math.abs(out[f][n] - out[f - 1][n])).toBeLessThan(.12);
    expect(Math.max(...out.map(o => o['Mouth - Smile Wide']))).toBeGreaterThan(.55);
    expect(out[45]['Eye - Blink Happy L']).toBeGreaterThan(.4);
    expect(out[90]['Eye - Blink Happy L']).toBeLessThan(.22); // what is left belongs to the grin
    expect(out[45].blink).toBeLessThan(.02);
    for (let f = 1; f < out.length; f++) expect(Math.abs(out[f].blink - out[f - 1].blink)).toBeLessThan(.13);
    for (const n of [...ARTIST, 'over']) expect(out.at(-1)![n]).toBe(0);
  });
  it('leaves her mouth to her words', () => {
    const quiet = play(avatar(...ARTIST)), talking = play(avatar(...ARTIST), list, 5, true), top = (o: any[], n: string) => Math.max(...o.map(x => x[n]));
    expect(top(talking, 'Oh')).toBeLessThan(.02);
    expect(top(talking, 'Mouth - Smile Wide')).toBeLessThan(top(quiet, 'Mouth - Smile Wide') * .45);
    expect(top(talking, 'Eye - Surprise')).toBeCloseTo(top(quiet, 'Eye - Surprise'));
  });
  it('ends when another clip plays', () => {
    const v = avatar(...ARTIST), layer = new FaceLayer(v);
    for (let i = 0; i < 60; i++) layer.update(1 / 60, list, .2 + i / 60, false);
    expect(value(v, 'Mouth - Smile Wide')).toBeGreaterThan(.3);
    for (let i = 0; i < 90; i++) layer.update(1 / 60, list, null, false);
    expect(value(v, 'Mouth - Smile Wide')).toBe(0);
  });
  it('knows a recipe for every word, and does without on a plain avatar', () => {
    const shown = Object.keys(WORDS).filter(w => !['gaze', 'how'].includes((WORDS as any)[w]));
    const artist = new FaceLayer(avatar(...ARTIST, 'Mouth - Frown 2', 'Mouth - Lipbite', 'Eye - Blink Sleepy L', 'Brow - Worry', 'Brow - Anger'));
    for (const w of shown) expect(artist.recipes[w], w).toBeTruthy();
    const plain = avatar(), layer = new FaceLayer(plain);
    for (let i = 0; i < 60; i++) layer.update(1 / 60, [{ t: 0, w: ['grin', 'brow'], s: 1 }], .5, false);
    expect(plain.expressionManager.getValue('happy')).toBeGreaterThan(.4);
    for (let i = 0; i < 90; i++) layer.update(1 / 60, null, null, false);
    expect(plain.expressionManager.getValue('happy')).toBe(0);
    expect(() => new FaceLayer({ scene: null }).update(1 / 60, list, 1, false)).not.toThrow();
  });
  it('moves her eyes and gives them back, also while nobody else steers them', () => {
    const v = avatar(...ARTIST), layer = new FaceLayer(v), away = [{ t: 0, x: 30, y: 0 }];
    v.lookAt.yaw = 5;
    for (let i = 0; i < 120; i++) layer.update(1 / 60, away, 1, false);
    expect(v.lookAt.yaw).toBeCloseTo(35, 1);
    for (let i = 0; i < 120; i++) layer.update(1 / 60, away, null, false);
    expect(v.lookAt.yaw).toBeCloseTo(5, 5);
  });
  it('lifts a brow and one corner of her mouth for a smirk, and narrows her eyes for a grin', () => {
    const v = avatar(...ARTIST, 'mouthSmileLeft', 'mouthSmileRight'), layer = new FaceLayer(v), hold = (w: string[]) => { for (let i = 0; i < 90; i++) layer.update(1 / 60, [{ t: 0, w, s: 1 }], .3, false); };
    hold(['smirk']);
    expect(layer.standard.mouthSmileLeft).toBeGreaterThan(.8); expect(layer.standard.mouthSmileRight ?? 0).toBe(0);
    expect(value(v, 'mouthSmileLeft')).toBeNull(); // nova.js owns the standard shapes
    expect(value(v, 'Brow - Think')).toBeGreaterThan(.8);
    hold(['grin']);
    expect(layer.standard.mouthSmileRight).toBeGreaterThan(.8); expect(value(v, 'Eye - Blink Happy R')).toBeCloseTo(.21);
    hold(['grin', 'wide']);
    expect(value(v, 'Eye - Blink Happy R')).toBe(0);
  });
  it('glides without going past its goal', () => {
    const s = { x: 0, v: 0 }; let top = 0;
    for (let i = 0; i < 200; i++) top = Math.max(top, glide(s, 1, 13, 1 / 60));
    expect(top).toBeLessThanOrEqual(1); expect(s.x).toBe(1);
  });
});
