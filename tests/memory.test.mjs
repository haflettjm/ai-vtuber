import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const EVIL = '<img src=x onerror="hit()"><script>hit()</script>';

/** Just enough of a browser. Setting HTML is an error. */
class Node {
  constructor(tag) { Object.assign(this, { tag, kids: [], on: {}, className: '', hidden: false, disabled: false, checked: false, type: '', value: '', placeholder: '', maxLength: 0, min: 0, max: 0, tabIndex: 0, dataset: {}, onclick: null }); }
  set innerHTML(_) { throw new Error('innerHTML'); }
  get textContent() { return this.kids.map((k) => (typeof k === 'string' ? k : k.textContent)).join(''); }
  set textContent(t) { this.kids = [String(t)]; }
  get children() { return this.kids.filter((k) => k instanceof Node); }
  get classList() { return { add: (c) => { this.className += ` ${c}`; }, remove: (c) => { this.className = this.className.replace(` ${c}`, ''); } }; }
  append(...k) { this.kids.push(...k.map((x) => (x instanceof Node ? x : String(x)))); }
  prepend(...k) { this.kids.unshift(...k); }
  replaceChildren(...k) { this.kids = []; this.append(...k); }
  addEventListener(name, f) { this.on[name] = f; }
  setAttribute(k, v) { assert.ok(!/^on|href|src/i.test(k), k); this[k] = v; }
  focus() {}
  contains() { return false; }
  all() { return [this, ...this.children.flatMap((k) => k.all())]; }
}

const fact = (id, more = {}) => ({ id, text: `fact ${id}`, kind: 'other', importance: 5, pinned: false, freshness: 1, heard_from: 'Robin', first_hand: false, strength: 1, recalls: 0, last_recall: 0, about: 1, past: [], ...more });
const who = (id, name, more = {}) => ({ id, kind: 'person', name, owner: false, names: [], accounts: [`mumble:${name}`], told_by: ['Robin'], met: 1, last_seen: 5, notes: [], open: [], alike: [], ...more });
const data = (more = {}) => ({ facts: [], who: [], kinds: ['likes', 'other'], wrong: [], opinions: [], undo: null, diary: [], lore: [], people: [], talks: 0, half_life_days: 30, story: '', ...more });

async function page(state, answer = () => ({})) {
  const ids = {}, posts = [], root = new Node('root');
  const tabs = ['facts', 'people', 'things', 'tidy', 'try'].map((s) => Object.assign(new Node('button'), { dataset: { shelf: s } }));
  for (const id of ['panel', 'note', 'undo']) root.append(ids[id] = new Node('div'));
  const document = { activeElement: {}, getElementById: (id) => ids[id] ?? root.all().find((n) => n.id === id) ?? null, createElement: (tag) => { const n = new Node(tag); n.id = ''; return n; }, querySelectorAll: () => tabs };
  const fetch = async (path, o) => {
    if (!o?.method) return { ok: true, json: async () => structuredClone(path === '/memory/data' ? state : answer(path)) };
    assert.equal(o.headers['x-vtuber'], '1');
    posts.push([path, JSON.parse(o.body)]);
    const v = answer(path, true);
    return { ok: !v.error, status: v.error ? 400 : 200, json: async () => v };
  };
  const ctx = vm.createContext({ document, fetch, location: { hash: '' }, history: { pushState() {} }, addEventListener() {}, setTimeout() {}, clearTimeout() {}, structuredClone });
  vm.runInContext(fs.readFileSync(new URL('../src/ui/memory.js', import.meta.url), 'utf8'), ctx);
  const settle = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)); };
  await settle();
  const press = async (name, nth = 0) => { const b = root.all().filter((n) => n.tag === 'button' && n.textContent === name)[nth]; assert.ok(b, `no button ${name}`); (b.onclick ?? b.on.click)({ target: b }); await settle(); };
  return { ids, posts, press, root, settle, tab: async (s) => { tabs.find((t) => t.dataset.shelf === s).onclick(); await settle(); }, text: () => ids.panel.textContent, all: (tag) => ids.panel.all().filter((n) => n.tag === tag) };
}

