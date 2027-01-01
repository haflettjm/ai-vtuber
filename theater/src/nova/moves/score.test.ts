import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
// @ts-expect-error plain JavaScript
import { animate } from './animate.js';
// @ts-expect-error plain JavaScript
import { outside, score } from './score.js';
import { buildMove, makeClip, makeMove } from './index.js';

const poses = [{ t: 1, hp: [7, -4, 0], lh: 'waist', rh: 'up', hd: [0, 10, 5], fc: ['smirk'] }, { t: 2.2, hp: [-7, 0, 0], rh: 'waist' }];
const still = (seconds: number, p = [0, 0, 0]) => ({ duration: seconds, tracks: {}, hips: [{ t: 0, p }, { t: seconds, p }] });

describe('the score of a move', () => {
  it('is calm and balanced for what the animator makes', () => {
    const s = score(animate({ duration: 3, poses }));
    expect(s.off_balance_cm).toBe(0);
    expect(s.air_percent).toBe(0);
    expect(s.foot_slide_cm).toBeLessThan(1);
    expect(s.hands_peak).toBeGreaterThan(.2); expect(s.hands_peak).toBeLessThan(2);
    expect(Object.values(s).every(v => Number.isFinite(v))).toBe(true);
  });
  it('sees a fall, a jump, sliding feet and speed', () => {
    expect(score(still(2))).toMatchObject({ seconds: 2, off_balance_percent: 0, hands_peak: 0, jolt: 0, foot_slide_cm: 0 });
    const oneLeg = still(2);
    expect(score({ ...oneLeg, tracks: { leftUpperLeg: [{ t: 0, r: [-80, 0, 0] }] } }).off_balance_cm).toBeGreaterThan(3);
    expect(score(still(2, [0, .3, 0])).air_percent).toBe(100);
    const slide = { ...still(2), hips: [{ t: 0, p: [0, 0, 0] }, { t: 1, p: [.2, 0, 0] }, { t: 2, p: [.2, 0, 0] }] };
    expect(score(slide).foot_slide_cm).toBeCloseTo(40, 0);
    expect(score(slide).hips_peak).toBeCloseTo(.2);
  });
  it('knows inside from outside', () => {
    const square = [[0, 0], [1, 0], [1, 1], [0, 1], [.5, .5]];
    expect(outside([.4, .6], square)).toBe(0);
    expect(outside([2, .5], square)).toBeCloseTo(1);
    expect(outside([2, 0], [[0, 0], [1, 0]])).toBeCloseTo(1);
  });
  it('goes to Nova inside the file, with the faces', () => {
    const file = makeMove({ duration: 3, poses } as any), size = new DataView(file).getUint32(12, true);
    const { extras } = JSON.parse(new TextDecoder().decode(new Uint8Array(file, 20, size))).asset;
    expect(extras.score.seconds).toBeGreaterThan(2);
    expect(extras.looks.find((l: any) => l.w).w).toEqual(['smirk']);
  });
  it('comes from the command line for saved moves and for two versions', () => {
    const dir = mkdtempSync(join(tmpdir(), 'score-'));
    writeFileSync(join(dir, 'a.json'), JSON.stringify({ name: 'a', about: 'x', seconds: 3, loop: false, made: 1, record: { asked_by: 'nova', prompt: 'abc', poses, tempo: 'easy' } }));
    writeFileSync(join(dir, 'old.json'), JSON.stringify({ name: 'old', about: 'x', seconds: 3, loop: false, made: 1 }));
    const out = JSON.parse(execFileSync('node', ['scripts/score-moves.mjs', dir, '--compare', 'src/nova/moves'], { encoding: 'utf8' }));
    expect(out.skipped).toBe(1);
    expect(out.moves[0]).toMatchObject({ name: 'a', prompt: 'abc' });
    expect(out.moves[0].score).toEqual(score(animate({ duration: 3, tempo: 'easy', poses })));
    expect(out.moves[0].other).toEqual(out.moves[0].score);
  });
});

describe('what goes back to Nova', () => {
  it('is kept or only measured, and each job is done once', async () => {
    const sent: string[] = [];
    vi.stubGlobal('fetch', async (to: string) => { sent.push(to); return { ok: true }; });
    const spec = { duration: 3, poses } as any;
    await buildMove({ id: 7, spec }); await buildMove({ id: 7, spec });
    await buildMove({ id: 7, spec, trial: true }); await buildMove({ id: 8, trial: true });
    vi.unstubAllGlobals();
    expect(sent).toEqual(['/avatar/move-file/7', '/avatar/trial/7']);
  });
  it('comes with the faces for a clip that is only shown', () => {
    const { file, looks, seconds } = makeClip({ duration: 3, poses } as any);
    expect(file.byteLength).toBeGreaterThan(1000);
    expect(seconds).toBeGreaterThan(2);
    expect(looks!.length).toBeGreaterThan(0);
  });
});
