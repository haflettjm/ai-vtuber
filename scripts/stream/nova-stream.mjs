#!/usr/bin/env node
// Lightweight TikTok LIVE / Twitch event bridge for Nova.
// Sends normalized JSON events to POST /stream/event with x-vtuber: 1.
//
// Usage:
//   node scripts/stream/nova-stream.mjs --demo-battle
//   node scripts/stream/nova-stream.mjs --port 8765 < events.jsonl
import readline from 'node:readline';

const args = process.argv.slice(2);
const portIdx = args.indexOf('--port');
const port = portIdx >= 0 ? args[portIdx + 1] : (process.env.NOVA_UI_PORT || '8765');
const endpoint = `http://127.0.0.1:${port}/stream/event`;

async function send(ev) {
  const res = await fetch(endpoint, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify(ev),
  });
  const body = await res.text();
  if (!res.ok) {
    console.error(`[nova-stream] HTTP ${res.status}: ${body}`);
    return;
  }
  console.log(`[nova-stream] ${ev.kind} -> ${body}`);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function demoBattle() {
  console.log(`[nova-stream] Running demo TikTok PK battle against ${endpoint}`);
  await send({ kind: 'battle_start', opponent: 'ShadowVT', duration_s: 60 });
  await sleep(1500);
  await send({ kind: 'chat', author: 'mira', platform: 'tiktok', text: 'we are cooking them let us go' });
  await sleep(1500);
  await send({ kind: 'gift', author: 'kai', platform: 'tiktok', gift_name: 'Rose', diamonds: 1, repeat_count: 5, combo_done: true });
  await sleep(1500);
  await send({ kind: 'battle_challenge', goal: 'Hit 1000 likes', target: 1000, progress: 0, remaining_s: 20 });
  await sleep(1500);
  await send({ kind: 'battle_powerup', powerup: 'boosting_glove', ours: true, duration_s: 20, multiplier: 3 });
  await send({ kind: 'gift', author: 'nova_simp_99', platform: 'tiktok', gift_name: 'Galaxy', diamonds: 1000, repeat_count: 1, combo_done: true });
  await sleep(2000);
  await send({ kind: 'battle_score', our_score: 3200, opponent_score: 3500 });
  await sleep(2000);
  await send({ kind: 'battle_end', outcome: 'win' });
}

if (args.includes('--demo-battle')) {
  demoBattle().catch((err) => {
    console.error(err);
    process.exit(1);
  });
} else {
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  rl.on('line', (line) => {
    const t = line.trim();
    if (!t) return;
    try {
      void send(JSON.parse(t));
    } catch (err) {
      console.error('[nova-stream] Invalid JSON line:', err.message);
    }
  });
}
