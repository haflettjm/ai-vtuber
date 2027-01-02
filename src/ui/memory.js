// Memory page. Everything it shows may hold words of strangers, so it is only ever set as text.
const $ = (id) => document.getElementById(id);
const panel = $('panel');
let all = null, shelf = 'facts', find = '', busy = false;
/** The open person or thing, what the fact list is narrowed to, the chosen facts, and how many rows are shown. */
let open = 0, only = 'all', kindOnly = '', aboutOnly = '', most = 100;
const picked = new Set();
/** Cards with an open form, by key. They stay as they are when the list is drawn again, so nothing typed is lost. */
const editing = new Map();
let tidy = null, tidyPicked = new Set(), tidyTimer = 0;

function el(tag, props = {}, ...kids) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else if (k in n) n[k] = v;
    else n.setAttribute(k, v);
  }
  n.append(...kids.filter((k) => k !== null && k !== undefined && k !== false && k !== ''));
  return n;
}
function say(text, bad = false) {
  if (bad) text = text[0].toUpperCase() + text.slice(1) + (/[.!?]$/.test(text) ? '' : '.');
  $('note').textContent = text; $('note').className = bad ? 'bad' : '';
}

async function ask(path, body, raw = false) {
  const r = await fetch(path, body === undefined ? {} : {
    method: 'POST', headers: { 'x-vtuber': '1', 'content-type': 'application/json' }, body: raw ? body : JSON.stringify(body),
  }).catch(() => { throw new Error('Could not reach Nova. Check that she is running.'); });
  const v = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(v.error || (r.status === 413 ? 'The file is larger than 5 MB.' : `Nova answered ${r.status}`));
  return v;
}
async function load(redraw = true) {
  all = await ask('/memory/data');
  if (aboutOnly && !byId(+aboutOnly)) aboutOnly = '';
  drawUndo();
  if (redraw) draw();
}
/** Sends a change, then shows the new state. Says what went wrong, and keeps the form `key` open if it fails. */
async function change(path, body, done, key) {
  if (busy) { say('One moment, the last change is still being saved.'); return null; }
  busy = true; say('');
  let got = null, bad = null;
  try { got = await ask(path, body); editing.delete(key); } catch (e) { bad = e.message; }
  // Also after an error: what can be undone may be something else now.
  try { await load(!bad); } catch (e) { bad ??= `That worked, but the page could not be refreshed. ${e.message}`; }
  busy = false;
  say(bad ?? done, !!bad);
  refocus();
  if (shelf === 'tidy') tidyAsk();
  return got;
}
/** The button that was used is often gone after a change. */
function refocus() {
  const at = document.activeElement;
  if (!at || at === document.body || ($('undo').hidden && $('undo').contains(at))) panel.focus();
}
/** The open form of a card, if it has one. */
function card(key, box) { box.key = key; return editing.get(key) ?? box; }
function stop(key) { editing.delete(key); draw(); refocus(); }
/** An empty form above the list. Only one at a time. */
function add(edit, what = {}) {
  if (editing.has('new')) return say('Finish or cancel the open form first', true);
  const box = el('div', { className: 'item' });
  box.key = 'new'; $('list').prepend(box); edit(what, box);
}
function drawUndo() {
  const u = all.undo;
  $('undo').hidden = !u;
  if (u) $('undo').replaceChildren(el('span', { textContent: `Last change: ${u.label}, ${when(u.wall)}` }), el('button', { textContent: 'Undo', onclick: () => change('/memory/undo', {}, `Undone: ${u.label}.`) }));
}

function when(s) {
  if (!s) return 'never';
  const d = new Date(s * 1000), time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 86400000);
  return days === 0 ? `today at ${time}` : days === 1 ? `yesterday at ${time}` : d.toLocaleDateString();
}
const times = (n) => n === 1 ? 'once' : `${n} times`;
const fits = (...texts) => !find || texts.join(' ').toLowerCase().includes(find.toLowerCase());

