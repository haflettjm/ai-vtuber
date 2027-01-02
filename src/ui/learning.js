// Learning page. Everything it shows comes from logs and models and may hold words of strangers,
// so it is only ever set as text.
const $ = (id) => document.getElementById(id);
const panel = $('panel');
let all = null, shelf = 'suggestions', busy = false;
const opened = new Set();

function el(tag, props = {}, ...kids) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else if (k in n) n[k] = v;
    else n.setAttribute(k, v);
  }
  n.append(...kids.filter((k) => k !== null && k !== undefined && k !== ''));
  return n;
}
function say(text, bad = false) { if ($('note').textContent !== text) $('note').textContent = text; $('note').className = bad ? 'bad' : ''; }
const p = (text, className = '') => el('p', { textContent: text, className });

async function ask(path, body) {
  const r = await fetch(path, body === undefined ? {} : {
    method: 'POST', headers: { 'x-vtuber': '1', 'content-type': 'application/json' }, body: JSON.stringify(body),
  }).catch(() => { throw new Error('Nova does not answer. Is she running?'); });
  const v = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(v.error || `Nova answered ${r.status}`);
  return v;
}
async function load() { all = await ask('/learning/data'); draw(); }

/** Sends one change at a time, so a double click counts once. The page then shows what is true now, also after an error. */
async function change(path, body, done) {
  if (busy) return false;
  busy = true; lock(); say('');
  let bad = null;
  try { await ask(path, body); } catch (e) { bad = e.message; }
  await load().catch((e) => { bad ??= e.message; });
  busy = false; lock();
  say(bad ?? done, !!bad);
  // The button that was used is often gone by now.
  refocus(path.endsWith('/run') || path.endsWith('/stop') ? $('run').querySelector('button.act') : panel);
  return !bad;
}
function refocus(to) { if (!document.activeElement || document.activeElement === document.body) (to ?? panel).focus(); }
function lock() { for (const b of document.querySelectorAll('button.act')) b.disabled = busy; }

