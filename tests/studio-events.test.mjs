import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createStudioEvents } from '../src/ui/studio-events.js';

const event = (type, data, wall = 1700000000) => ({ type, data, wall, t: 3.25 });

test('normalizes real input channels and replies without duplicating assembled turns', () => {
  const store = createStudioEvents();
  store.ingest(event('final_text', { text: 'hello', speaker: { name: 'Sam', channel: 'mumble' }, asr_s: 0.4, rtf: 0.2 }));
  store.ingest(event('typed_text', { text: 'typed' }));
  store.ingest(event('chat_message', { text: 'stream', platform: 'twitch', author: 'Bee' }));
  store.ingest(event('user_turn', { text: 'hello', speaker: { channel: 'mumble' } }));
  store.ingest(event('reply', { lines: [{ emotion: 'happy', text: 'Hey!' }, { text: 'How are you?' }], timings: { speaker_s: 0.7, total_s: 1.2 } }));
  const all = store.messages();
  assert.equal(all.length, 4);
  assert.deepEqual(all.map(m => m.source), ['mumble', 'typed', 'chat', 'nova']);
  assert.equal(all[0].author, 'Sam');
  assert.deepEqual(all[0].timings, { asr_s: 0.4, rtf: 0.2 });
  assert.equal(all[2].platform, 'twitch');
  assert.equal(all[3].text, 'Hey!\nHow are you?');
  assert.deepEqual(store.messages('mumble').map(m => m.text), ['hello', 'Hey!\nHow are you?']);
  assert.deepEqual(store.messages('typed').map(m => m.text), ['typed', 'Hey!\nHow are you?']);
  assert.deepEqual(store.messages('made-up'), []);
});

test('does not invent microphone origin or numeric metrics', () => {
  const store = createStudioEvents();
  store.ingest(event('final_text', { text: 'unidentified', asr_s: null, wait_s: 0, rtf: '0.5' }));
  store.ingest(event('perf', { frames: 12, vad_us_avg: 55.5, backlog_ms_max: 0, vad_us_max: NaN }));
  store.ingest(event('speech_end', { ttfa_ms: 100, playback_s: 1.5, filler: false, muted: true }));
  store.ingest(event('speech_viseme', { viseme: 'A', weight: 0.9 }));
  assert.equal(store.messages()[0].source, 'unknown');
  assert.deepEqual(store.messages()[0].timings, { wait_s: 0 });
  const log = store.logs();
  assert.equal(log.length, 3);
  assert.deepEqual(log[1].metrics, { frames: 12, vad_us_avg: 55.5, backlog_ms_max: 0 });
  assert.deepEqual(log[2].metrics, { ttfa_ms: 100, playback_s: 1.5 });
  assert.equal(log[2].muted, true);
});

test('bounds logs and messages, protects snapshots, and clears state', () => {
  const store = createStudioEvents({ messageLimit: 2, logLimit: 2 });
  for (let i = 0; i < 3; i++) {
    store.ingest(event('typed_text', { text: `text ${i}` }, i));
    store.ingest(event('perf', { frames: i }, i));
  }
  assert.deepEqual(store.messages().map(m => m.text), ['text 1', 'text 2']);
  assert.deepEqual(store.logs().map(l => l.metrics.frames), [1, 2]);
  store.logs()[0].metrics.frames = 999;
  store.messages()[0].text = 'changed';
  assert.equal(store.logs()[0].metrics.frames, 1);
  assert.equal(store.messages()[0].text, 'text 1');
  assert.deepEqual(store.ingest(null), { message: null, log: null });
  store.clear();
  assert.deepEqual(store.messages(), []);
  assert.deepEqual(store.logs(), []);
});

test('captures nested avatar telemetry and diagnostics without inventing values', () => {
  const store = createStudioEvents({ logLimit: 2 });
  const sample = { fps: 58.5, dt_avg_ms: 17.1, dt_max_ms: 40, hitches: 0,
    snap_count: 2, visemes_ok: 12, visemes_dropped_stale: 0,
    visemes_dropped_not_speaking: 1, phase: 'speaking', rig_tier: 'full',
    arms_span_deg: 11.5, jaw_open_max: 0.31, peak_vel_deg_s: NaN };
  const warnings = ['pose_snap: 2 snaps (max 5.0 deg on head)', 'low_fps: 12.0'];
  const result = store.ingest(event('avatar_telemetry', { sample, warnings }, 42));
  assert.equal(result.message, null);
  const [entry] = store.logs();
  assert.equal(entry.eventType, 'avatar_telemetry');
  assert.equal(entry.wall, 42);
  assert.equal(entry.phase, 'speaking');
  assert.equal(entry.rig_tier, 'full');
  assert.deepEqual(entry.warnings, warnings);
  assert.deepEqual(entry.metrics, { fps: 58.5, dt_avg_ms: 17.1, dt_max_ms: 40,
    hitches: 0, arms_span_deg: 11.5, snap_count: 2, jaw_open_max: 0.31,
    visemes_ok: 12, visemes_dropped_stale: 0, visemes_dropped_not_speaking: 1 });
  entry.warnings.push('changed');
  assert.deepEqual(store.logs()[0].warnings, warnings, 'returned warnings cannot mutate stored history');

  store.ingest(event('avatar_telemetry', { sample: null, warnings: [null, 7, 'low_fps: 20'] }));
  assert.deepEqual(store.logs()[1].metrics, {});
  assert.deepEqual(store.logs()[1].warnings, ['low_fps: 20']);
  store.ingest(event('avatar_telemetry', { sample: [], warnings: 'bad' }));
  assert.equal(store.logs().length, 2, 'avatar events obey the shared bound');
  assert.deepEqual(store.logs()[1].metrics, {});
  assert.equal('warnings' in store.logs()[1], false);
});
