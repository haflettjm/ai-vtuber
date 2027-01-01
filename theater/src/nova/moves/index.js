// Turns the keyframes that Nova checked into a file and gives it back to her.
import { buildVRMA } from './vrmaBuilder.js';
import { animate, measure } from './animate.js';
import { score } from './score.js';
import { softenMotion, standOnGround } from './smoothMotion.js';

/** Poses become natural motion for the avatar on stage; a repeating move comes as finished keyframes. */
export function makeClip(spec, vrm) {
  const rig = measure(vrm), { looks, ...move } = spec.poses ? animate(spec, rig) : standOnGround(softenMotion(spec));
  // Nova reads the extras and keeps them next to the file.
  return { looks, seconds: move.duration, file: buildVRMA({ ...move, extras: { looks, score: score(move, rig) } }) };
}
export const makeMove = (spec, vrm) => makeClip(spec, vrm).file;

let last = '';
/** Every open stage gets the same job. Nova keeps the first file and answers 409 to the others. She only measures a `trial`, and nobody sees it. */
export async function buildMove({ id, spec, trial = false }, vrm) {
  const to = `/avatar/${trial ? 'trial' : 'move-file'}/${id}`;
  if (!spec || to === last) return;
  last = to;
  const r = await fetch(to, { method: 'POST', body: makeMove(spec, vrm), headers: { 'content-type': 'model/gltf-binary', 'x-vtuber': '1' } });
  if (!r.ok && r.status !== 409) throw new Error((await r.json().catch(() => null))?.error ?? `Nova refused the move (${r.status})`);
}