function when(s) {
  if (!s) return 'never';
  const d = new Date(s * 1000), time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 86400000);
  return days === 0 ? `today at ${time}` : days === 1 ? `yesterday at ${time}` : `${d.toLocaleDateString()} at ${time}`;
}
const count = (n, one, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
const skillName = (file) => file.replace(/\.md$/, '').replace(/^[\d-]+/, '').replace(/-/g, ' ');

/** Deleting asks once more on the same button, so one wrong click loses nothing. */
function deleteButton(act, name = 'Delete', ask = 'Delete for good?') {
  let sure = false;
  const b = el('button', { className: 'quiet act', textContent: name, onclick: () => {
    if (sure) return act();
    sure = true; b.textContent = ask; b.classList.add('danger');
    setTimeout(() => { sure = false; b.textContent = name; b.classList.remove('danger'); }, 4000);
  } });
  return b;
}

/** A part to fold out. It stays open when the page is drawn again. */
function fold(key, title, ...kids) {
  return el('details', { open: opened.has(key), ontoggle: (e) => opened[e.target.open ? 'add' : 'delete'](key) }, el('summary', { textContent: title }), ...kids);
}
function diff(text) {
  return el('pre', {}, ...text.split('\n').map((l) => el('div', { textContent: l, className: l.startsWith('- ') ? 'minus' : l.startsWith('+ ') ? 'plus' : '' })));
}

// ---------- what goes on now ----------

function lastRun(l) {
  const did = `${count(l.looked_at, 'reply', 'replies')} looked at, ${l.moves ? `${count(l.moves, 'move')} tried again, ` : ''}${count(l.staged, 'new suggestion')}, ${count(l.spent.prompt_tokens + l.spent.completion_tokens, 'token')}.`;
  const how = {
    done: '', stopped: 'You stopped it.', talk: 'It ended because someone began to talk.', limit: 'It ended because the tokens for a day were used up.',
    failed: `It did not work: ${l.error}`, cut_off: 'Nova closed before it was finished.',
  }[l.how] ?? '';
  return `Last run ${when(l.started)}${l.idle ? ', by herself' : ''}: ${did} ${how}`.trim();
}
let shown = null;
function toggleLearning(nextOn) {
  const s = all.settings;
  if (nextOn) {
    const reviewer = all.service ? 'service' : (s.address && s.model ? 'local' : 'service');
    return change('/learning/settings', { reviewer, address: s.address || '', model: s.model || '', idle: true, auto_apply: true }, 'Auto-learning is on.');
  }
  return change('/learning/settings', { reviewer: 'off', address: s.address || '', model: s.model || '', idle: false, auto_apply: s.auto_apply !== false }, 'Auto-learning is off.');
}
function drawRun() {
  const s = all.status;
  $('run').hidden = false;
  const line = s.line, counted = `${count(s.calls, 'question')} to the model, ${count(s.tokens, 'token')} so far`;
  if (s.phase === 'running' && shown?.idle === s.idle_run) { shown.line.textContent = line; shown.counted.textContent = counted; return; }
  shown = null;
  const box = $('run');
  const row = (...kids) => el('div', { className: 'row' }, ...kids);
  const gap = () => el('span', { className: 'gap' });
  const sw = el('button', {
    type: 'button',
    className: 'switch act',
    role: 'switch',
    'aria-checked': String(!!s.on),
    'aria-label': 'Auto-learning',
    onclick: () => toggleLearning(!s.on),
  }, el('span', { className: 'thumb' }));
  const head = el('div', { className: 'toggle-row' },
    el('div', { className: 'toggle-title' },
      el('strong', { textContent: s.on ? 'Auto-learning is On' : 'Auto-learning is Off' }),
      el('span', { className: 'quiet-text', textContent: s.on ? 'On by default. Runs quietly during breaks.' : 'Paused until you switch it back on.' })),
    sw);
  const explain = p('How it works: During quiet breaks when nobody is talking to her, Nova reviews recent chats where a reply missed or a move felt off, tests small skill updates against past conversations, and applies verified improvements automatically. Every applied change has an Undo button below, and motion updates let you preview both 3D clips side by side.', 'quiet');
  if (s.phase === 'running') {
    const stop = el('button', { textContent: 'Stop check', className: 'quiet act', onclick: () => change('/learning/stop', {}, 'Stopped. What was finished before stays.') });
    shown = { idle: s.idle_run, line: p(`Reviewing past chats right now: ${line}`, 'quiet'), counted: el('span', { textContent: counted }) };
    box.replaceChildren(head, explain, shown.line, row(shown.counted, gap(), stop));
  } else if (s.phase === 'waiting') {
    const stop = el('button', { textContent: 'Cancel check', className: 'quiet act', onclick: () => change('/learning/stop', {}, 'Cancelled.') });
    box.replaceChildren(head, explain, p(s.line || 'Waiting for current talk to settle...', 'quiet'), row(gap(), stop));
  } else {
    const action = s.on
      ? el('button', { textContent: 'Run check now', className: 'quiet act', onclick: () => change('/learning/run', {}, 'Checking her past talks now.') })
      : '';
    box.replaceChildren(
      head,
      explain,
      s.warning ? p(s.warning, 'worse') : '',
      s.idle_note ? p(s.idle_note, 'quiet') : '',
      p(s.last ? lastRun(s.last) : (s.on ? 'Ready. Checks automatically during quiet breaks.' : 'Turn the toggle on to resume automatic learning.'), 'quiet'),
      s.last?.notes.length ? fold('notes', 'What came of the last check', el('ul', {}, ...s.last.notes.map((n) => el('li', { textContent: n })))) : '',
      action ? row(gap(), action) : '',
    );
  }
}

// ---------- suggestions ----------

const states = { staged: 'waits for you', approved: 'approved, in use', rejected: 'rejected', undone: 'taken back' };

function reply(r) {
  return [p(`${r.about}: "${r.said}"`, 'said'), el('div', { className: 'pair' },
    el('div', {}, el('b', { textContent: 'Before' }), r.before || '(nothing)'), el('div', {}, el('b', { textContent: 'With the change' }), r.after || '(nothing)')),
  r.liked ? p(`The reviewer liked ${r.liked}.`, 'quiet') : ''];
}
function skillParts(c) {
  const e = c.evidence, main = c.replies.filter((r) => r.about !== 'Test line'), tests = c.replies.filter((r) => r.about === 'Test line');
  return [
    c.why && el('h3', { textContent: 'Why' }), c.why && p(c.why),
    ...(c.learned_from?.length ? [el('h3', { textContent: 'What you said about her emotes' }), el('ul', {}, ...c.learned_from.map((t) => el('li', { textContent: t })))]
      : [el('h3', { textContent: `What happened, ${when(e.wall)}` }), p(`${e.who}: ${e.said}`), p(`Nova: ${e.nova}`)]),
    ...e.signals.map((s) => p(s.said ? `${s.text}: "${s.said}"` : `${s.text}.`, 'quiet')),
    el('h3', { textContent: 'What she would say' }), ...main.flatMap(reply),
    el('h3', { textContent: 'How it did' }),
    el('ul', {}, ...c.scores.map((s) => el('li', { className: s.better < 0 ? 'worse' : '', textContent: `${s.name}: ${s.text}${s.better > 0 ? ' (better)' : s.better < 0 ? ' (worse)' : ''}` }))),
    fold(`${c.id}-diff`, 'The exact change to the file', diff(c.diff)),
    tests.length ? fold(`${c.id}-tests`, `Test lines (${tests.length})`, ...tests.flatMap(reply)) : '',
    c.others.length ? fold(`${c.id}-others`, `Other changes she tried and dropped (${c.others.length})`, el('ul', {}, ...c.others.map((o) => el('li', { textContent: o })))) : '',
  ];
}

// Clips of her moves. Two small stages play the same request with the old and the new file. They are only loaded when asked for.
const verdicts = { better: 'Better', worse: 'Worse', same: 'No difference' };
let canDraw = null, clipNames = 0;
function has3d() {
  if (canDraw === null) { try { canDraw = !!document.createElement('canvas').getContext('webgl2'); } catch { canDraw = false; } }
  return canDraw;
}
const noClips = () => (!all.stage ? 'Her 3D stage is not installed, so the clips cannot be shown. Build the stage first (theater/NOVA.md).' : !has3d() ? 'This browser cannot show 3D graphics (WebGL), so the clips cannot be shown. Open this page in another browser to watch them.' : '');

function motionParts(c) {
  const waits = c.state === 'staged' && !c.stale;
  return [
    c.why && el('h3', { textContent: 'Why' }), c.why && p(c.why),
    el('h3', { textContent: waits ? 'Watch and decide' : 'What was compared' }), clipParts(c, waits),
    fold(`${c.id}-diff`, 'The exact change to the file', diff(c.diff)),
    c.others.length ? fold(`${c.id}-others`, `Other changes she tried and dropped (${c.others.length})`, el('ul', {}, ...c.others.map((o) => el('li', { textContent: o })))) : '',
  ];
}
function clipParts(c, waits) {
  const box = el('div'), why = noClips(), state = p('', 'quiet');
  state.setAttribute('role', 'status');
  if (why && waits) box.append(p(`${why} Approving is not possible before that, because good numbers alone were wrong about her moves before.`, 'worse'));
  // One pair of stages serves all requests of this suggestion.
  let stages = null, playing = null;
  const holder = el('div', { className: 'pair stages', hidden: true });
  const start = () => {
    if (stages) return stages;
    holder.hidden = false;
    stages = ['Now', 'With the change'].map((title) => ({ title, ready: false, frame: el('iframe', { title: `Clip: ${title}`, src: all.stage }) }));
    holder.replaceChildren(...stages.map((s) => el('div', {}, el('b', { textContent: s.title }), s.frame)));
    const heard = ({ origin, source, data }) => {
      if (!holder.isConnected) return window.removeEventListener('message', heard);
      const s = origin === location.origin && stages.find((x) => x.frame.contentWindow === source);
      if (!s) return;
      if (data?.type === 'nova-clip-ready') { s.ready = true; if (playing && stages.every((x) => x.ready)) send(); }
      if (!playing || data?.name !== playing.name) return;
      if (data.type === 'nova-clip-failed') { state.textContent = 'This clip could not be shown.'; playing = null; }
      if (data.type === 'nova-clip-over') {
        if (!data.finished) { state.textContent = 'The clip was cut short. Press Play both again.'; playing = null; return; }
        s.over = playing.name;
        if (stages.every((x) => x.over === playing.name)) { state.textContent = `Is "${playing.clip.about}" better with the change?`; playing.done(); playing = null; }
      }
    };
    window.addEventListener('message', heard);
    setTimeout(() => { if (holder.isConnected && !stages.every((x) => x.ready)) state.textContent = 'Her stage does not load. Reload the page to try again.'; }, 90000);
    return stages;
  };
  const send = () => {
    state.textContent = `Playing: ${playing.clip.about}`;
    stages.forEach((s, i) => s.frame.contentWindow.postMessage({ type: 'nova-clip', name: playing.name, spec: i ? playing.clip.new : playing.clip.old }, location.origin));
  };
  const play = (clip, done) => {
    playing = { clip, done, name: `clip_${++clipNames}` };
    if (start().every((s) => s.ready)) send(); else state.textContent = 'Loading her stage twice. This can take a while.';
    holder.scrollIntoView?.({ block: 'nearest' });
  };
  box.append(holder, state, ...c.clips.map((clip, n) => {
    const buttons = Object.entries(verdicts).map(([key, name]) => el('button', { textContent: name, disabled: !clip.verdict, 'aria-pressed': String(clip.verdict === key), onclick: async () => {
      try { await ask('/learning/watched', { id: c.id, pair: n, verdict: key }); } catch (e) { say(e.message, true); $('note').scrollIntoView?.({ block: 'nearest' }); return; }
      // The page is not drawn again: that would load the stages again.
      clip.verdict = key;
      say('');
      buttons.forEach((b, i) => b.setAttribute('aria-pressed', String(Object.keys(verdicts)[i] === key)));
      box.dispatchEvent(new Event('verdict'));
    } }));
    return el('div', { className: 'clip' }, p(clip.about),
      p(`You ${clip.liked ? 'liked' : 'did not like'} the move she made for this before. Now: ${clip.old_numbers}. With the change: ${clip.new_numbers}.`, 'quiet'),
      waits && !why ? el('div', { className: 'bar' }, el('button', { textContent: 'Play both', 'aria-label': `Play both: ${clip.about}`, onclick: () => play(clip, () => buttons.forEach((b) => { b.disabled = false; })) }), ...buttons)
        : clip.verdict ? p(`You said: ${verdicts[clip.verdict] ?? clip.verdict}.`, 'quiet') : '');
  }));
  return box;
}
/** Approve comes after at least one pair was watched. */
function afterWatching(c, box, approve) {
  if (noClips()) return '';
  const seen = () => c.clips.some((x) => x.verdict), hint = el('span', { textContent: 'Watch one pair first, then say if it is better.' });
  const look = () => { approve.className = seen() ? 'act' : ''; approve.disabled = busy || !seen(); hint.hidden = seen(); };
  box.addEventListener('verdict', look, true);
  look();
  return [hint, approve];
}

/** How to show each kind of suggestion. Others get a plain note. */
const kinds = {
  skill: { short: (c) => c.changes.map((t) => p(t)), long: skillParts, approved: 'Approved. She uses it from her next reply on.', undone: 'Taken back. Her skill is as it was before.' },
  motion: { short: (c) => c.changes.map((t) => p(t)), long: motionParts, approve: afterWatching, approved: 'Approved. She uses it from her next new move on.', undone: 'Taken back. She moves as she did before.' },
};

function card(c) {
  const kind = Object.hasOwn(kinds, c.kind) ? kinds[c.kind] : null;
  if (!kind) return el('div', { className: 'item' }, p(`A suggestion about "${c.kind}" that this version of Nova cannot show.`), el('div', { className: 'row' }, el('span', { textContent: when(c.created) })));
  const act = (name, path, done) => el('button', { textContent: name, className: 'act', onclick: () => change(path, { id: c.id }, done) });
  const waits = c.state === 'staged', long = kind.long(c);
  const box = el('div', { className: 'item' }), yes = waits && !c.stale ? act('Approve', '/learning/approve', kind.approved) : '';
  box.append(...[el('h2', { textContent: c.title }), ...kind.short(c),
    ...(waits ? long : [fold(`${c.id}-all`, 'Show everything', ...long)]),
    c.stale ? p('The file changed since, so this no longer fits. Reject it and let her learn again.', 'worse said') : '',
    el('div', { className: 'row' }, el('span', { textContent: states[c.state] ?? c.state }), el('span', { textContent: when(c.created) }), el('span', { textContent: count(c.tokens, 'token') }), el('span', { className: 'gap' }),
      ...(yes && kind.approve ? [kind.approve(c, box, yes)].flat() : [yes]),
      waits ? act('Reject', '/learning/reject', 'Rejected. Nothing was changed.') : '',
      c.state === 'approved' ? act('Undo', '/learning/undo', kind.undone) : '')].filter((k) => k));
  return box;
}
function ownNote(o) {
  if (o.kind === 'motion') {
    if (o.newer != null) return el('div', { className: 'item' }, p('A newer version of Nova changed how she moves. The version you approved stays in use and hides that change. To get the built-in one, undo the approval below.'), fold('motion-new', 'What changed in the built-in version', diff(o.newer)));
    return o.proposal ? '' : el('div', { className: 'item' }, p('How she moves comes from a file in her data folder that no suggestion here wrote.'));
  }
  const name = skillName(o.file);
  if (o.newer != null) return el('div', { className: 'item' }, p(`A newer version of Nova changed the built-in skill "${name}". The one you approved stays in use and hides that change. To get the built-in one, undo the approval below.`), fold(`${o.file}-new`, 'What changed in the built-in skill', diff(o.newer)));
  if (!o.proposal) return el('div', { className: 'item' }, p(`The skill "${name}" comes from a file in her data folder that no suggestion here wrote.${o.covers ? ' It is used instead of the built-in one.' : ''}`));
  return '';
}
function suggestions() {
  const waits = all.proposals.filter((c) => c.state === 'staged'), rest = all.proposals.filter((c) => c.state !== 'staged');
  return [
    p(all.settings.auto_apply !== false
      ? 'Verified skill improvements apply automatically and can be undone anytime below. Motion changes wait for your side-by-side preview.'
      : 'Small changes to her skills and to how she moves, which she tried out on past talks and moves. Nothing changes until you approve it, and you can undo it.'),
    ...all.own.map(ownNote),
    ...(waits.length ? waits.map(card) : [el('div', { className: 'empty', textContent: 'Nothing waits for you. She looks at replies that you corrected or cut short, and at moves that you liked or did not like, tries a small change, and shows it here next to what she does now.' })]),
    rest.length ? el('h2', { textContent: 'Decided' }) : '', ...rest.map(card),
  ];
}

// ---------- emotes ----------

const sureness = { not_yet: 'not sure yet', fairly: 'fairly sure', sure: 'sure' };
let autoOpenedEmotes = false;
function emotes() {
  const e = all.emotes, about = p('How people take her gestures, faces and moves. She leans a little towards what lands and gives the rest a break, but keeps trying everything now and then. Only the kind of response is kept, never what someone said.');
  if (!e) return [about, el('div', { className: 'empty', textContent: 'This cannot be read right now. Is her brain on?' })];
  const state = !e.on ? 'This is switched off in the config, so nothing new is noticed or used.' : e.paused ? 'Paused: someone under 18 is here, so nothing is noticed or used.' : '';
  const line = (x) => {
    const progress = x.verdict === 'open' ? ` (building signal: ${Math.min(x.responses, 3)}/3 responses)` : '';
    return el('li', { textContent: `${x.emote}, while ${x.moment}: ${sureness[x.sure] ?? x.sure}. Shown ${count(x.shown, 'time')}, ${count(x.responses, 'response')}${x.responses ? `, ${x.clear} of them clearly about it` : ''}${progress}.` });
  };
  const of = (verdict) => e.items.filter((x) => x.verdict === verdict).map(line);
  const part = (title, none, items) => el('div', { className: 'item' }, el('h2', { textContent: title }), items.length ? el('ul', {}, ...items) : p(none, 'quiet'));
  const lands = of('lands'), rests = of('rests'), open = of('open');
  if (!autoOpenedEmotes && !lands.length && !rests.length && open.length) {
    opened.add('emotes-open');
    autoOpenedEmotes = true;
  }
  return [about, state && p(state, 'worse'),
    ...(e.items.length ? [part('These land', 'None yet.', lands), part('These do not land', 'None yet.', rests), open.length ? fold('emotes-open', `Not sure yet (${open.length})`, el('ul', {}, ...open)) : '',
      p(`A laugh may be about her words and not the emote, so it counts little. Silence hardly counts. Old responses fade: after ${count(e.half_life_days, 'day')} they count half, in these numbers too.`, 'said'),
      el('div', { className: 'bar' }, deleteButton(() => change('/learning/emotes/reset', {}, 'She starts over with her emotes.'), 'Start over', 'Forget all of this?'))]
      : [el('div', { className: 'empty', textContent: 'Nothing yet. She watches how people respond in the seconds after an emote, while they can see her.' })])];
}

// ---------- lessons ----------

function outcome(o) {
  return { staged: 'the change waits for you', approved: 'you approved the change', rejected: 'you rejected the change', undone: 'you took the change back' }[o.split(':')[0]]?.concat(/^[a-z]+: of the clips/.test(o) ? `. ${o.slice(o.indexOf(':') + 2).replace(/^of the clips the owner watched/, 'Of the clips you watched')}` : '')
    ?? (o.startsWith('failed: ') ? `the change did not work: ${o.slice(8)}` : o);
}
function lessons() {
  const about = p('What she wrote down after trying a change. She reads these when she looks for the next one. They are not orders for her talks.');
  if (!all.lessons) return [about, el('div', { className: 'empty', textContent: 'Her lessons cannot be read right now. Is her brain on?' })];
  if (!all.lessons.length) return [about, el('div', { className: 'empty', textContent: 'No lessons yet. The first ones come when she learns.' })];
  return [about, ...all.lessons.map((l) => el('div', { className: 'item' }, el('div', { className: 'text', textContent: l.text }),
    el('div', { className: 'row' }, ...[l.skill === 'body moves' ? 'how she moves' : `skill "${skillName(l.skill)}"`, outcome(l.outcome), when(l.created)].map((t) => el('span', { textContent: t })), el('span', { className: 'gap' }),
      deleteButton(() => change('/learning/forget', { id: l.id }, 'Deleted.')))))];
}

// ---------- settings ----------

function settings() {
  const s = all.settings, radios = {};
  const choice = (value, title, sub, off = false) => {
    const r = radios[value] = el('input', { type: 'radio', name: 'reviewer', value, checked: s.reviewer === value, disabled: off, onchange: fields });
    return el('label', { className: 'choice' }, r, el('span', {}, title, el('small', { textContent: sub })));
  };
  const address = el('input', { value: s.address || '127.0.0.1:8080', maxLength: 200 }), model = el('input', { value: s.model, maxLength: 200 });
  const under = el('div', { className: 'under' }, el('label', {}, 'Address', address), el('label', {}, 'Name of the model', model));
  const idle = el('input', { type: 'checkbox', checked: s.idle });
  const autoApply = el('input', { type: 'checkbox', checked: s.auto_apply !== false });
  function fields() {
    under.hidden = !radios.local.checked;
    idle.disabled = radios.off.checked;
    autoApply.disabled = radios.off.checked;
    if (radios.off.checked) { idle.checked = false; autoApply.checked = false; }
  }
  const st = all.status;
  const form = el('form', { className: 'edit', onsubmit: (e) => {
    e.preventDefault();
    const reviewer = Object.keys(radios).find((k) => radios[k].checked);
    // A refused choice stays in the form, to be put right.
    if (busy) return;
    busy = true; lock(); say('');
    ask('/learning/settings', { reviewer, address: address.value, model: model.value, idle: idle.checked, auto_apply: autoApply.checked })
      .then(load).then(() => say('Saved.'), (e) => say(e.message, true)).finally(() => { busy = false; lock(); refocus(panel.querySelector('button.act')); });
  } },
  el('h2', { id: 'which', textContent: 'Which model reviews her past replies?' }),
  p('To learn, her past talks are sent to the model you choose here. That includes what other people said in calls. New replies are always tried out with the AI she talks with, so parts of those talks go there too.'),
  el('div', { className: 'edit', role: 'radiogroup', 'aria-labelledby': 'which' }, choice('off', 'None, learning is off', 'Her past talks are not sent anywhere to learn from.'),
  choice('service', 'The AI she already talks with', all.service ? `${all.service}. It already gets what is said while she talks.` : `Not possible: ${all.no_service}`, !all.service),
  choice('local', 'A model on this computer', 'Reviewing stays on this computer. The model has to be running.'), under),
  el('h2', { textContent: 'Learn by herself' }),
  el('label', { className: 'choice' }, idle, el('span', {}, 'Learn while nobody talks with her', el('small', {
    textContent: `After a session, or after ${count(Math.round(all.idle_after_min), 'minute')} without talk, at most once every ${count(all.idle_every_h, 'hour')} and never in a call. It stops when someone talks. It may use ${count(st.idle_tokens_most, 'token')} in 24 hours; ${count(st.idle_tokens_today, 'token')} used so far.`,
  }))),
  el('label', { className: 'choice' }, autoApply, el('span', {}, 'Apply verified improvements automatically (you can always Undo)', el('small', {
    textContent: 'When a proposed change passes its checks, Nova applies it right away instead of waiting for a click. Every applied change stays listed above with Undo.',
  }))),
  el('div', { className: 'line' }, el('button', { type: 'submit', textContent: 'Save', className: 'act' })));
  fields();
  return [form];
}

// ---------- page ----------

const shelves = { suggestions, emotes, lessons, settings };
function drawTabs() {
  for (const t of document.querySelectorAll('[role=tab]')) { t.ariaSelected = String(t.dataset.shelf === shelf); t.tabIndex = t.dataset.shelf === shelf ? 0 : -1; }
  panel.setAttribute('aria-labelledby', `tab-${shelf}`);
  if (!all) return;
  const n = all.proposals.filter((c) => c.state === 'staged' && Object.hasOwn(kinds, c.kind)).length;
  $('tab-suggestions').textContent = n ? `Suggestions (${n})` : 'Suggestions';
}
function draw() {
  drawTabs();
  if (!all) return;
  drawRun();
  panel.replaceChildren(...shelves[shelf]().filter((k) => k));
  lock();
}
function show(name) { shelf = name; say(''); history.replaceState(null, '', `#${shelf}`); draw(); }

/** Follows a run. The rest of the page is drawn again only when there is something new, and never under someone's hands in Settings. */
let lost = false;
async function follow() {
  let wait = 5000;
  if (all && !busy && !document.hidden) {
    try {
      const was = all.status, now = await ask('/learning/status');
      if (lost) { lost = false; say(''); }
      if (!busy) {
        const at = document.activeElement, inRun = $('run').contains(at), inPanel = panel.contains(at);
        all.status = now;
        if (now.phase !== was.phase || now.line !== was.line || now.tokens !== was.tokens || now.last?.started !== was.last?.started) drawRun();
        const ended = now.phase === 'resting' && (was.phase !== 'resting' || now.last?.started !== was.last?.started);
        if (now.staged !== was.staged || ended) {
          // Clips that were loaded stay, too: they would have to be watched again.
          const watching = !!panel.querySelector('.stages iframe');
          if (shelf === 'settings' || watching) { all = await ask('/learning/data'); drawTabs(); } else await load();
          if (ended && now.phase === 'resting' && now.last?.how === 'done') say(now.last.staged ? watching ? 'Finished. Open Suggestions again to see what is new.' : 'Finished. There is something for you to decide.' : 'Finished. Nothing new to suggest.');
          else if (ended && now.last?.how !== 'stopped') say('');
        }
        if (inRun) refocus($('run').querySelector('button.act')); else if (inPanel) refocus(panel);
      }
      lock();
    } catch (e) { lost = true; say(e.message, true); }
  }
  if (all && all.status.phase !== 'resting') wait = 1000;
  setTimeout(follow, wait);
}

const tabs = [...document.querySelectorAll('[role=tab]')];
tabs.forEach((t, i) => {
  t.onclick = () => show(t.dataset.shelf);
  t.onkeydown = (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step) { const n = tabs[(i + step + tabs.length) % tabs.length]; n.click(); n.focus(); }
  };
});
if (tabs.some((t) => t.dataset.shelf === location.hash.slice(1))) shelf = location.hash.slice(1);
draw();
load().catch((e) => { say(e.message, true); panel.replaceChildren(el('button', { textContent: 'Try again', onclick: () => location.reload() })); }).then(follow);
