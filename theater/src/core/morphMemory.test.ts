import { describe, expect, it } from 'vitest';
import { DataArrayTexture, DataTexture, FloatType } from 'three';
import './morphMemory';

/** What three.js does after it sent a texture to the graphics card. */
const uploaded = (t: { onUpdate: unknown }) => (t.onUpdate as ((x: unknown) => void) | null)?.(t);

describe('packed face shapes', () => {
  it('lets go of its numbers only once they are uploaded', () => {
    const t = new DataArrayTexture(new Float32Array(16), 2, 2, 1);
    t.type = FloatType;
    t.needsUpdate = true;
    expect(t.version).toBe(1);
    expect(t.image.data).not.toBeNull();
    uploaded(t as never);
    expect(t.image).toEqual({ data: null, width: 2, height: 2, depth: 1 });
  });

  it('leaves every other texture alone', () => {
    const bones = new DataTexture(new Float32Array(16), 2, 2), bytes = new DataArrayTexture(new Uint8Array(16), 2, 2, 1);
    bones.type = FloatType;
    for (const t of [bones, bytes]) { t.needsUpdate = true; uploaded(t as never); expect(t.image.data).not.toBeNull(); }
  });
});
