// When her face changes during a move, and where her eyes go. Times are seconds in the finished clip.

/** Every word that a pose can use for her face, and the part of the face that it belongs to. */
export const WORDS = {
  smile: 'mouth', grin: 'mouth', smirk: 'mouth', pout: 'mouth', kiss: 'mouth', frown: 'mouth', gasp: 'mouth', tongue: 'mouth', bite: 'mouth',
  wink: 'eyes', wide: 'eyes', half: 'eyes', shut: 'eyes', brow: 'brow', worry: 'brow', mad: 'brow',
  up: 'gaze', down: 'gaze', away: 'gaze', soft: 'how',
};
const BY_HAND = { kiss: ['kiss'], lips: ['smirk', 'half'], wag: ['smirk', 'brow'], beckon: ['smirk', 'brow'], hair: ['smile', 'half'], paws: ['grin'] };
const KISS = .75, clamp = (v, a, b) => Math.min(b, Math.max(a, v));

/** The words of one pose, at most one for each part of her face. */
export function words(pose) {
  const seen = new Set();
  return (pose.fc ?? []).filter(w => WORDS[w] && !seen.has(WORDS[w]) && seen.add(WORDS[w]));
}

/** What her hands suggest when the poses say nothing about her face. */
function guess(pose) {
  if ([pose.lf, pose.rf].includes('peace')) return ['smile', 'wink'];
  return BY_HAND[pose.lh] ?? BY_HAND[pose.rh] ?? null;
}

/** Somebody who is at ease or bored does not gasp. Heavy eyes drift off to the side and stay heavy (`drowsy`). */
function settle(own, mood, drowsy) {
  if (!own || mood !== 'relaxed') return own;
  const calm = [...new Set(own.map(w => w === 'gasp' || w === 'wide' ? 'half' : w))];
  if (drowsy && !calm.some(w => WORDS[w] === 'eyes')) calm.push('half');
  return calm.includes('half') && !calm.some(w => WORDS[w] === 'gaze') ? [...calm, 'away'] : calm;
}

/**
 * `mood` is the main face of the whole move.
 * `turns` are her head movements { a, x, y }: when they start and how many degrees they go to her left and down.
 * Gives a list of { t, w: words, s: strength } for her face and { t, x, y } for her eyes, in time order.
 */
export function looks(poses, when, home, turns = [], mood = '') {
  const told = poses.some(p => words(p).length), out = [];
  let before = 0, nod = 0, winked = false, drowsy = false;
  for (const pose of poses) {
    if (Array.isArray(pose.hd)) nod = pose.hd[1];
    const own = settle(told ? pose.fc && words(pose) : guess(pose), mood, drowsy);
    const at = when(pose.t);
    if (own) {
      drowsy = mood === 'relaxed' && own.includes('half');
      // Her face starts to change before her body gets there.
      const t = Math.max(before, at - Math.min(.45, (at - before) * .6)), s = own.includes('soft') ? .7 : 1, face = own.filter(w => w !== 'soft' && WORDS[w] !== 'gaze' && !(winked && w === 'wink'));
      const blow = [pose.lh, pose.rh].includes('kiss');
      out.push({ t, w: blow ? ['kiss', ...face.filter(w => w !== 'wink' && WORDS[w] !== 'mouth')] : face, s });
      // The wink belongs to the moment when the kiss flies off.
      if (blow) out.push({ t: before = when(pose.t + KISS) - .1, w: ['smile', 'wink'], s });
      winked = blow;
      const to = own.find(w => WORDS[w] === 'gaze');
      out.push({ t: Math.max(0, t - .1), x: to === 'away' ? (nod < 0 ? -34 : 34) : 0, y: to === 'down' ? 24 : to === 'up' ? -22 : to === 'away' ? 6 : 0 });
    }
    before = Math.max(at, before + (before > at ? .7 : 0));
  }
  // Eyes go first when she turns her head, and come back to you while it is still on its way.
  const wanted = out.filter(l => 'x' in l), held = t => wanted.filter(l => l.t <= t).at(-1) ?? { x: 0, y: 0 };
  const lead = turns.filter(n => Math.hypot(n.x, n.y) > 12).flatMap(({ a, x, y }) => {
    const t = Math.max(0, a - .15), h = held(t);
    return h.x || h.y ? [] : [{ t, x: clamp(x * .7, -24, 24), y: clamp(y * .5, -10, 10) }, { t: a + .3, back: true }];
  });
  for (const l of lead) out.push(l.back ? { t: l.t, x: held(l.t).x, y: held(l.t).y } : l);
  // She arrives back at ease with her usual face.
  const end = Math.max(0, home - .5), list = out.filter(l => l.t < end).sort((a, b) => a.t - b.t);
  if (!list.length) return [];
  const r = v => Math.round(v * 100) / 100;
  return [...list, { t: end, w: [], s: 1 }, { t: end, x: 0, y: 0 }].map(l => l.w ? { t: r(l.t), w: l.w, s: l.s } : { t: r(l.t), x: r(l.x), y: r(l.y) });
}