test('hostile names and facts stay text on every shelf', async () => {
  const p = await page(data({
    facts: [fact(1, { text: EVIL, heard_from: EVIL, past: [{ text: EVIL, why: EVIL, until: 1 }] })],
    who: [who(1, EVIL, { names: [{ name: EVIL, how: 'nickname' }], notes: [EVIL], open: [{ id: 1, text: EVIL, kind: 'feeling', wall: 1, due: 0 }] })], undo: { label: EVIL, wall: 1 },
  }), () => ({ running: false, made: 1, note: EVIL, proposals: [{ id: 1, action: 'drop', facts: [1], before: [EVIL], text: '', why: EVIL }] }));
  assert.ok(p.text().includes(EVIL) && p.ids.undo.textContent.includes(EVIL));
  await p.tab('people');
  await p.press(EVIL);
  assert.ok(p.text().includes('To ask about next time'));
  await p.tab('tidy');
  assert.ok(p.text().includes(EVIL));
});

test('several facts are changed in one request', async () => {
  const p = await page(data({ facts: [fact(1), fact(2), fact(3)], who: [who(1, 'Robin')] }));
  for (const box of p.all('input').filter((n) => n.type === 'checkbox').slice(0, 2)) { box.checked = true; box.on.change(); }
  await p.press('Pin');
  assert.deepEqual(p.posts, [['/memory/facts', { ids: [1, 2], do: 'pin' }]]);
});

test('an open form keeps what was typed when something else is changed or searched', async () => {
  const p = await page(data({ facts: [fact(1), fact(2)], who: [who(1, 'Robin')] }));
  await p.press('Edit');
  p.all('textarea')[0].value = 'half a thought';
  const search = p.all('input').find((n) => n.type === 'search');
  search.value = 'fact'; search.on.input();
  assert.equal(p.all('textarea')[0].value, 'half a thought');
  await p.press('Mark as wrong');
  assert.equal(p.posts.length, 1);
  assert.equal(p.all('textarea')[0].value, 'half a thought');
  await p.press('Cancel');
  assert.equal(p.all('textarea').length, 0);
});

test('a fact that a search hides is not changed with the chosen ones', async () => {
  const p = await page(data({ facts: [fact(1), fact(2)], who: [who(1, 'Robin')] }));
  for (const box of p.all('input').filter((n) => n.type === 'checkbox')) { box.checked = true; box.on.change(); }
  const search = p.all('input').find((n) => n.type === 'search');
  search.value = 'fact 2'; search.on.input();
  await p.press('Pin');
  assert.deepEqual(p.posts, [['/memory/facts', { ids: [2], do: 'pin' }]]);
});

test('forgetting a person needs the word', async () => {
  const p = await page(data({ facts: [fact(1)], who: [who(1, 'Robin')] }));
  await p.tab('people');
  await p.press('Robin');
  await p.press('Forget everything');
  const form = p.all('form')[0], word = p.all('input')[0];
  await form.on.submit({ preventDefault() {} });
  assert.equal(p.posts.length, 0);
  word.value = 'forget';
  await form.on.submit({ preventDefault() {} });
  assert.deepEqual(p.posts, [['/memory/who/forget', { id: 1, sure: 'forget' }]]);
});

test('a refused change says why and proposals wait for a click', async () => {
  const p = await page(data(), (path, post) => post ? { error: 'those proposals are gone' } : { running: false, made: 1, note: '', proposals: [{ id: 4, action: 'merge', facts: [1, 2], before: ['a', 'b'], text: 'ab', kind: 'other', importance: 5, heard_from: '', why: 'same' }] });
  await p.tab('tidy');
  assert.equal(p.posts.length, 0);
  await p.press('Accept');
  assert.deepEqual(p.posts, [['/memory/tidy/accept', { ids: [4] }]]);
  assert.equal(p.ids.note.textContent, 'Those proposals are gone.');
});
