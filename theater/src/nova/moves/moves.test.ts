import { describe, expect, it } from 'vitest';
import { Quaternion } from 'three';
import { makeMove, type MoveSpec } from './index.js';

const rest = [{ t: 0, r: [0, 0, 0] }, { t: 2, r: [0, 0, 0] }];
const jump = (): MoveSpec => ({
  name: 'happy_jump', duration: 2, loop: false,
  tracks: {
    leftUpperArm: [{ t: 0, r: [0, 0, -72] }, { t: 1, r: [0, 0, 70] }, { t: 2, r: [0, 0, -72] }],
    leftUpperLeg: [{ t: 0, r: [0, 0, 0] }, { t: .5, r: [-60, 0, 0] }, { t: .8, r: [0, 0, 0] }, { t: 2, r: [0, 0, 0] }],
    rightUpperLeg: [{ t: 0, r: [0, 0, 0] }, { t: .5, r: [-60, 0, 0] }, { t: .8, r: [0, 0, 0] }, { t: 2, r: [0, 0, 0] }],
    leftLowerLeg: [{ t: 0, r: [0, 0, 0] }, { t: .5, r: [110, 0, 0] }, { t: .8, r: [0, 0, 0] }, { t: 2, r: [0, 0, 0] }],
    rightLowerLeg: [{ t: 0, r: [0, 0, 0] }, { t: .5, r: [110, 0, 0] }, { t: .8, r: [0, 0, 0] }, { t: 2, r: [0, 0, 0] }],
  },
  hips: [{ t: 0, p: [0, 0, 0] }, { t: .8, p: [0, 0, 0] }, { t: 1.1, p: [0, .3, 0] }, { t: 1.4, p: [0, 0, 0] }, { t: 2, p: [0, 0, 0] }],
  expressions: { happy: [{ t: 0, w: 0 }, { t: 1, w: 3 }, { t: 2, w: 0 }] },
});

function read(file: ArrayBuffer) {
  const v = new DataView(file), size = v.getUint32(12, true);
  expect([v.getUint32(0, true), v.getUint32(4, true), v.getUint32(8, true)]).toEqual([0x46546c67, 2, file.byteLength]);
  const doc = JSON.parse(new TextDecoder().decode(new Uint8Array(file, 20, size)));
  const floats = (i: number) => {
    const a = doc.bufferViews[doc.accessors[i].bufferView];
    return new Float32Array(file.slice(28 + size + a.byteOffset, 28 + size + a.byteOffset + a.byteLength));
  };
  const curve = (node: string, path: string) => {
    const [anim] = doc.animations;
    const c = anim.channels.find((x: any) => doc.nodes[x.target.node].name === node && x.target.path === path);
    return c && { t: floats(anim.samplers[c.sampler].input), v: floats(anim.samplers[c.sampler].output) };
  };
  return { doc, curve };
}
const at = (c: { t: Float32Array; v: Float32Array }, t: number, width: number) => {
  let i = c.t.findIndex(x => x >= t - 1e-4);
  if (i < 0) i = c.t.length - 1;
  return [...c.v.slice(i * width, (i + 1) * width)];
};

describe('moves from keyframes', () => {
  it('writes a complete VRMA file with only finite numbers', () => {
    const { doc, curve } = read(makeMove(jump()));
    expect(doc.extensions.VRMC_vrm_animation.humanoid.humanBones.hips.node).toBe(0);
    for (const c of doc.animations[0].channels) {
      const { t, v } = curve(doc.nodes[c.target.node].name, c.target.path)!;
      expect([...t, ...v].every(Number.isFinite)).toBe(true);
      expect([...t].every((x, i) => !i || x > t[i - 1])).toBe(true);
    }
    const w = curve('E_happy', 'translation')!;
    expect(Math.max(...w.v)).toBe(1);
  });

  it('keeps her feet on the ground in a crouch and in the air in a jump', () => {
    const hips = read(makeMove(jump())).curve('J_hips', 'translation')!;
    expect(at(hips, 0, 3)[1]).toBeCloseTo(.9, 2);
    expect(at(hips, .5, 3)[1]).toBeLessThan(.65);
    expect(at(hips, 1.1, 3)[1]).toBeCloseTo(1.2, 2);
    expect(at(hips, 2, 3)[1]).toBeCloseTo(.9, 2);
  });

  it('lays her on the floor instead of leaving her in the air', () => {
    const flat = { ...jump(), hips: [], tracks: { hips: rest.map(k => ({ ...k, r: [-90, 0, 0] })), spine: rest } };
    expect(at(read(makeMove(flat)).curve('J_hips', 'translation')!, 1, 3)[1]).toBeLessThan(.2);
  });

  it('closes a loop and keeps the direction of a full turn', () => {
    const spin = { ...jump(), loop: true };
    spin.tracks = { ...spin.tracks, hips: [0, 72, 144, 216, 288, 360].map((y, i) => ({ t: i * .4, r: [0, y, 0] })) };
    const { curve } = read(makeMove(spin));
    for (const [node, path, width] of [['J_leftUpperArm', 'rotation', 4], ['J_hips', 'translation', 3], ['J_hips', 'rotation', 4]] as const) {
      const c = curve(node, path)!, a = at(c, 0, width), b = at(c, 2, width);
      const gap = width === 4 ? new Quaternion(...a).angleTo(new Quaternion(...b)) : Math.hypot(...a.map((x, i) => x - b[i]));
      expect(gap).toBeLessThan(.02);
    }
    const turn = curve('J_hips', 'rotation')!;
    let total = 0;
    for (let i = 1; i < turn.t.length; i++) total += new Quaternion(...turn.v.slice(i * 4 - 4, i * 4)).angleTo(new Quaternion(...turn.v.slice(i * 4, i * 4 + 4)));
    expect(total).toBeGreaterThan(Math.PI * 1.6);
  });
});
