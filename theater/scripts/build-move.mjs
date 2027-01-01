// Headless VRMA move compiler & scorer for Nova.
// Usage: echo '{"poses":[...], "loop":false}' | node theater/scripts/build-move.mjs
// Prints JSON: { vrma_base64, seconds, looks, score } to stdout.
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, '../..');
const require = createRequire(import.meta.url);

// Minimal browser globals for headless evaluation of theater/src/nova/moves/.
if (typeof globalThis.self === 'undefined') globalThis.self = globalThis;
if (typeof globalThis.performance === 'undefined') {
  globalThis.performance = { now: () => Number(process.hrtime.bigint() / 1_000_000n) };
}

async function main() {
  const chunks = [];
  for await (const c of process.stdin) chunks.push(c);
  const raw = Buffer.concat(chunks).toString('utf8').trim();
  if (!raw) throw new Error('Expected move spec JSON on stdin');
  const spec = JSON.parse(raw);

  const { buildVrma } = await import('../src/nova/moves/index.js');
  const scoreMod = await import('../src/nova/moves/score.js').catch(() => null);

  const built = await buildVrma(spec, {
    readVrm: () => {
      try {
        return readFileSync(resolve(repoRoot, 'assets/avatars/default.vrm'));
      } catch {
        return null;
      }
    },
  });

  const vrmaBuf = built?.vrma instanceof Uint8Array
    ? Buffer.from(built.vrma)
    : Buffer.from(built?.buffer ?? []);
  const score = scoreMod?.scoreMove && built?.tracks ? scoreMod.scoreMove(built.tracks) : (built?.score ?? {});
  process.stdout.write(JSON.stringify({
    vrma_base64: vrmaBuf.toString('base64'),
    seconds: built?.seconds ?? spec.seconds ?? 3.0,
    looks: built?.looks ?? [],
    score,
  }) + '\n');
}

main().catch((err) => {
  process.stderr.write(String(err?.stack || err) + '\n');
  process.exit(1);
});
