import { test } from 'node:test';
import assert from 'node:assert/strict';
import { claim, createHistory } from '../src/ui/history.js';

const user = (id, text, wall = id) => ({ id, session: 's', wall, role: 'user', name: 'Sam', text, lines: [{ text }], interrupted: false });
const nova = (id, text, wall = id) => ({ ...user(id, text, wall), role: 'nova', name: '' });
const live = (role, text, wall, who = 'Sam') => ({ role, who, text, wall });

/** A page without a browser, and a server that keeps turns in an array. */
function setup(rows, limit = 3) {
  const list = [], asked = [];
  const view = {
    live: () => list.filter(m => m.id == null),
    own: (m, t) => { m.id = t.id; }, drop: m => { list.splice(list.indexOf(m), 1); },
    add(t, fresh) {
      let at = list.length;
      while (at && !(list[at - 1].id != null ? list[at - 1].id < t.id : list[at - 1].wall <= t.wall)) at--;
      list.splice(at, 0, { ...t, fresh });
    },
    update() {}, clear() { for (let i = list.length; i--;) if (list[i].id != null) list.splice(i, 1); },
    steady: change => change(), session() {}, show: s => { view.state = s; },
  };
  const page = async before => {
    asked.push(before);
    if (page.broken) throw new Error('down');
    const all = rows.filter(t => before == null || t.id < before), turns = all.slice(-limit);
    return { turns, next: all.length > limit ? turns[0].id : null, newest: turns.at(-1)?.id ?? null, session: 's' };
  };
  return { list, view, page, asked, rows, history: createHistory(view, page), ids: () => list.map(m => m.id ?? m.text) };
}

test('one saved turn takes over all the live messages it was made of', () => {
  const said = [live('user', 'not for her', 1), live('user', 'hi my name is', 2), live('user', 'Sam', 3), live('user', 'later', 9)];
  assert.deepEqual(claim(user(1, 'hi my name is Sam', 4), said), { hits: [said[1], said[2]], whole: true });
  assert.equal(claim(user(1, 'oh hi my name is Sam', 4), said).whole, false);
  assert.deepEqual(claim(user(1, 'something else', 4), said), { hits: [], whole: false });
  const two = [live('user', 'hey', 1, 'Al'), live('user', 'yo', 2, 'Bo')];
  assert.equal(claim(user(1, 'Al: hey Bo: yo', 3), two).whole, true);
  assert.deepEqual(claim(user(1, 'hey', 5000), two).hits, [], 'said long ago');
  const same = [live('nova', 'Hm.', 1), live('nova', 'Hm.', 2)];
  assert.deepEqual(claim(nova(1, 'Hm.', 3), same).hits, [same[0]]);
});

test('goes back to the start, a page at a time', async () => {
  const p = setup([1, 2, 3, 4, 5, 6, 7].map(i => user(i, 't' + i)));
  await p.history.sync();
  assert.deepEqual(p.ids(), [5, 6, 7]);
  assert.equal(await p.history.older(), true);
  assert.equal(await p.history.older(), true);
  assert.deepEqual(p.ids(), [1, 2, 3, 4, 5, 6, 7]);
  assert.equal(p.view.state.more, false);
  assert.equal(await p.history.older(), false);
});

test('live messages are not repeated, and turns missed while away are added in place', async () => {
  const p = setup([user(1, 'old')]);
  await p.history.sync();
  p.list.push(live('user', 'hello', 10), live('user', 'ignored', 11), live('nova', 'hi!', 12));
  p.rows.push(user(2, 'hello', 10.5), nova(3, 'hi!', 13));
  await p.history.sync();
  assert.deepEqual(p.ids(), [1, 2, 'ignored', 3]);
  for (let i = 4; i <= 14; i++) p.rows.push(user(i, 'missed ' + i, 20 + i)); // More than a page.
  p.list.push(live('user', 'missed 14', 33.5));
  await p.history.sync();
  assert.deepEqual(p.ids(), [1, 2, 'ignored', 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
});

test('a page that was trimmed loads the same turns again, once', async () => {
  const p = setup([1, 2, 3, 4, 5, 6].map(i => user(i, 't' + i)), 6);
  await p.history.sync();
  p.list.splice(0, 3);
  p.history.forget([1, 2, 3]);
  await p.history.sync();
  assert.deepEqual(p.ids(), [4, 5, 6]);
  await p.history.older();
  assert.deepEqual(p.ids(), [1, 2, 3, 4, 5, 6]);
});

test('starts over when the conversations were forgotten, and can try again after a failure', async () => {
  const p = setup([7, 8, 9].map(i => user(i, 't' + i)));
  p.page.broken = true;
  await p.history.sync();
  assert.equal(p.view.state.failed, 'sync');
  p.page.broken = false;
  await p.history.retry();
  assert.deepEqual([p.ids(), p.view.state.failed], [[7, 8, 9], '']);
  p.rows.splice(0, 3, user(1, 'new'));
  await p.history.sync();
  assert.deepEqual(p.ids(), [1]);
});

test('the page says that it is loading until the first answer', async () => {
  const { view, history } = setup([user(1, 'hi')]);
  const first = history.sync();
  assert.equal(view.state.busy, true);
  await first;
  assert.equal(view.state.busy, false);
});
