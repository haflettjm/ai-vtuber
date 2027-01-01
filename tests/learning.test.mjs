import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const EVIL = '<img src=x onerror="hit()"><script>hit()</script>';
const TAGS = ['div', 'span', 'p', 'button', 'details', 'summary', 'pre', 'ul', 'li', 'h2', 'h3', 'b', 'form', 'label', 'input', 'small', 'iframe', 'canvas'];

/** Just enough of a browser. Setting HTML is an error, and so is an element the page has no use for. */
class Node {
  constructor(tag) { Object.assign(this, { tag, kids: [], on: {}, className: '', hidden: false, disabled: false, open: false, checked: false, value: '', type: '', name: '', maxLength: 0, dataset: {}, tabIndex: 0 }); if (tag === 'iframe') Object.assign(this, { src: '', title: '', contentWindow: { sent: [], postMessage(m, to) { assert.equal(to, 'http://nova'); this.sent.push(m); } } }); }
  set innerHTML(_) { throw new Error('innerHTML'); }
  set outerHTML(_) { throw new Error('outerHTML'); }
  insertAdjacentHTML() { throw new Error('insertAdjacentHTML'); }
  get textContent() { return this.kids.map((k) => (typeof k === 'string' ? k : k.textContent)).join(''); }
  set textContent(t) { this.kids = [String(t)]; }
  get classList() { return { add: (c) => { this.className += ` ${c}`; }, remove: (c) => { this.className = this.className.replace(` ${c}`, ''); } }; }
  append(...k) { this.kids.push(...k.map((x) => (x instanceof Node ? x : String(x)))); }
  replaceChildren(...k) { this.kids = []; this.append(...k); }
  addEventListener(name, f) { this.on[name] = f; }
  dispatchEvent(e) { for (const n of everything()) if (n !== this && n.on[e.type] && n.all().includes(this)) n.on[e.type](e); }
  get isConnected() { return true; }
  getContext() { return webgl ? {} : null; }
  setAttribute(k, v) { assert.ok(!/^on|href|src|style/i.test(k), k); this[k] = v; }
  focus() {}
  querySelector(q) { return q === '.stages iframe' ? this.all().find((n) => n.tag === 'iframe') ?? null : null; }
  contains() { return false; }
  all() { return [this, ...this.kids.flatMap((k) => (k instanceof Node ? k.all() : []))]; }
}

let webgl = true, everything = () => [];
const card = (more = {}) => ({
  id: 'e1', kind: 'skill', state: 'staged', created: 1, title: EVIL, changes: [EVIL], why: EVIL, lesson: EVIL, wants: EVIL, diff: `- old\n+ ${EVIL}`,
  evidence: { wall: 1, who: 'You', said: EVIL, nova: EVIL, signals: [{ text: 'You cut her off', said: EVIL }] },
  replies: [{ about: 'The moment that went wrong', said: EVIL, before: EVIL, after: EVIL, liked: 'the new one' }, { about: 'Test line', said: EVIL, before: 'a', after: 'b', liked: '' }],
  scores: [{ name: 'Short', text: EVIL, better: 1 }], others: [EVIL], tokens: 5, stale: false, ...more,
});
const data = (more = {}) => ({
  status: { on: true, phase: 'resting', idle_run: false, line: '', tokens: 0, calls: 0, staged: 0, warning: EVIL, idle_tokens_today: 0, idle_tokens_most: 9, last: { started: 1, looked_at: 1, staged: 1, idle: false, how: 'failed', error: EVIL, notes: [EVIL], spent: { prompt_tokens: 3, completion_tokens: 4 } } },
  proposals: [], own: [], lessons: [], settings: { reviewer: 'off', address: EVIL, model: EVIL, idle: false }, service: EVIL, no_service: null, idle_after_min: 20, idle_every_h: 6, ...more,
});