/** Forget asks once more on the same button, so one wrong click loses nothing. */
function forgetButton(act) {
  let sure = false;
  const b = el('button', { className: 'quiet', textContent: 'Forget', onclick: () => {
    if (sure) return act();
    sure = true; b.textContent = 'Really forget?'; b.classList.add('danger');
    setTimeout(() => { sure = false; b.textContent = 'Forget'; b.classList.remove('danger'); }, 4000);
  } });
  return b;
}
function search(label) {
  const box = el('input', { type: 'search', placeholder: label, value: find, 'aria-label': label, oninput: () => { find = box.value; list(); } });
  return box;
}
const p = (text, className = '') => el('p', { textContent: text, className });
const button = (text, onclick, className = '') => el('button', { type: 'button', textContent: text, className, onclick });
const count = (n, one, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
const pickFrom = (label, options, value, onchange) => { const s = el('select', { 'aria-label': label, onchange: () => onchange?.(s.value) }, ...options.map(([v, t]) => el('option', { value: v, textContent: t }))); s.value = value; return s; };
const byId = (id) => all.who.find((w) => w.id === id);
const nameOf = (w) => w.owner ? `${w.name} (you)` : w.name;
const byName = (list) => [...list].sort((a, b) => a.name.localeCompare(b.name));
const SORTS = [['person', 'Person'], ['thing', 'Thing'], ['place', 'Place'], ['group', 'Group']];
const HOW = { misheard: 'misheard', nickname: 'also' };
const shelfOf = (w) => ['person', 'self'].includes(w.kind) ? 'people' : 'things';

/** Whom a fact is about: someone known, nobody, or someone new. */
function aboutPicker(value) {
  const name = el('input', { placeholder: 'Name', maxLength: 40, 'aria-label': 'Name of the new one' });
  const sort = pickFrom('What the new one is', SORTS, 'person');
  const fresh = el('div', { className: 'line', hidden: true }, name, sort);
  const who = pickFrom('Whom or what it is about', [['0', 'Nobody in particular'], ...byName(all.who).map((w) => [String(w.id), nameOf(w)]), ['new', 'Someone or something new']], String(value || 0),
    (v) => { fresh.hidden = v !== 'new'; if (v === 'new') name.focus(); });
  return { who, fresh, get: () => who.value === 'new' ? { new_name: name.value, new_kind: sort.value } : { about: +who.value }, missing: () => who.value === 'new' && !name.value.trim() };
}
const labelled = (text, input) => el('label', {}, text, input);
const check = (text, on) => { const c = el('input', { type: 'checkbox', checked: on }); return [c, el('label', {}, c, text)]; };

function form(fields, save, cancel) {
  return el('form', { className: 'edit', onsubmit: (e) => { e.preventDefault(); save(); }, onkeydown: (e) => { if (e.key === 'Escape') cancel(); } }, ...fields,
    el('div', { className: 'line' }, el('button', { type: 'submit', textContent: 'Save' }), el('button', { type: 'button', className: 'quiet', textContent: 'Cancel', onclick: cancel })));
}
function editFact(f, at) {
  const text = el('textarea', { value: f.text || '', maxLength: 300 });
  const weight = el('input', { type: 'range', min: 1, max: 10, value: f.importance || 7 });
  const shown = el('span', { textContent: weight.value });
  weight.oninput = () => { shown.textContent = weight.value; };
  const kind = pickFrom('Kind', all.kinds.map((k) => [k, k]), f.kind || 'other');
  const vis = pickFrom('Visibility', (all.visibilities || ['sensitive', 'neutral', 'public']).map((v) => [v, v === 'sensitive' ? 'sensitive (1:1 only)' : v === 'public' ? 'public (stream ok)' : 'neutral (groups ok)']), f.visibility || 'neutral');
  const about = aboutPicker(f.about);
  const [pin, pinLabel] = check('Pinned (never fades, only you can change it)', !!f.pinned);
  editing.set(at.key, at);
  at.replaceChildren(form([labelled('Fact', text), el('div', { className: 'line' }, labelled('About', about.who), labelled('Kind', kind), labelled('Visibility', vis)), about.fresh, el('div', { className: 'line' }, labelled('Importance', weight), shown, pinLabel)],
    () => {
      if (about.missing()) return say('Give the new one a name', true);
      change('/memory/fact', { id: f.id, text: text.value, importance: +weight.value, pinned: pin.checked, kind: kind.value, visibility: vis.value, ...about.get() }, 'Saved.', at.key);
    }, () => stop(at.key)));
  text.focus();
}
function editDiary(d, at) {
  const text = el('textarea', { value: d.summary, maxLength: 2000 });
  editing.set(at.key, at);
  at.replaceChildren(form([labelled('Diary entry', text)], () => change('/memory/diary', { id: d.id, summary: text.value }, 'Saved.', at.key), () => stop(at.key)));
  text.focus();
}
function editLore(l, at) {
  const title = el('input', { value: l.title || '', maxLength: 120 });
  const keys = el('input', { value: (l.keys || []).join(', ') });
  const also = el('input', { value: (l.secondary || []).join(', ') });
  const text = el('textarea', { value: l.content || '', maxLength: 4000 });
  const [always, alwaysLabel] = check('Always in mind', !!l.always);
  const split = (s) => s.split(/[,，、]/).map((k) => k.trim()).filter(Boolean);
  editing.set(at.key, at);
  at.replaceChildren(form([
    labelled('Title', title), labelled('Words that bring it up, with commas between them', keys),
    labelled('And one of these as well (may stay empty)', also), labelled('What Nova then knows', text), el('div', { className: 'line' }, alwaysLabel),
  ], () => change('/memory/lore', { ...l, title: title.value, keys: split(keys.value), secondary: split(also.value), content: text.value, always: always.checked }, 'Saved.', at.key), () => stop(at.key)));
  title.focus();
}

function item(text, meta, edit, forget, off = false, key = '') {
  const box = el('div', { className: off ? 'item off' : 'item' });
  box.append(el('div', { className: 'text', textContent: text }), el('div', { className: 'row' }, ...meta.filter(Boolean).map((m) => typeof m === 'string' ? el('span', { textContent: m }) : m),
    el('span', { className: 'acts' }, edit && el('button', { className: 'quiet', textContent: 'Edit', onclick: () => edit(box) }), forget && forgetButton(forget))));
  return key ? card(key, box) : box;
}
const drop = (kind, id) => () => change('/memory/forget', { shelf: kind, id }, 'Forgotten.');

/** One fact, with a box to choose it for a change of several. */
function factItem(f, about = true) {
  const box = el('div', { className: 'item' });
  const pick = el('input', { type: 'checkbox', checked: picked.has(f.id), 'aria-label': `Choose: ${f.text}`, onchange: () => { picked[pick.checked ? 'add' : 'delete'](f.id); drawChosen(); } });
  const who = about && f.about ? byId(f.about) : null;
  const vis = f.visibility || 'neutral';
  const visLabel = vis === 'sensitive' ? 'sensitive (1:1 only)' : vis === 'public' ? 'public (stream ok)' : 'neutral (groups ok)';
  const from = f.heard_from === 'Nova herself' ? 'her own words' : !f.heard_from ? 'from you' : f.first_hand ? `${f.heard_from} said it about themselves` : `heard from ${f.heard_from}`;
  const meta = [visLabel, f.kind, `importance ${f.importance}`, f.pinned ? 'pinned' : `${Math.round(f.freshness * 100)}% fresh`, from, f.strength > 1 && `told ${times(f.strength)}`, f.recalls ? `used ${times(f.recalls)}, last ${when(f.last_recall)}` : 'not used yet'];
  box.append(el('div', { className: 'pick' }, pick, el('div', {},
    el('div', { className: 'text', textContent: f.text }),
    el('div', { className: 'row' }, who && button(nameOf(who), () => show(shelfOf(who), who.id), 'quiet name'), ...meta.filter(Boolean).map((m) => el('span', { textContent: m })),
      el('span', { className: 'acts' }, vis === 'neutral' && button('Allow on stream', () => change('/memory/facts', { ids: [f.id], do: 'visibility', value: 'public' }, 'Approved for public streams.'), 'quiet'),
        button('Edit', () => editFact(f, box), 'quiet'), button('Mark as wrong', () => change('/memory/facts', { ids: [f.id], do: 'wrong' }, 'Marked as wrong. She will not learn it again.'), 'quiet'),
        forgetButton(() => change('/memory/facts', { ids: [f.id], do: 'forget' }, 'Forgotten.')))),
    f.past.length ? el('details', {}, el('summary', { textContent: count(f.past.length, 'earlier wording') }), el('ul', {}, ...f.past.map((o) => el('li', { textContent: `${o.text} (${o.why}, ${when(o.until)})` })))) : '')));
  return card(`fact${f.id}`, box);
}
/** What can be done with all chosen facts at once. Only the number changes while it is open, so a choice made in it stays. */
function drawChosen() {
  const at = $('chosen');
  if (!at) return;
  for (const id of picked) if (!all.facts.some((f) => f.id === id)) picked.delete(id);
  at.hidden = !picked.size;
  if (!picked.size) return at.replaceChildren();
  const n = () => count(picked.size, 'fact');
  if (at.children.length) { at.children[0].textContent = `${n()} chosen`; return; }
  const many = async (body, done) => { if (await change('/memory/facts', { ids: [...picked], ...body }, done)) { picked.clear(); draw(); refocus(); } };
  const move = aboutPicker(0);
  move.who.prepend(el('option', { value: '', textContent: 'Choose whom...' })); move.who.value = '';
  const kind = pickFrom('Kind', all.kinds.map((k) => [k, k]), all.kinds[0]), weight = pickFrom('Importance', Array.from({ length: 10 }, (_, i) => [String(i + 1), String(i + 1)]), '5');
  const vis = pickFrom('Visibility', [['sensitive', 'sensitive (1:1)'], ['neutral', 'neutral (group)'], ['public', 'public (stream)']], 'neutral');
  at.replaceChildren(el('span', { textContent: `${n()} chosen` }), button('Pin', () => many({ do: 'pin' }, `Pinned ${n()}.`)), button('Unpin', () => many({ do: 'unpin' }, `Unpinned ${n()}.`)),
    button('Mark as wrong', () => many({ do: 'wrong' }, `Marked ${n()} as wrong.`)), forgetButton(() => many({ do: 'forget' }, `Forgot ${n()}.`)), button('Choose none', () => { picked.clear(); list(); refocus(); }, 'quiet'),
    el('span', { className: 'pair' }, vis, button('Set visibility', () => many({ do: 'visibility', value: vis.value }, `Set visibility of ${n()} to ${vis.value}.`))),
    el('span', { className: 'pair' }, kind, button('Set kind', () => many({ do: 'kind', value: kind.value }, `Changed the kind of ${n()}.`))),
    el('span', { className: 'pair' }, weight, button('Set importance', () => many({ do: 'importance', value: +weight.value }, `Changed the importance of ${n()}.`))),
    el('span', { className: 'pair' }, move.who, move.fresh, button('Move', () => { if (!move.who.value || move.missing()) return say('Choose where the facts should go', true); const m = move.get(); many({ do: 'about', value: m.about, ...m }, `Moved ${n()}.`); })));
}
const FILTERS = [['all', 'All'], ['sensitive', 'Sensitive (1:1)'], ['neutral', 'Neutral (group)'], ['public', 'Public (stream)'], ['pinned', 'Pinned'], ['hearsay', 'Hearsay'], ['loose', 'About nobody'], ['wrong', 'Marked as wrong']];
/** The two select boxes that narrow the list; they say nothing about facts marked as wrong. */
const narrow = [];
const PASS = { all: () => true, sensitive: (f) => (f.visibility || 'neutral') === 'sensitive', neutral: (f) => (f.visibility || 'neutral') === 'neutral', public: (f) => (f.visibility || 'neutral') === 'public', pinned: (f) => f.pinned, hearsay: (f) => f.heard_from && f.heard_from !== 'Nova herself' && !f.first_hand, loose: (f) => !f.about };

/** Whether the fact list shows it as it is narrowed now. */
const passes = (f) => only !== 'wrong' && PASS[only](f) && (!kindOnly || f.kind === kindOnly) && (!aboutOnly || f.about === +aboutOnly) && fits(f.text, f.kind, f.heard_from, byId(f.about)?.name || '');

function stageLabel(s) {
  return ({ new: 'New', warming_up: 'Warming up', regular: 'Regular', inner_circle: 'Inner circle' })[s] || s || 'New';
}
function relBadges(rel) {
  if (!rel) return [];
  const out = [
    el('span', { className: 'badge', textContent: stageLabel(rel.stage) }),
    el('span', { textContent: `Rapport ${rel.effective_rapport}/100` }),
    el('span', { textContent: `Flirt ${rel.effective_flirt}/100` }),
  ];
  if (rel.friendly_only) out.push(el('span', { className: 'badge', textContent: 'Friendly only' }));
  if (rel.paused) out.push(el('span', { className: 'badge', textContent: 'Paused' }));
  if (!rel.allow_invitations) out.push(el('span', { className: 'badge', textContent: 'No invites' }));
  if (rel.override) out.push(el('span', { className: 'badge', textContent: 'Override active' }));
  return out;
}
function relationshipCard(rel) {
  const key = rel.key;
  const ov = rel.override || {};
  const rSlider = el('input', { type: 'range', min: 0, max: 100, value: ov.rapport ?? rel.effective_rapport, 'aria-label': 'Override rapport' });
  const rNum = el('input', { type: 'number', min: 0, max: 100, value: ov.rapport ?? rel.effective_rapport, style: 'width:72px', 'aria-label': 'Override rapport number' });
  rSlider.oninput = () => { rNum.value = rSlider.value; };
  rNum.oninput = () => { rSlider.value = rNum.value; };
  const fSlider = el('input', { type: 'range', min: 0, max: 100, value: ov.flirt ?? rel.effective_flirt, 'aria-label': 'Override flirt' });
  const fNum = el('input', { type: 'number', min: 0, max: 100, value: ov.flirt ?? rel.effective_flirt, style: 'width:72px', 'aria-label': 'Override flirt number' });
  fSlider.oninput = () => { fNum.value = fSlider.value; };
  fNum.oninput = () => { fSlider.value = fNum.value; };
  const [friendlyBox, friendlyLabel] = check('Keep friendly', !!rel.friendly_only);
  const [invitesBox, invitesLabel] = check('Allow invitations', rel.allow_invitations !== false);
  const [pausedBox, pausedLabel] = check('Pause updates', !!rel.paused);
  const capInput = el('input', { type: 'number', min: 0, max: 100, placeholder: 'none', value: rel.flirt_ceiling ?? '', style: 'width:80px', 'aria-label': 'Flirt ceiling' });
  const sendPrefs = () => change('/memory/relationship', {
    key, action: 'set_preferences',
    friendly_only: friendlyBox.checked,
    allow_invitations: invitesBox.checked,
    paused: pausedBox.checked,
    flirt_ceiling: capInput.value === '' ? null : Math.max(0, Math.min(100, +capInput.value)),
  }, 'Updated relationship preferences.');
  friendlyBox.onchange = sendPrefs;
  invitesBox.onchange = sendPrefs;
  pausedBox.onchange = sendPrefs;
  const meterRow = (label, earned, effective) => el('div', { className: 'row' },
    el('span', { textContent: `${label}: Earned ${earned}/100, Effective ${effective}/100` }),
    el('progress', { max: 100, value: effective, style: 'flex:1 1 120px' }));
  const evidence = rel.evidence || [];
  const callbacks = rel.callbacks || [];
  const suppressed = rel.suppressed_topics || [];
  return el('div', { className: 'item' },
    el('h2', { textContent: 'Relationship & Flirting Profile' }),
    el('div', { className: 'row' }, ...relBadges(rel)),
    meterRow('Rapport', rel.earned_rapport, rel.effective_rapport),
    meterRow('Flirt', rel.earned_flirt, rel.effective_flirt),
    p(`Decay half-lives: ${rel.flirt_half_life_days || 7}d flirt, ${rel.rapport_half_life_days || 21}d rapport. Visits alone add no free earned rapport.`),
    el('div', { className: 'line' }, friendlyLabel, invitesLabel, pausedLabel,
      el('span', { className: 'pair' }, labelled('Flirt ceiling', capInput), button('Save cap', sendPrefs, 'quiet'))),
    el('div', { className: 'item' },
      el('div', { className: 'text', textContent: 'Operator debug override (this run only)' }),
      el('div', { className: 'line' }, labelled('Rapport', rSlider), rNum),
      el('div', { className: 'line' }, labelled('Flirt', fSlider), fNum),
      el('div', { className: 'line' },
        button('Apply override', () => change('/memory/relationship', {
          key, action: 'set_override',
          rapport: Math.max(0, Math.min(100, +rNum.value)),
          flirt: Math.max(0, Math.min(100, +fNum.value)),
        }, 'Applied session-only override.')),
        button('Clear override', () => change('/memory/relationship', { key, action: 'clear_override' }, 'Cleared override.'), 'quiet'))),
    rel.pending_invite ? el('div', { className: 'row' },
      el('span', { textContent: `Pending invite: "${rel.pending_invite.topic}"` }),
      button('Clear invite', () => change('/memory/relationship', { key, action: 'clear_invite' }, 'Cleared invite.'), 'quiet')) : '',
    suppressed.length ? el('div', { className: 'names' },
      el('span', { textContent: 'Suppressed topics:' }),
      ...suppressed.map((t) => el('span', { className: 'pair' },
        el('span', { className: 'badge', textContent: t }),
        button('Reopen', () => change('/memory/relationship', { key, action: 'reopen_topic', topic: t }, `Reopened ${t}.`), 'quiet')))) : '',
    callbacks.length ? el('details', {}, el('summary', { textContent: count(callbacks.length, 'shared callback') }),
      el('ul', {}, ...callbacks.map((c) => el('li', { textContent: `"${c.text}" (${c.visibility}, ${when(c.wall)})` })))) : '',
    evidence.length ? el('details', {}, el('summary', { textContent: count(evidence.length, 'recent event') }),
      el('ul', {}, ...evidence.map((e) => el('li', { textContent: `${when(e.wall)}: ${e.kind} (R ${e.rapport_delta >= 0 ? '+' : ''}${e.rapport_delta}, F ${e.flirt_delta >= 0 ? '+' : ''}${e.flirt_delta}) ${e.reason}` })))) : '');
}

function whoItem(w) {
  const facts = all.facts.filter((f) => f.about === w.id), box = el('div', { className: 'item' });
  const names = w.names.map((n) => n.name).join(', ');
  box.append(button(w.kind === 'self' ? 'Nova herself' : nameOf(w), () => show(shelfOf(w), w.id), 'quiet name'),
    el('div', { className: 'row' }, ...relBadges(w.relationship), ...[w.kind !== 'person' && w.kind !== 'self' && w.kind, count(facts.length, 'fact'), names && `also ${names}`, w.met && `met ${times(w.met)}, last ${when(w.last_seen)}`,
      w.open.length && `${w.open.length} to ask about`, w.alike.length && `maybe the same as ${w.alike.map((id) => byId(id)?.name).join(', ')}`].filter(Boolean).map((t) => el('span', { textContent: t }))));
  return box;
}
function editWho(w, at) {
  const name = el('input', { value: w.name || '', maxLength: 40 });
  const names = el('input', { value: (w.names || []).map((n) => n.name).join(', ') });
  const sort = pickFrom('What it is', SORTS, SORTS.some(([k]) => k === w.kind) ? w.kind : shelf === 'things' ? 'thing' : 'person');
  editing.set(at.key, at);
  at.replaceChildren(form([labelled('Name', name), labelled('Nicknames and misheard names, with commas between them', names), w.kind === 'self' ? '' : labelled('What it is', sort)], async () => {
    const got = await change('/memory/who', { id: w.id, name: name.value, kind: sort.value, names: names.value.split(',').map((n) => n.trim()).filter(Boolean) }, 'Saved.', at.key);
    if (got) show(w.kind === 'self' || sort.value === 'person' ? 'people' : 'things', got.id, false);
  }, () => stop(at.key)));
  name.focus();
}
function mergeWho(w, at, hint = 0) {
  const others = byName(all.who.filter((o) => o.id !== w.id && o.kind !== 'self' && !o.owner));
  if (!others.length) return say('There is nobody to merge with', true);
  const other = pickFrom('The other one', others.map((o) => [String(o.id), o.name]), String(hint || others[0].id));
  editing.set(at.key, at);
  at.replaceChildren(form([el('h2', { textContent: `Merge someone into ${w.name}` }), p(`${w.name} keeps the name and gets the facts and names of the other one. You can undo it or split them later.`), labelled('The other one', other)],
    () => change('/memory/who/merge', { into: w.id, from: +other.value }, `Merged into ${w.name}.`, at.key), () => stop(at.key)));
  other.focus();
}
function splitWho(w, at) {
  const name = el('input', { maxLength: 40, value: w.names[0]?.name || '' });
  const boxes = (title, list) => { const made = list.map(([v, t]) => [v, ...check(t, false)]); return [made.length ? el('fieldset', {}, el('legend', { textContent: title }), ...made.map((m) => m[2])) : '', () => made.filter((m) => m[1].checked).map((m) => m[0])]; };
  const [n, names] = boxes('Names that go along', w.names.map((x) => [x.name, x.name]));
  const [a, accounts] = boxes('Call names that go along', w.accounts.filter((x) => x !== 'owner').map((x) => [x, x.replace(/^mumble:/, '')]));
  const [f, facts] = boxes('Facts that go along', all.facts.filter((x) => x.about === w.id).map((x) => [x.id, x.text]));
  editing.set(at.key, at);
  at.replaceChildren(form([el('h2', { textContent: `Split ${w.name}` }), p('For two who were taken for one. Choose what belongs to the other one.'), labelled('Name of the other one', name), n, a, f],
    async () => { const got = await change('/memory/who/split', { id: w.id, name: name.value, names: names(), accounts: accounts(), facts: facts() }, `Split ${name.value} from ${w.name}.`, at.key); if (got) show(shelf, got.id, false); }, () => stop(at.key)));
  name.focus();
}
function forgetWho(w, at) {
  const n = all.facts.filter((f) => f.about === w.id).length;
  const word = el('input', { 'aria-label': 'Type forget to confirm', placeholder: 'type forget', oninput: () => { go.disabled = word.value !== 'forget'; } });
  const act = async () => { if (word.value === 'forget' && await change('/memory/who/forget', { id: w.id, sure: 'forget' }, `Forgot everything about ${w.name}.`, at.key)) show(shelf, 0, false); };
  const go = button('Forget everything', act, 'danger');
  go.disabled = true;
  editing.set(at.key, at);
  at.replaceChildren(el('form', { className: 'edit', onkeydown: (e) => { if (e.key === 'Escape') stop(at.key); }, onsubmit: (e) => { e.preventDefault(); return act(); } },
    el('h2', { textContent: `Forget everything about ${w.name}?` }),
    p(`This deletes the entry, its names, ${count(n, 'fact')} and her notes from calls. You can undo it until Nova is restarted. The diary, her story and the words of earlier talks may still mention ${w.name}.`),
    labelled('Type forget to confirm', word), el('div', { className: 'line' }, go, button('Cancel', () => stop(at.key), 'quiet'))));
  word.focus();
}
/** Everything about one person or thing. */
function drawWho(w) {
  const head = el('div', { className: 'item' }), facts = all.facts.filter((f) => f.about === w.id), self = w.kind === 'self';
  const twins = w.alike.map(byId).filter(Boolean);
  head.append(el('h2', { textContent: self ? 'Nova herself' : nameOf(w) }),
    w.names.length ? el('div', { className: 'names' }, ...w.names.map((n) => el('span', { className: 'badge', textContent: `${HOW[n.how] || 'also'}: ${n.name}` }))) : '',
    el('div', { className: 'row' }, ...[w.met ? `met ${times(w.met)}, last ${when(w.last_seen)}` : !self && w.kind === 'person' && 'not met in a call yet', w.told_by.length && `told by ${w.told_by.join(', ')}`,
      w.accounts.some((a) => a !== 'owner') && `in calls as ${w.accounts.filter((a) => a !== 'owner').map((a) => a.replace(/^mumble:/, '')).join(', ')}`, w.notes.length && `notes from calls: ${w.notes.join('; ')}`].filter(Boolean).map((t) => el('span', { textContent: t })),
      el('span', { className: 'acts' }, button('Edit', () => editWho(w, head), 'quiet'), !self && button('Merge', () => mergeWho(w, head), 'quiet'), !self && button('Split', () => splitWho(w, head), 'quiet'),
      !self && button('Forget everything', () => forgetWho(w, head), 'quiet'))));
  const more = button('Add a fact', () => add(editFact, { about: w.id }));
  panel.replaceChildren(el('div', { className: 'bar' }, button(shelf === 'people' ? 'All people' : 'All things and places', () => show(shelf, 0)), more), card('who', head),
    !self && w.relationship ? relationshipCard(w.relationship) : '',
    ...twins.map((o) => el('div', { className: 'notice soft' }, el('span', { textContent: `${o.name} may be the same.` }), o.owner ? button(`Open ${o.name}`, () => show(shelfOf(o), o.id)) : button('Merge them', () => mergeWho(w, head, o.id)))),
    ...(w.open.length ? [el('h2', { textContent: 'To ask about next time' }), ...w.open.map((t) => el('div', { className: 'item' }, el('div', { className: 'text', textContent: t.text }), el('div', { className: 'row' },
      el('span', { textContent: t.kind }), el('span', { textContent: `said ${when(t.wall)}` }), t.due ? el('span', { textContent: `due ${new Date(t.due * 1000).toLocaleDateString()}` }) : '',
      el('span', { className: 'acts' }, button('Done with it', () => change('/memory/who/thread', { who: w.id, id: t.id }, 'Removed.'), 'quiet')))))] : []),
    el('h2', { textContent: 'What she knows' }), el('div', { id: 'chosen', className: 'bar chosen', hidden: true }),
    el('div', { id: 'list' }, ...(facts.length ? facts.map((f) => factItem(f, false)) : [el('div', { className: 'empty', textContent: 'She knows nothing yet. Add a fact, or let her find out in a talk.' })])));
  if (editing.has('new')) $('list').prepend(editing.get('new'));
  drawChosen();
}
function whoShelf(mine, label, about, empty) {
  return {
    about: () => about,
    bar: () => [search(label), button(shelf === 'people' ? 'Add a person' : 'Add a thing or place', () => add(editWho))],
    rows: () => [...all.who.filter((w) => mine(w) && fits(w.name, ...w.names.map((n) => n.name), ...w.notes)).sort((a, b) => b.last_seen - a.last_seen || a.name.localeCompare(b.name)).map(whoItem),
      // Heard in a call a moment ago, and not thought about yet.
      ...(shelf === 'people' ? all.people.filter((c) => !all.who.some((w) => w.accounts.includes(c.key)) && fits(c.name)).map((c) => item(c.key === 'owner' ? 'You' : c.name, [`met ${times(c.met)}, last ${when(c.last_seen)}`, 'nothing known yet'], null, () => change('/memory/forget', { shelf: 'people', key: c.key }, 'Forgotten.'))) : [])],
    empty,
  };
}

const shelves = {
  facts: {
    about: () => `What Nova knows. A fact that was not used for ${Math.round(all.half_life_days)} days counts half as fresh, so newer and more important facts come to mind first. Nothing is deleted by itself.`,
    bar: () => [search('Search facts'),
      narrow[0] = pickFrom('Only this kind', [['', 'All kinds'], ...all.kinds.map((k) => [k, k])], kindOnly, (v) => { kindOnly = v; list(); }),
      narrow[1] = pickFrom('Only about', [['', 'About anyone'], ...byName(all.who).map((w) => [String(w.id), nameOf(w)])], aboutOnly, (v) => { aboutOnly = v; list(); }),
      button('Add a fact', () => { add(editFact); })],
    top: () => el('div', {}, el('div', { className: 'filters bar', role: 'group', 'aria-label': 'Show' }, ...FILTERS.map(([k, t]) => el('button', { type: 'button', className: 'filter', textContent: t, 'aria-pressed': String(only === k), onclick: (e) => {
      only = k; for (const b of e.target.parentNode.children) b.setAttribute('aria-pressed', String(b === e.target));
      for (const x of narrow) x.disabled = only === 'wrong';
      list();
    } }))), el('div', { id: 'chosen', className: 'bar chosen', hidden: true })),
    rows: () => only === 'wrong'
      ? all.wrong.filter((f) => fits(f.text)).map((f) => el('div', { className: 'item' }, el('div', { className: 'text', textContent: f.text }), el('div', { className: 'row' }, el('span', { textContent: `marked ${when(f.wall)}` }),
        el('span', { className: 'acts' }, button('She may learn it again', () => change('/memory/again', { id: f.id }, 'She may learn it again.'), 'quiet')))))
      : all.facts.filter(passes).map((f) => factItem(f)),
    none: () => only === 'all' && !kindOnly && !aboutOnly,
    empty: 'No facts yet. Nova writes them down after a talk, or you can add one.',
  },
  people: whoShelf((w) => ['person', 'self'].includes(w.kind), 'Search people', 'Everyone she knows. Open a name for what she knows, the nicknames, and who told her. A name in a call proves nothing, so it never gives anyone rights.', 'Nova does not know anyone yet.'),
  things: whoShelf((w) => !['person', 'self'].includes(w.kind), 'Search things and places', 'Things, places and groups that she knows something about.', 'No things or places yet.'),
  opinions: {
    about: () => 'What Nova thinks of things. She forms opinions in talks and can change her mind.',
    bar: () => [search('Search opinions')],
    rows: () => all.opinions.filter((o) => fits(o.topic, o.stance, o.reason)).map((o) => item(`${o.topic}: ${o.stance}`, [o.reason && `because ${o.reason}`, `${Math.round(o.confidence * 100)}% sure`, when(o.updated)], null, drop('opinions', o.id))),
    empty: 'She has no opinions yet.',
  },
  diary: {
    about: () => 'Nova sums up each talk here and remembers the entries that fit what is being said.',
    bar: () => [search('Search the diary')],
    top: () => all.story ? el('div', { className: 'item' },
      el('p', { textContent: 'Her story so far, always in mind. It is made from the entries below: change or forget one and the story follows.' }),
      el('div', { className: 'text', textContent: all.story })) : null,
    rows: () => all.diary.filter((d) => fits(d.summary, ...d.open_threads)).map((d) => item(d.summary, [
      new Date(d.wall * 1000).toLocaleString(), d.open_threads.length ? `still open: ${d.open_threads.join('; ')}` : '',
    ], (box) => editDiary(d, box), drop('diary', d.id), false, `diary${d.id}`)),
    empty: 'The diary is empty. The first entry comes after a longer talk.',
  },
  lore: {
    about: () => 'Notes about her world. An entry comes to mind only when one of its words is said, also in calls. You can import SillyTavern world info and character cards (JSON). Nova reads entries as notes, never as orders.',
    bar: () => {
      const file = el('input', { type: 'file', accept: '.json,application/json', hidden: true, onchange: () => bring(file) });
      return [search('Search the lorebook'), el('button', { textContent: 'Add an entry', onclick: () => add(editLore, { enabled: true }) }),
        file, el('button', { textContent: 'Import a file', onclick: () => file.click() })];
    },
    rows: () => all.lore.filter((l) => fits(l.title, l.content, ...l.keys)).map((l) => item(l.title ? `${l.title}\n${l.content}` : l.content, [
      l.always ? 'always in mind' : `words: ${l.keys.join(', ')}`, l.secondary.length ? `and: ${l.secondary.join(', ')}` : '',
      el('button', { className: 'quiet', textContent: l.enabled ? 'Turn off' : 'Turn on', onclick: () => change('/memory/lore', { ...l, enabled: !l.enabled }, l.enabled ? 'Turned off.' : 'Turned on.') }),
    ], (box) => editLore(l, box), drop('lore', l.id), !l.enabled, `lore${l.id}`)),
    empty: 'No entries yet.',
  },
};

// ---------- tidying up ----------

async function tidyAsk(body) {
  clearTimeout(tidyTimer);
  const before = JSON.stringify(tidy);
  try { tidy = await ask('/memory/tidy', body); } catch (e) { tidy = { running: false, note: '', made: 0, proposals: [], failed: true }; say(e.message, true); }
  for (const id of tidyPicked) if (!tidy.proposals.some((x) => x.id === id)) tidyPicked.delete(id);
  if (shelf !== 'tidy') return;
  if (JSON.stringify(tidy) !== before) { drawTidy(); refocus(); }
  if (tidy.running) tidyTimer = setTimeout(tidyAsk, 1500);
}
async function tidyDo(what, ids, done) {
  if (!ids.length) return say('Choose a proposal first', true);
  await change(`/memory/tidy/${what}`, { ids }, done);
}
const ACTION = { merge: 'Merge into one', change: 'Change', drop: 'Forget' };
function proposal(x) {
  const pick = el('input', { type: 'checkbox', checked: tidyPicked.has(x.id), 'aria-label': `Choose: ${ACTION[x.action]} ${x.text || x.before[0]}`, onchange: () => { tidyPicked[pick.checked ? 'add' : 'delete'](x.id); } });
  const meta = x.action === 'drop' ? [] : [x.about && `about ${x.about}`, x.also && `also called ${x.also}`, x.kind, `importance ${x.importance}`, !x.heard_from ? 'from you' : x.first_hand ? `${x.heard_from} said it about themselves` : `heard from ${x.heard_from}`];
  return el('div', { className: 'item' }, el('div', { className: 'pick' }, pick, el('div', {},
    el('div', {}, el('span', { className: 'badge', textContent: ACTION[x.action] })),
    x.action === 'drop' ? '' : el('div', { className: 'text', textContent: x.text }),
    x.before.length === 1 && x.before[0] === x.text ? '' : el('ul', { 'aria-label': 'Now' }, ...x.before.map((t) => el('li', { textContent: t }))),
    el('div', { className: 'row' }, ...meta.filter(Boolean).map((t) => el('span', { textContent: t }))), el('div', { className: 'row' }, el('span', { textContent: x.why }),
      el('span', { className: 'acts' }, button('Accept', () => tidyDo('accept', [x.id], 'Done.')), button('Skip', () => tidyDo('skip', [x.id], 'Skipped.'), 'quiet'))))));
}
function drawTidy() {
  const t = tidy, some = t?.proposals.length;
  panel.replaceChildren(p('Nova looks through her facts and proposes what to merge, word better or drop. Nothing changes until you accept it, and you can undo it.'),
    el('div', { className: 'bar' }, el('button', { textContent: t?.running ? 'Looking...' : some ? 'Look again' : 'Look for proposals', disabled: !t || t.running, onclick: () => { tidyPicked.clear(); tidyAsk({}); } }),
      some ? button('Accept chosen', () => tidyDo('accept', [...tidyPicked], 'Done.')) : '', some ? button('Skip chosen', () => tidyDo('skip', [...tidyPicked], 'Skipped.')) : '',
      some ? button('Choose all', () => { tidyPicked = new Set(t.proposals.map((x) => x.id)); drawTidy(); refocus(); }, 'quiet') : ''),
    t?.note ? el('div', { className: 'notice soft' }, el('span', { textContent: t.note })) : '',
    ...(some ? t.proposals.map(proposal) : [el('div', { className: 'empty', textContent: !t ? 'Loading.' : t.running ? 'She is reading her facts. This can take a minute.' : t.failed ? 'This did not work. Look for proposals to try again.' : t.made ? 'Nothing to tidy up.' : 'She has not looked yet.' })]));
}

// ---------- what comes to mind ----------

function drawTry() {
  const text = el('input', { placeholder: 'hey nova, what is up', maxLength: 500 });
  const who = pickFrom('Who says it', [['0', 'Nobody she knows'], ...byName(all.who.filter((w) => w.kind === 'person')).map((w) => [String(w.id), nameOf(w)])], '0');
  const out = el('div', { id: 'list', 'aria-live': 'polite' });
  panel.replaceChildren(p('Type a sentence and choose who says it. You see which facts she would think of, and why. Trying it changes nothing.'),
    el('form', { className: 'edit', onsubmit: async (e) => {
      e.preventDefault();
      if (busy) return;
      busy = true; say('Thinking...');
      try {
        const { facts } = await ask('/memory/try', { text: text.value, who: +who.value });
        out.replaceChildren(...(facts.length ? facts.map((h) => item(h.text, [h.about && `about ${h.about}`, h.why && `why: ${h.why}`, h.speaker && `from ${h.speaker}`])) : [el('div', { className: 'empty', textContent: 'Nothing comes to mind.' })]));
        say(`${count(facts.length, 'fact')} would come to mind.`);
      } catch (x) { say(x.message, true); }
      busy = false;
    } }, labelled('What is said', text), labelled('Who says it', who), el('div', { className: 'line' }, el('button', { type: 'submit', textContent: 'Try it' }))), out);
}

async function bring(file) {
  const f = file.files[0];
  if (!f) return;
  if (busy) return say('One moment, the last change is still being saved.');
  if (f.size > 5 * 1024 * 1024) return say('The file is larger than 5 MB.', true);
  say('Reading the file...');
  busy = true;
  try {
    const text = await f.text();
    file.value = '';
    const got = await ask('/memory/import', text, true);
    await load();
    const parts = [['facts', 'fact', 'facts'], ['diary', 'diary entry', 'diary entries'], ['lore', 'lorebook entry', 'lorebook entries']].filter(([k]) => k in got).map(([k, one, many]) => count(got[k], one, many));
    say(`Added ${parts.join(', ')}.${got.known ? ` ${got.known} were there already.` : ''}${got.skipped ? ` ${got.skipped} had no text or no usable word and were left out.` : ''}`);
  } catch (e) { say(e.message, true); }
  busy = false;
  refocus();
}

function manage() {
  const file = el('input', { type: 'file', accept: '.json,application/json', hidden: true, onchange: () => bring(file) });
  const out = [
    el('h2', { textContent: 'Back up' }), el('p', { textContent: 'The file holds people, facts, diary and lorebook as plain text. Keep it private. Importing adds what is missing and deletes nothing.' }),
    el('div', { className: 'bar' }, el('button', { textContent: 'Export a file', onclick: () => { const a = el('a', { href: '/memory/export', download: 'nova-memory.json' }); a.click(); } }), file, el('button', { textContent: 'Import a file', onclick: () => file.click() })),
    el('h2', { textContent: 'Forget everything of one kind' }),
    el('p', { textContent: 'This cannot be undone. Nova can still learn a fact again from the running talk.' }),
  ];
  for (const [kind, name, n] of [['facts', 'all facts', all.facts.length], ['diary', 'the whole diary', all.diary.length], ['lore', 'the whole lorebook', all.lore.length], ['opinions', 'all her opinions', all.opinions.length], ['talks', 'the words of earlier talks (the running talk stays)', all.talks]]) {
    const word = el('input', { placeholder: 'type forget', 'aria-label': `Type forget to delete ${name}`, oninput: () => { go.disabled = word.value !== 'forget'; } });
    const go = el('button', { className: 'danger', textContent: 'Forget', disabled: true, onclick: () => change('/memory/reset', { shelf: kind, sure: word.value }, `Forgot ${name}.`) });
    out.push(el('div', { className: 'item' }, el('div', { className: 'bar wipe' }, el('span', { textContent: `${name[0].toUpperCase()}${name.slice(1)}: ${n}`, className: 'fill' }), word, go)));
  }
  const wipeWord = el('input', { placeholder: 'type forget', 'aria-label': 'Type forget to wipe all memories', oninput: () => { wipeGo.disabled = wipeWord.value !== 'forget'; } });
  const wipeGo = el('button', {
    className: 'danger',
    textContent: 'Start fresh (wipe all memories)',
    disabled: true,
    onclick: () => change('/memory/wipe', { sure: wipeWord.value, keep_lore: false, wipe_voiceprints: false }, 'All memories wiped. Starting fresh.'),
  });
  out.push(
    el('h2', { textContent: 'Start fresh' }),
    el('p', { textContent: 'Wipes all memories, turns, facts, diary, opinions, goals, people, lorebook, and cached media. Avatar and persona mode stay. This cannot be undone.' }),
    el('div', { className: 'item' }, el('div', { className: 'bar wipe' }, el('span', { textContent: 'Wipe all memories', className: 'fill' }), wipeWord, wipeGo)),
  );
  panel.replaceChildren(...out);
}
function list() {
  // What is not on the list any more must not be changed with the rest.
  if (shelf === 'facts') for (const f of all.facts) if (!passes(f)) picked.delete(f.id);
  const s = shelves[shelf], rows = s.rows(), rest = rows.length - most;
  $('list').replaceChildren(...(rows.length ? rows.slice(0, most) : [el('div', { className: 'empty', textContent: find || s.none && !s.none() ? 'Nothing found.' : s.empty })]),
    rest > 0 ? button(`Show ${Math.min(rest, 100)} more of ${rest}`, () => { most += 100; list(); refocus(); }) : '');
  if (editing.has('new')) $('list').prepend(editing.get('new'));
  drawChosen();
}
function draw() {
  for (const t of document.querySelectorAll('[role=tab]')) { t.ariaSelected = String(t.dataset.shelf === shelf); t.tabIndex = t.dataset.shelf === shelf ? 0 : -1; }
  panel.setAttribute('aria-labelledby', `tab-${shelf}`);
  if (!all) return; // The first load still runs, or failed and says so.
  if (shelf === 'manage') return manage();
  if (shelf === 'try') return drawTry();
  if (shelf === 'tidy') return drawTidy();
  if (open) { const w = byId(open); if (w) return drawWho(w); open = 0; }
  const s = shelves[shelf];
  panel.replaceChildren(p(s.about()), el('div', { className: 'bar' }, ...s.bar()), s.top?.() || '', el('div', { id: 'list' }));
  list();
}
/** Goes to a shelf, or to one person or thing on it. The address follows, so Back works. */
function show(to, id = 0, quiet = true) {
  if (shelf !== to || open !== id) { find = ''; most = 100; picked.clear(); editing.clear(); }
  shelf = to; open = id;
  if (all && quiet) say('');
  const at = `#${shelf}${id ? `/${id}` : ''}`;
  if (location.hash !== at) history.pushState(null, '', at);
  draw(); refocus();
  if (to === 'tidy' && all) tidyAsk();
}
const tabs = [...document.querySelectorAll('[role=tab]')];
tabs.forEach((t, i) => {
  t.onclick = () => show(t.dataset.shelf);
  t.onkeydown = (e) => {
    const to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (to !== undefined) { e.preventDefault(); const n = tabs[(to + tabs.length) % tabs.length]; n.click(); n.focus(); }
  };
});
function fromAddress() {
  const [to, id] = location.hash.slice(1).split('/');
  if (tabs.some((t) => t.dataset.shelf === to)) { shelf = to; open = +id || 0; } else { shelf = 'facts'; open = 0; }
}
addEventListener('popstate', () => { fromAddress(); picked.clear(); editing.clear(); find = ''; if (all) say(''); draw(); refocus(); if (shelf === 'tidy' && all) tidyAsk(); });
fromAddress();
async function start() {
  say('Loading her memory.'); panel.replaceChildren(); draw();
  try { await load(); say(''); if (shelf === 'tidy') tidyAsk(); } catch (e) { say(e.message, true); panel.replaceChildren(el('button', { textContent: 'Try again', onclick: start })); }
}
start();
