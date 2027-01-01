import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
const { describe, splitAnswer } = createRequire(import.meta.url)('../src/ui/thoughts.js');
const look = (kind, data) => describe({ kind, data });

test('a decision says what she did and why', () => {
  const d = look('operator_decision', { action: { Ignore: 'not_addressed' }, scores: { addressed_to_nova: 0.2, turn_complete: 0.85 }, model: 'local', fallback_reason: null });
  assert.deepEqual([d.group, d.text], ['decisions', 'Ignore: not addressed']);
  assert.deepEqual(d.fields, [['Talking to her', '20%'], ['Finished talking', '85%'], ['Decided by', 'local']]);
});

test('a reply shows the memories it was built on', () => {
  const d = look('reply', { text: 'Cats.', memories: [{ text: 'has a cat', distance: 0.37 }], past_turns: [], skills: ['conversation'], lines: [{ emotion: 'happy', text: 'Cats.' }], timings: { speaker_s: 3.922, embed_ms: 5, speaker_tokens: [1, 2] } });
  const f = Object.fromEntries(d.fields);
  assert.deepEqual(f['Facts she looked up'], ['has a cat  (distance 0.37)']);
  assert.equal(f.Time, 'speaker 3.92 s, embed 5 ms');
  assert.ok(!('Earlier talks she looked up' in f));
});

test('model calls keep thoughts apart from the answer', () => {
  assert.deepEqual(splitAnswer({ answer: '<think>hm</think>\nHi.', reasoning: 'first' }), { reasoning: 'first\n\nhm', answer: 'Hi.' });
  assert.deepEqual(splitAnswer({ answer: '<think>cut off', reasoning: '' }), { reasoning: 'cut off', answer: '' });
  assert.equal(look('model_call', { job: 'Speaking', end: 'stopped', answer: 'Well' }).text, 'Stopped. Well');
  assert.deepEqual([look('model_call', { job: 'Speaking', end: 'failed', error: 'no room' }).group, look('model_call', { end: 'failed', error: 'no room' }).text], ['problems', 'no room']);
});

test('unknown or empty events do not break the list', () => {
  for (const kind of ['user_turn', 'operator_decision', 'reply', 'thought', 'goal_update', 'opinion_update', 'episode_summary', 'self_wrong', 'situation_change', 'reaction', 'echo_dropped', 'repeat_cut', 'reply_late', 'turn_cancel', 'computer_action', 'avatar_state', 'body_move', 'llm_error', 'error', 'model_call', 'something_new'])
    assert.equal(typeof look(kind, {}).text, 'string', kind);
});
