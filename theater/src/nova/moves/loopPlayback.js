// Bakes a clip so that its end blends into its start.
// From text-to-vrma, src/loopPlayback.js. Copyright (c) 2026 Kiratchi, MIT licence, see
// licenses/text-to-vrma-MIT.txt. Changed: only the baking is kept. She stays on her spot, so a move
// that travels is pulled back to its start instead of walking further with each round.
import { Quaternion } from 'three';

export function prepareContinuousLoop(source) {
  const duration = source.duration;
  if (!Number.isFinite(duration) || duration < .25) return { clip: source };
  const blend = Math.min(.45, duration * .15), period = duration - blend;
  const clip = source.clone();
  clip.tracks = source.tracks.map(track => {
    const size = track.getValueSize(), turns = track.ValueTypeName === 'quaternion', curve = track.createInterpolant();
    const frames = Math.ceil(duration * 60), values = [];
    const times = Array.from({ length: frames + 1 }, (_, i) => duration * i / frames);
    for (const t of times) {
      const u = t * period / duration;
      const a = Array.from(curve.evaluate(Math.min(duration, u + blend)));
      if (u > period - blend) {
        const b = Array.from(curve.evaluate(u - (period - blend)));
        const f = (u - (period - blend)) / blend, w = f * f * (3 - 2 * f);
        if (turns) new Quaternion().fromArray(a).slerp(new Quaternion().fromArray(b), w).toArray(a);
        else for (let j = 0; j < size; j++) a[j] += (b[j] - a[j]) * w;
      }
      values.push(...a);
    }
    return new track.constructor(track.name, times, values);
  });
  return { clip };
}
