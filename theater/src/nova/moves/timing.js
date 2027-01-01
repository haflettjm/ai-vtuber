// How a move is spread over time: soft starts and stops, movements that run into each other, and
// body parts that swing a little past their goal and settle.
export const FPS = 60;

/** 0 to 1 with a soft start and stop, the way people move a hand. */
export const ease = u => u <= 0 ? 0 : u >= 1 ? 1 : u * u * u * (u * (u * 6 - 15) + 10);
/** 0 to 1 and back to 0, soft everywhere. */
export const bump = u => u <= 0 || u >= 1 ? 0 : 64 * (u * (1 - u)) ** 3;

/** A list of movements { from, to, a, b } as one value per frame. They may overlap: then they add up. */
export function run(start, moves, count) {
  const out = new Float64Array(count).fill(start);
  for (const { from, to, a, b } of moves) {
    if (from === to) continue;
    for (let f = Math.max(0, Math.ceil(a * FPS)); f < count; f++) out[f] += (to - from) * ease((f / FPS - a) / (b - a));
  }
  return out;
}

/** Holds each value until the next pair of knots changes it. */
export function hold(knots, count) {
  let k = 0;
  return Float64Array.from({ length: count }, (_, f) => {
    const t = f / FPS;
    while (k < knots.length - 1 && knots[k + 1][0] <= t) k++;
    const [a, x] = knots[k], [b, y] = knots[k + 1] ?? knots[k];
    return b > a && t > a ? x + (y - x) * ease((t - a) / (b - a)) : x;
  });
}

/** Follows the values like a weight on a spring: a little late, and it settles instead of stopping dead. */
export function follow(raw, hz, damping) {
  const w = 2 * Math.PI * hz, steps = 4, dt = 1 / FPS / steps;
  let x = raw[0], v = 0;
  return raw.map((goal, f) => {
    const before = raw[Math.max(0, f - 1)];
    for (let i = 1; i <= steps; i++) {
      v += (w * w * (before + (goal - before) * i / steps - x) - 2 * damping * w * v) * dt;
      x += v * dt;
    }
    return x;
  });
}

/** The highest value nearby, with soft edges: it is up before `raw` rises and stays until it is down again. */
export function cover(raw, seconds) {
  const w = Math.max(1, Math.round(seconds * FPS)), at = (list, f) => list[Math.min(list.length - 1, Math.max(0, f))];
  const top = raw.map((_, f) => { let most = -Infinity; for (let i = -w; i <= w; i++) most = Math.max(most, at(raw, f + i)); return most; });
  return soften(top, seconds);
}

/** Rounds off corners, without a delay. */
export function soften(raw, seconds) {
  const w = Math.max(1, Math.round(seconds * FPS)), at = f => raw[Math.min(raw.length - 1, Math.max(0, f))], part = Array.from({ length: 2 * w + 1 }, (_, i) => bump((i + 1) / (2 * w + 2))), all = part.reduce((a, b) => a + b);
  return raw.map((_, f) => part.reduce((sum, p, i) => sum + p * at(f + i - w), 0) / all);
}