async function page(state, answer = () => ({})) {
  const byId = {}, posts = [], get = (id) => (byId[id] ??= new Node('div'));
  const tabs = ['suggestions', 'lessons', 'settings', 'emotes'].map((s) => Object.assign(get(`tab-${s}`), { dataset: { shelf: s } }));
  const all = () => Object.values(byId).flatMap((n) => n.all());
  everything = all;
  const heard = [];
  const document = {
    hidden: false, getElementById: get,
    createElement: (tag) => { assert.ok(TAGS.includes(tag), `made a <${tag}>`); return new Node(tag); },
    querySelectorAll: (q) => (q === '[role=tab]' ? tabs : all().filter((n) => n.tag === 'button' && n.className.split(' ').includes('act'))),
  };
  const fetch = async (path, o) => {
    if (!o?.method) return { ok: true, json: async () => structuredClone(path.endsWith('status') ? state.status : state) };
    assert.equal(o.headers['x-vtuber'], '1');
    posts.push([path, JSON.parse(o.body)]);
    const [ok, v] = await answer(path) ?? [true, {}];
    return { ok, status: ok ? 200 : 409, json: async () => v };
  };
  const ctx = vm.createContext({ document, fetch, location: { hash: '', origin: 'http://nova' }, window: { addEventListener: (_, f) => heard.push(f), removeEventListener() {} }, Event: class { constructor(type) { this.type = type; } }, history: { replaceState() {} }, setTimeout() {}, structuredClone, hit: () => { throw new Error('hit'); } });
  vm.runInContext(fs.readFileSync(new URL('../src/ui/learning.js', import.meta.url), 'utf8'), ctx);
  await new Promise((r) => setImmediate(r));
  const button = (name) => all().filter((n) => n.tag === 'button' && n.textContent === name);
  const stages = () => all().filter((n) => n.tag === 'iframe');
  /** What one of the two stages tells the page. */
  const tell = (stage, m, origin = 'http://nova') => heard.forEach((f) => f({ origin, source: stage.contentWindow, data: m }));
  return { get, posts, button, stages, tell, text: () => get('panel').textContent, tab: (i) => tabs[i].onclick(), settle: () => new Promise((r) => setImmediate(r)) };
}

test('hostile text in a suggestion, a lesson and a setting stays text', async () => {
  const p = await page(data({
    proposals: [card(), card({ id: 'e2', state: 'approved' }), { id: 'e3', kind: EVIL, state: 'staged', created: 1 }, { id: 'e4', kind: 'constructor', state: 'staged', created: 1 }],
    own: [{ file: `${EVIL}.md`, proposal: 'e2', covers: true, newer: EVIL }, { file: `${EVIL}.md`, proposal: null, covers: true, newer: null }],
    lessons: [{ id: 1, skill: EVIL, text: EVIL, created: 1, outcome: `failed: ${EVIL}` }],
  }));
  assert.ok(p.text().includes(EVIL) && p.text().includes('cannot show'));
  assert.ok(p.get('run').textContent.includes(`It did not work: ${EVIL}`));
  p.tab(1);
  assert.ok(p.text().includes(EVIL));
  p.tab(2);
  assert.ok(p.text().includes(EVIL) && p.text().includes('what other people said in calls'));
});

test('an empty page says what will appear, and learning is off at first', async () => {
  const d = data();
  Object.assign(d.status, { on: false, last: null, warning: null });
  const p = await page(d);
  assert.match(p.text(), /Nothing waits for you\. She looks at replies that you corrected/);
  assert.match(p.get('run').textContent, /Learning is off/);
  assert.equal(p.button('Learn now').length, 0);
});

test('a double click counts once, and an error shows what is true now', async () => {
  const d = data({ proposals: [card()] });
  let go;
  const p = await page(d, () => new Promise((r) => { go = r; }));
  const [approve] = p.button('Approve');
  approve.on.click(); approve.on.click(); p.button('Reject')[0].on.click();
  assert.equal(p.posts.length, 1);
  assert.ok(approve.disabled);
  d.proposals = [card({ stale: true })];
  go([false, { error: 'gaming.md changed since' }]);
  await p.settle(); await p.settle();
  assert.equal(p.get('note').textContent, 'gaming.md changed since');
  assert.equal(p.button('Approve').length, 0, 'it no longer fits');
  assert.equal(p.button('Reject').length, 1);
});

const move = (more = {}) => ({
  id: 'm1', kind: 'motion', state: 'staged', created: 1, title: 'How she moves', changes: [EVIL], why: EVIL, lesson: EVIL, diff: `- old\n+ ${EVIL}`, others: [EVIL], tokens: 5, stale: false,
  clips: [{ about: EVIL, liked: false, old: { poses: [1] }, new: { poses: [2] }, old_numbers: EVIL, new_numbers: '4 s', verdict: null }, { about: 'waves', liked: true, old: {}, new: {}, old_numbers: '3 s', new_numbers: '4 s', verdict: null }], ...more,
});

