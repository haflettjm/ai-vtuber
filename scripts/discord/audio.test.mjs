import assert from 'node:assert/strict';
import test from 'node:test';
import { spawn, spawnSync } from 'node:child_process';
import { setTimeout as delay } from 'node:timers/promises';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import prism from 'prism-media';
import { FRAME, Gate, Mixer } from './audio.mjs';
import { Routes } from './routes.mjs';
import { OutgoingAudio, outputMuted, watchOutputMute } from './nova-discord.mjs';

function pcm(v, count = FRAME / 2) { const b = Buffer.alloc(count * 2); for (let i = 0; i < count; i++) b.writeInt16LE(v, i * 2); return b; }

test('mixes two voices and caps backlog', () => {
  const m = new Mixer(); m.push('a', pcm(20000)); m.push('b', pcm(20000));
  assert.equal(m.frame().readInt16LE(0), 32767);
  assert.deepEqual(m.frame(), pcm(0));
  m.push('a', pcm(1, FRAME * 20)); assert.equal(m.sources.get('a').length, FRAME * 10);
});

test('gate retains pre-roll and stops after silence', () => {
  const g = new Gate(16, 2);
  assert.equal(g.feed(pcm(0)), null);
  assert.deepEqual(g.feed(pcm(200)), Buffer.concat([pcm(0), pcm(200)]));
  assert.deepEqual(g.feed(pcm(0)), pcm(0)); assert.deepEqual(g.feed(pcm(0)), pcm(0));
  assert.equal(g.feed(pcm(0)), null);
});

test('output mute clears the player, pending PCM and gate, without muting incoming audio', () => {
  const sent = []; let stops = 0;
  const outgoing = new OutgoingAudio(frame => sent.push(frame), () => {}, () => stops++);
  outgoing.feed(pcm(0));
  outgoing.feed(pcm(70));
  assert.equal(sent.length, 1);
  outgoing.feed(pcm(4, 100)); // incomplete frame must be dropped too
  outgoing.setMuted(true);
  assert.equal(stops, 1);
  assert.equal(outgoing.buffered.length, 0);
  outgoing.feed(pcm(90));
  assert.equal(sent.length, 1);
  const mixer = new Mixer(); mixer.push('guest', pcm(100));
  assert.deepEqual(mixer.frame(), pcm(100));
  outgoing.setMuted(false);
  outgoing.feed(pcm(80));
  assert.deepEqual(sent[1], pcm(80)); // no stale pre-roll or partial frame
});

test('output settings fail closed on invalid and inaccessible files', () => {
  const dir = mkdtempSync(join(tmpdir(), 'nova-mute-'));
  const path = join(dir, 'mutes.json');
  try {
    assert.equal(outputMuted(path), false);
    for (const data of ['{', '[]', '{"discord_output":"false"}', '{"unknown":false}']) {
      writeFileSync(path, data); assert.equal(outputMuted(path), true, data);
    }
    rmSync(path); mkdirSync(path);
    assert.equal(outputMuted(path), true);
  } finally { rmSync(dir, {recursive: true, force: true}); }
});

test('output watcher reloads each service flag independently without new audio', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'nova-mute-'));
  const path = join(dir, 'mutes.json');
  let stops = 0;
  const outgoing = new OutgoingAudio(() => {}, () => {}, () => stops++);
  const timer = watchOutputMute(outgoing, path);
  try {
    writeFileSync(path, '{"local_output":true,"discord_output":true,"mumble_output":false}');
    await delay(85);
    assert.equal(outgoing.muted, true); assert.equal(stops, 1);
    writeFileSync(path, '{"discord_output":false,"mumble_output":true}');
    await delay(85);
    assert.equal(outgoing.muted, false);
  } finally { clearInterval(timer); rmSync(dir, {recursive: true, force: true}); }
});

test('installed standard audio library encodes and decodes a 20ms frame', async () => {
  const e = new prism.opus.Encoder({frameSize: 960, channels: 2, rate: 48000});
  const d = new prism.opus.Decoder({frameSize: 960, channels: 2, rate: 48000});
  const decoded = new Promise((resolve, reject) => { d.once('data', resolve); e.once('error', reject); d.once('error', reject); });
  e.pipe(d); e.write(pcm(200));
  assert.equal((await decoded).length, FRAME);
  e.destroy(); d.destroy();
});

test('missing token fails with one JSON error and no server connection', () => {
  const env = {...process.env}; delete env.DISCORD_BOT_TOKEN;
  const run = spawnSync(process.execPath, [new URL('./nova-discord.mjs', import.meta.url).pathname, '--guild', '123', '--channel', '456'], {env, encoding:'utf8'});
  assert.equal(run.status, 2);
  assert.match(JSON.parse(run.stdout).error, /DISCORD_BOT_TOKEN/);
});

test('PipeWire modules can be created and removed locally', () => {
  const routes = new Routes();
  try {
    routes.open();
    const listing = spawnSync('pactl', ['list', 'short', 'sources'], {encoding:'utf8'});
    assert.equal(listing.status, 0);
    assert.ok(listing.stdout.includes(routes.source));
    assert.ok(listing.stdout.includes(routes.outSource));
  } finally { routes.close(); }
  const after = spawnSync('pactl', ['list', 'short', 'sources'], {encoding:'utf8'});
  assert.ok(!after.stdout.includes(routes.source));
  assert.ok(!after.stdout.includes(routes.outSource));
});


test('local PipeWire routes carry PCM in both directions', {timeout: 10000}, async () => {
  const routes = new Routes();
  let reader;
  try {
    routes.open();
    for (const [sink, source] of [[routes.inSink, routes.source], [routes.sink, routes.outSource]]) {
      const args = ['--raw', '--rate', '48000', '--channels', '2', '--format', 's16'];
      reader = spawn('pw-record', [...args, '--target', source, '-'], {stdio:['ignore','pipe','ignore']});
      const chunks = []; reader.stdout.on('data', b => chunks.push(b));
      await delay(300);
      const tone = Buffer.alloc(48000 * 4);
      for (let i=0; i<48000; i++) { const sample=Math.round(10000*Math.sin(2*Math.PI*440*i/48000)); tone.writeInt16LE(sample,i*4); tone.writeInt16LE(sample,i*4+2); }
      const output = spawnSync('pw-play', [...args, '--target', sink, '-'], {input:tone, timeout:4000});
      assert.equal(output.status, 0);
      await delay(250); reader.kill('SIGTERM');
      const recorded = Buffer.concat(chunks); let peak=0;
      for (let i=0; i+1<recorded.length; i+=2) peak=Math.max(peak,Math.abs(recorded.readInt16LE(i)));
      assert.ok(peak > 500, `source ${source} peak ${peak}`);
      reader = null;
    }
  } finally { reader?.kill('SIGTERM'); routes.close(); }
});
