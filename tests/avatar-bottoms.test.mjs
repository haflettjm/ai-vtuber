import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../src/ui/avatar.js', import.meta.url), 'utf8');
const start = source.indexOf('function bottomsUpdate(');
const end = source.indexOf('\nfunction renderWardrobeUI(', start);
assert.ok(start >= 0 && end > start, 'composite bottoms helper exists');
const update = runInNewContext(`(${source.slice(start, end)})`);
const fixture = [
  { key: 'bottom_undies', type: 'select', osc_param: 'bottoms', options: [
    { id: 'none', osc_value: 0 }, { id: 'briefs', osc_value: 1 }, { id: 'frilly', osc_value: 2 },
  ] },
  { key: 'shorts', type: 'toggle', osc_param: 'shorts' },
];
// Round-trip JSON to compare ordinary objects across the VM boundary.
const plain = v => JSON.parse(JSON.stringify(v));

test('none atomically disables shorts and underwear; selecting underwear restores a valid style', () => {
  const calls = [];
  let lastStyle = 'briefs';
  const send = (state, mode, style) => {
    const change = update(fixture, state, { bottom_undies: 'frilly' }, mode, style, lastStyle);
    if (change.values.bottom_undies !== 'none') lastStyle = change.values.bottom_undies;
    calls.push(plain({ expected_active_id: 'fixture', ...change }));
    return { ...state, ...change.values };
  };
  let state = { shorts: true, bottom_undies: 'briefs' };
  state = send(state, 'none');
  assert.deepEqual(plain(state), { shorts: false, bottom_undies: 'none' });
  assert.deepEqual(calls[0], { expected_active_id: 'fixture', values: { shorts: false, bottom_undies: 'none' }, osc: [
    { param: 'shorts', kind: 'bool', value: false }, { param: 'bottoms', kind: 'int', value: 0 },
  ] });
  state = send(state, 'underwear');
  assert.deepEqual(plain(state), { shorts: false, bottom_undies: 'briefs' });
  state = send(state, 'shorts');
  assert.deepEqual(plain(state), { shorts: true, bottom_undies: 'briefs' });
  state = send(state, 'style', 'frilly');
  assert.deepEqual(plain(state), { shorts: true, bottom_undies: 'frilly' });
  state = send(state, 'underwear-none');
  assert.deepEqual(plain(state), { shorts: true, bottom_undies: 'none' });
  state = send(state, 'underwear');
  assert.deepEqual(plain(state), { shorts: false, bottom_undies: 'frilly' });
});

test('unrelated or incomplete avatar schemas keep their existing controls', () => {
  assert.equal(update([{ key: 'shorts', type: 'toggle' }], {}, {}, 'none'), null);
  assert.equal(update([{ key: 'bottom_undies', type: 'select', options: [{ id: 'none' }] }, fixture[1]], {}, {}, 'none'), null);
});