test('a change to her moves is approved only after both clips of a pair were watched', async () => {
  const d = data({ stage: '/embed/#clips', proposals: [move()], lessons: [{ id: 1, skill: 'body moves', text: 'x', created: 1, outcome: 'approved: of the clips the owner watched, 1 better, 0 worse, 0 no different' }] });
  const p = await page(d, () => [true, {}]);
  assert.ok(p.text().includes(EVIL));
  const [approve] = p.button('Approve'), [better] = p.button('Better');
  assert.ok(approve.disabled && better.disabled && p.stages().length === 0, 'nothing is loaded before it is wanted');
  p.button('Play both')[0].on.click();
  const [now, next] = p.stages();
  assert.equal(now.src, '/embed/#clips');
  p.tell(now, { type: 'nova-clip-ready' });
  assert.equal(now.contentWindow.sent.length, 0, 'they start together');
  p.tell(next, { type: 'nova-clip-ready' });
  let { name } = now.contentWindow.sent[0];
  assert.deepEqual([now.contentWindow.sent[0].spec, next.contentWindow.sent[0].spec], [{ poses: [1] }, { poses: [2] }]);
  p.tell(now, { type: 'nova-clip-over', name, finished: true });
  p.tell(next, { type: 'nova-clip-over', name, finished: false });
  assert.match(p.text(), /cut short\. Press Play both again/);
  p.button('Play both')[0].on.click();
  name = now.contentWindow.sent[1].name;
  p.tell(now, { type: 'nova-clip-over', name, finished: true });
  p.tell(next, { type: 'nova-clip-over', name: 'clip_0', finished: true });
  p.tell(next, { type: 'nova-clip-over', name, finished: true }, 'http://elsewhere');
  p.tell({ contentWindow: {} }, { type: 'nova-clip-over', name, finished: true });
  assert.ok(better.disabled, 'only one of them was seen to its end');
  p.tell(next, { type: 'nova-clip-over', name, finished: true });
  assert.ok(!better.disabled && approve.disabled && p.button('Better')[1].disabled);
  await better.on.click();
  assert.deepEqual(p.posts[0], ['/learning/watched', { id: 'm1', pair: 0, verdict: 'better' }]);
  assert.ok(!approve.disabled && better['aria-pressed'] === 'true');
  assert.equal(p.stages()[0], now, 'the stages stay loaded');
  p.tab(1);
  assert.match(p.text(), /how she moves.*you approved the change\. Of the clips you watched, 1 better/);
});

test('without 3D graphics or a stage there is a reason and no Approve', async () => {
  webgl = false;
  try {
    const p = await page(data({ stage: '/embed/#clips', proposals: [move()] }));
    assert.match(p.text(), /cannot show 3D graphics \(WebGL\).*Approving is not possible/);
    assert.deepEqual([p.button('Approve').length, p.button('Play both').length, p.button('Reject').length], [0, 0, 1]);
  } finally { webgl = true; }
  const p = await page(data({ stage: null, proposals: [move()] }));
  assert.match(p.text(), /3D stage is not installed.*Build the stage/);
  assert.doesNotMatch(p.text(), /another browser/);
  assert.equal(p.button('Approve').length, 0);
});

test('the emotes page says what lands, how sure she is, and asks before it starts over', async () => {
  const item = (emote, verdict, sure) => ({ emote, moment: 'joking', verdict, sure, shown: 9, responses: 4, clear: 3 });
  const p = await page(data({ emotes: { on: true, paused: false, half_life_days: 30, items: [item('dance', 'lands', 'sure'), item(EVIL, 'rests', 'fairly'), item('nod', 'open', 'not_yet')] } }));
  p.tab(3);
  assert.match(p.text(), /These landdance, while joking: sure\. Shown 9 times, 4 responses, 3 of them clearly about it\./);
  assert.ok(p.text().includes(EVIL) && p.text().includes('Not sure yet (1)') && p.text().includes('may be about her words'));
  p.button('Start over')[0].on.click();
  assert.equal(p.posts.length, 0);
  p.button('Forget all of this?')[0].on.click();
  await p.settle();
  assert.deepEqual(p.posts, [['/learning/emotes/reset', {}]]);
});

test('the emotes page says when it is empty, off, paused or closed', async () => {
  const of = async (emotes) => { const p = await page(data({ emotes })); p.tab(3); return p.text(); };
  const none = { on: true, paused: false, half_life_days: 30, items: [] };
  assert.match(await of(none), /Nothing yet/);
  assert.match(await of({ ...none, on: false }), /switched off/);
  assert.match(await of({ ...none, paused: true }), /under 18/);
  assert.match(await of(null), /Is her brain on/);
});

test('a rule from her emotes shows what the owner said instead of a talk', async () => {
  const p = await page(data({ proposals: [card({ learned_from: ['You liked the dance while joking, 3 of 4 times that you said something about it.'] })] }));
  assert.ok(p.text().includes('You liked the dance while joking') && !p.text().includes('What happened'));
});
