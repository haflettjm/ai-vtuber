// three.js packs the face shapes of a mesh into one texture and keeps its own copy of those numbers
// after the graphics card has them. For an avatar with a tracked face that is over 100 MB per page
// that nothing reads again: after a lost or replaced graphics context three.js packs them anew from
// the mesh. This lets go of the copy as soon as it is uploaded.
import { DataArrayTexture, FloatType, Texture } from 'three';

const base = Object.getOwnPropertyDescriptor(Texture.prototype, 'needsUpdate')!;

const hook = (texture: DataArrayTexture, run: typeof release | null) => { (texture as { onUpdate: unknown }).onUpdate = run; };

/** Only the packed shapes: three.js makes no other texture of this kind, and this app makes none. */
function release(texture: DataArrayTexture): void {
  (texture.image as { data: unknown }).data = null;
  hook(texture, null);
}

Object.defineProperty(DataArrayTexture.prototype, 'needsUpdate', {
  configurable: true,
  set(this: DataArrayTexture, value: boolean) {
    if (value && this.type === FloatType && !this.onUpdate) hook(this, release);
    base.set!.call(this, value);
  },
});
