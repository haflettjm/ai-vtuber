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
  assert.deepEqual(store.messages('typed').map(m => m.text), ['typed'], 'a reply goes with the turn it answers');
  store.ingest(event('reply', { text: 'So quiet here.', proactive: true }));
  assert.equal(store.messages('typed').at(-1).text, 'So quiet here.', 'what she says on her own is in every view');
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

const saved = (id, role, text, more = {}) => ({ id, session: 's', wall: 1700000000 + id, role, name: role === 'user' ? 'Sam' : '', channel: 'typed', to: role === 'nova' ? 'Sam' : null, text, lines: [{ emotion: '', text }], interrupted: false, ...more });

test('joins the saved conversation to the live one without showing a message twice', async () => {
  const { createHistory } = await import('../src/ui/history.js');
  const store = createStudioEvents(), states = [];
  let turns = [saved(1, 'user', 'Good evening'), saved(2, 'nova', 'Hey Sam!')], changes = 0;
  const past = createHistory(store.past(() => changes++, s => states.push(s)), async () => ({ turns, next: null, newest: turns.at(-1)?.id ?? null, session: 's' }));
  store.ingest(event('typed_text', { text: 'Tea or coffee?' }, 1700000003));
  await past.sync();
  assert.deepEqual(store.messages().map(m => m.text), ['Good evening', 'Hey Sam!', 'Tea or coffee?']);
  assert.ok(changes > 0);
  assert.deepEqual(states.at(-1), { busy: false, failed: '', more: false });
  const key = store.messages().at(-1).key;

  store.ingest(event('user_turn', { text: 'Tea or coffee?', speaker: { channel: 'typed' } }));
  store.ingest(event('reply', { text: 'Tea.', turn_id: 4 }, 1700000004));
  turns = [...turns, saved(3, 'user', 'Tea or coffee?'), saved(4, 'nova', 'Tea.')];
  await past.sync();
  await past.sync();
  assert.deepEqual(store.messages().map(m => m.text), ['Good evening', 'Hey Sam!', 'Tea or coffee?', 'Tea.']);
  assert.equal(store.messages()[2].key, key, 'a message keeps its key');
  assert.equal(store.messages('mumble').length, 0);
  assert.equal(store.messages('typed').length, 4);
  assert.equal(store.ingest(event('reply', { text: 'Tea.', turn_id: 4 })).message, null, 'a reply that was already read is not added');

  turns = [...turns, saved(5, 'nova', 'So quiet here.', { to: null })];
  await past.sync();
  assert.deepEqual(store.messages('mumble').map(m => m.text), ['So quiet here.'], 'what she said on her own is in every view');

  turns = [saved(1, 'user', 'Fresh start')];
  await past.sync();
  assert.deepEqual(store.messages().map(m => m.text), ['Fresh start'], 'a forgotten conversation leaves the page');
});

test('keeps problems and unsaved messages when the saved conversation cannot be read', async () => {
  const { createHistory } = await import('../src/ui/history.js');
  const store = createStudioEvents(), states = [];
  const past = createHistory(store.past(() => {}, s => states.push(s)), async () => { throw Object.assign(new Error('off'), { status: 503 }); });
  store.ingest(event('typed_text', { text: 'hello' }));
  store.ingest(event('llm_error', { stage: 'speaker', error: 'refused' }));
  await past.sync();
  assert.deepEqual(store.messages().map(m => m.source), ['typed', 'system']);
  assert.deepEqual(states.at(-1), { busy: false, failed: '', more: false });
});

test('captures allowed avatar expressions, gestures, and custom body moves while skipping speaking flags', () => {
  const store = createStudioEvents();
  store.ingest(event('avatar_state', { allowed: true, cmd: { op: 'expression', emotion: 'teasing' } }, 10));
  store.ingest(event('avatar_state', { allowed: true, cmd: { op: 'gesture', name: 'wave' } }, 11));
  store.ingest(event('avatar_state', { allowed: true, cmd: { op: 'turn', deg: 30 } }, 11.2));
  store.ingest(event('avatar_state', { allowed: true, cmd: { op: 'camera', shot: 'close_up', movement: 'push_in' } }, 11.5));
  store.ingest(event('avatar_state', { allowed: true, cmd: { op: 'speaking', on: true } }, 12));
  store.ingest(event('avatar_state', { allowed: false, cmd: { op: 'gesture', name: 'shrug' } }, 13));
  store.ingest(event('body_move', { about: 'happy jump', name: 'happy_jump' }, 14));
  store.ingest(event('body_move', { emote: 'kind:sway', thought_of_s: 2.5 }, 15));
  store.ingest(event('avatar_telemetry', { sample: { fps: 60, active_vrma: 'shhLean', active_gestures: ['shh', 'dimple'], emotion: 'teasing', fingers_span_deg: 24.5 } }, 16));
  const logs = store.logs();
  assert.equal(logs.length, 7);
  assert.deepEqual(logs.map(l => l.eventType), ['avatar_state', 'avatar_state', 'avatar_state', 'avatar_state', 'body_move', 'body_move', 'avatar_telemetry']);
  assert.deepEqual(logs.slice(0, 6).map(l => l.message), ['Expression: teasing', 'Gesture: wave', 'Turn: 30°', 'Camera: close_up (push_in)', 'happy jump', 'kind:sway']);
  assert.deepEqual(logs[5].metrics, { thought_of_s: 2.5 });
  assert.equal(logs[6].active_vrma, 'shhLean');
  assert.deepEqual(logs[6].active_gestures, ['shh', 'dimple']);
  assert.equal(logs[6].emotion, 'teasing');
  assert.equal(logs[6].metrics.fingers_span_deg, 24.5);
  assert.equal(logs[6].message, 'Clip: shhLean · Gestures: shh, dimple · Face: teasing');
});

test('preserves vocal_tone on final_text messages only when present', () => {
  const store = createStudioEvents();
  store.ingest(event('final_text', { text: 'Nice try.', speaker: { name: 'dawg', channel: 'mumble' }, vocal_tone: 'dry, deadpan' }));
  store.ingest(event('final_text', { text: 'Hey there.', speaker: { name: '5K', channel: 'mumble' } }));
  const [first, second] = store.messages();
  assert.equal(first.vocalTone, 'dry, deadpan');
  assert.equal('vocalTone' in second, false);
});
