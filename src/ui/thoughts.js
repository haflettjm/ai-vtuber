// The Thoughts view of the console: each step Nova takes, and every call to a language model with
// the exact words sent and received. The data comes from GET /thoughts and is kept in memory only.
(() => {
  const str = v => typeof v === 'string' ? v : v == null ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v);
  const plain = v => str(v).replace(/_/g, ' ').trim();
  const first = s => s && s[0].toUpperCase() + s.slice(1);
  const secs = v => typeof v === 'number' ? `${v.toFixed(v < 10 ? 1 : 0)} s` : '';
  const pct = v => typeof v === 'number' ? `${Math.round(v * 100)}%` : '';
  const list = v => Array.isArray(v) ? v : [];
  const mood = m => m && m.label ? `${m.label}${m.reason ? ` (${m.reason})` : ''}, happiness ${Math.round((m.valence || 0) * 100)}, energy ${Math.round((m.energy || 0) * 100)}` : '';
  const SCORES = { addressed_to_nova: 'Talking to her', turn_complete: 'Finished talking', user_wants_floor: 'Wants to keep talking', comedic_opening: 'Room for a joke', same_topic_interjection: 'Same topic' };
  /** "reply", or { Ignore: "not_addressed" } with its reason. */
  const action = a => a && typeof a === 'object' ? Object.entries(a).map(([k, v]) => `${plain(k)}${v ? `: ${typeof v === 'object' ? Object.values(v).map(plain).join(', ') : plain(v)}` : ''}`).join(', ') : plain(a);
  const near = (rows, n = 300) => list(rows).map(r => `${str(r.text).slice(0, n)}${typeof r.distance === 'number' ? `  (distance ${r.distance.toFixed(2)})` : ''}`);

  const WORDS = {
    user_turn: d => ['thinking', 'Heard', str(d.text), { 'Who': d.speaker && plain(d.speaker.name || d.speaker.role), 'Kind of talk': d.situation && plain(d.situation.label || d.situation.kind) }],
    operator_decision: d => ['decisions', 'Decision', first(action(d.action)), { ...Object.fromEntries(Object.entries(d.scores || {}).map(([k, v]) => [SCORES[k] || first(plain(k)), pct(v)])), 'Decided by': d.model, 'Fell back because': plain(d.fallback_reason) }],
    reply: d => ['thinking', d.proactive ? 'Spoke up' : 'Reply', str(d.text), { 'Mood': mood(d.mood), 'Goal': d.goal, 'Feeling in each line': list(d.lines).map(l => `${l.emotion}: ${l.text}`),
      'Facts she looked up': near(d.memories), 'Earlier talks she looked up': near(d.past_turns), 'Skills used': list(d.skills).join(', '),
      'Skills considered': list(d.skill_candidates).map(c => `${c.name} ${pct(c.similarity)}${c.selected ? ', used' : ''}`),
      'Time': d.timings && Object.entries(d.timings).filter(([, v]) => typeof v === 'number').map(([k, v]) => `${plain(k).replace(/ (ms|s)$/, '')} ${Math.round(v * 100) / 100}${/_ms$/.test(k) ? ' ms' : / ?_s$/.test(k) ? ' s' : ''}`).join(', ') }],
    thought: d => ['thinking', 'Thought', str(d.why) || str(d.goal) || 'Nothing new', { 'Goal': `${str(d.goal)}${d.goal_changed ? '  (new)' : ''}`, 'Notes to herself': list(d.notes).map(str), 'Wants to bring up': list(d.bring_up).map(str),
      'Plan': list(d.plan).map(str), 'Learned': near(d.facts), 'Mood': mood(d.mood), 'Because of': plain(d.trigger), 'Took': secs(d.secs) }],
    goal_update: d => ['thinking', 'Goal', str(d.title), { 'Next step': d.next_step, 'State': plain(d.status) }],
    opinion_update: d => ['thinking', 'Opinion', [str(d.topic), str(d.stance)].filter(Boolean).join(': '), {}],
    episode_summary: d => ['thinking', 'Diary', str(d.summary || d.text), {}],
    self_wrong: d => ['problems', 'Was wrong about herself', `She thought ${str(d.thought)}, but ${str(d.was)}`, {}],
    situation_change: d => ['decisions', 'Kind of talk', str(d.label || d.kind), {}],
    reaction: d => ['decisions', 'Noticed', first(plain(d.kind)), { 'How strong': pct(d.strength) }],
    echo_dropped: d => ['decisions', 'Ignored her own echo', str(d.text), {}],
    repeat_cut: d => ['decisions', 'Left out a repeat', str(d.text || d.cut), {}],
    reply_late: d => ['decisions', 'Dropped a late reply', `People had talked on${d.waited_s ? ` while she waited ${secs(d.waited_s)}` : ''}.`, { 'New lines since': d.lines }],
    turn_cancel: d => ['decisions', 'Stopped', first(plain(d.reason)), { 'By': d.by && plain(d.by.name || d.by.role) }],
    computer_action: d => ['actions', 'Computer', `${d.allowed === false ? 'Refused: ' : ''}${[plain(d.kind), str(d.target)].filter(Boolean).join(': ')}`, { 'Why': plain(d.reason), 'Result': d.result }],
    avatar_state: d => ['actions', 'Avatar', `${d.allowed === false ? 'Refused: ' : ''}${plain(d.kind)}${d.cmd ? ` ${plain(d.cmd.emotion || d.cmd.name || d.cmd.gesture || '')}` : ''}`.trim(), { 'Why': plain(d.reason), 'Result': d.result }],
    body_move: d => ['actions', 'Move', plain(d.emote), { 'Thought of': d.thought_of_s != null && `${secs(d.thought_of_s)} before` }],
    llm_error: d => ['problems', 'Model failed', str(d.error || d.message), {}],
    error: d => ['problems', 'Error', str(d.error || d.message), { 'Where': d.where }],
    model_call: d => [d.end === 'failed' ? 'problems' : 'models', `Model call: ${str(d.job).toLowerCase()}`, d.end === 'failed' ? str(d.error) : `${d.end === 'stopped' ? 'Stopped. ' : ''}${splitAnswer(d).answer || 'No words came back.'}`,
      { 'Model': d.model, 'Time': [secs(d.secs), d.first_s != null && `first words after ${secs(d.first_s)}`].filter(Boolean).join(', '), 'Tokens': d.prompt_tokens || d.completion_tokens ? `${d.prompt_tokens} sent, ${d.completion_tokens} back` : '' }],
  };

  /** What a row shows: its group, its title, one line of text, and named details without empty ones. */
  function describe(entry) {
    const d = entry.data || {};
    const [group, title, text, fields] = (WORDS[entry.kind] || (() => ['thinking', first(plain(entry.kind)), '', {}]))(d);
    return { group, title, text: str(text), fields: Object.entries(fields).map(([k, v]) => [k, Array.isArray(v) ? v.filter(Boolean) : str(v).trim()]).filter(([, v]) => v.length) };
  }

  /** Thoughts can come inside the answer or beside it. */
  function splitAnswer(d) {
    const raw = str(d.answer);
    const closed = /^\s*(?:<think>)?([\s\S]*?)<\/think>/.exec(raw);
    const unclosed = closed ? null : /^\s*<think>([\s\S]*)$/.exec(raw);
    const inside = closed || unclosed;
    return { reasoning: [str(d.reasoning), inside ? inside[1] : ''].map(s => s.trim()).filter(Boolean).join('\n\n'), answer: (inside ? raw.slice(inside[0].length) : raw).trim() };
  }

  const api = { describe, splitAnswer };
  if (typeof module !== 'undefined') { module.exports = api; return; }

  const KEEP = 600;
  const box = document.getElementById('thoughts'), rows = document.getElementById('thought-rows'), note = document.getElementById('thought-note');
  const tabs = [...box.querySelectorAll('[data-group]')];
  let last = 0, boot = null, group = 'all', busy = false;
  const make = (tag, cls, text) => { const n = document.createElement(tag); if (cls) n.className = cls; if (text != null) n.textContent = text; return n; };
  const block = (title, text, open) => { const d = make('details', 'block'); d.open = !!open; d.append(make('summary', '', title), make('pre', '', text)); return d; };

  function say() {
    const any = [...rows.children].some(r => !r.hidden);
    note.hidden = any;
    if (!any) note.textContent = rows.children.length ? 'Nothing of this kind yet.' : 'Nothing yet. Talk to her and her thoughts show up here.';
  }
  const show = row => { row.hidden = group !== 'all' && row.dataset.group !== group; };

  async function open(row, entry, seen) {
    if (row.dataset.filled) return;
    row.dataset.filled = '1';
    const body = row.querySelector('.inside');
    body.replaceChildren();
    const dl = make('dl');
    for (const [k, v] of seen.fields) { const dd = make('dd'); if (Array.isArray(v)) for (const line of v) dd.append(make('p', '', line)); else dd.textContent = v; dl.append(make('dt', '', k), dd); }
    body.append(dl);
    if (entry.kind !== 'model_call') { body.append(block('Raw data', JSON.stringify(entry.data, null, 2))); return; }
    const wait = make('p', 'sub', 'Loading'); body.append(wait);
    try {
      const r = await fetch(`/thoughts/${entry.id}`);
      if (r.status === 404) { wait.textContent = 'The full text is gone. Only the newest 80 calls are kept.'; return; }
      if (!r.ok) throw new Error();
      const d = (await r.json()).data, parts = splitAnswer(d);
      if (d.error) body.append(block('Error', d.error, true));
      if (parts.reasoning) body.append(block('Her reasoning', parts.reasoning, true));
      body.append(block('What came back', parts.answer || 'Nothing', true));
      const sent = list(d.sent);
      const all = make('details', 'block'); all.append(make('summary', '', `What was sent: ${sent.length} ${sent.length === 1 ? 'message' : 'messages'}`));
      for (const m of sent) all.append(make('h3', '', { system: 'Instructions', user: 'Said to her', assistant: 'Said by her' }[m.role] || str(m.role)), make('pre', '', str(m.text)));
      const copy = make('button', '', 'Copy all'); copy.type = 'button';
      copy.addEventListener('click', async () => { try { await navigator.clipboard.writeText(JSON.stringify(d, null, 2)); copy.textContent = 'Copied'; } catch { copy.textContent = 'Could not copy'; } setTimeout(() => { copy.textContent = 'Copy all'; }, 2000); });
      body.append(all, copy); wait.remove();
    } catch { wait.textContent = 'Could not load the full text. Close this row and open it again.'; delete row.dataset.filled; }
  }

  function add(entry) {
    const seen = describe(entry), row = make('details', `step ${seen.group}`), head = make('summary');
    row.dataset.group = seen.group;
    const when = new Date(entry.wall * 1000);
    const time = make('time', '', when.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })); time.title = when.toLocaleString();
    head.append(time, make('b', '', seen.title), make('span', 'gist', seen.text));
    row.append(head, make('div', 'inside'));
    row.addEventListener('toggle', () => { if (row.open) void open(row, entry, seen); });
    show(row); rows.prepend(row);
  }

  async function sync() {
    if (busy || document.hidden || !box.classList.contains('current')) return;
    busy = true;
    try {
      const r = await fetch(`/thoughts?after=${last}`);
      if (!r.ok) throw new Error();
      const got = await r.json();
      if ((boot != null && got.boot != null && got.boot !== boot) || got.last < last) {
        rows.replaceChildren();
        last = 0;
        boot = got.boot ?? null;
        busy = false;
        void sync();
        return;
      }
      if (got.boot != null) boot = got.boot;
      last = got.last;
      for (const e of got.entries) add(e);
      while (rows.children.length > KEEP) rows.lastElementChild.remove();
      say();
    } catch { note.hidden = false; note.textContent = 'Could not reach Nova. Trying again.'; }
    finally { busy = false; }
  }
  for (const t of tabs) t.addEventListener('click', () => {
    group = t.dataset.group;
    for (const o of tabs) o.setAttribute('aria-pressed', String(o === t));
    for (const row of rows.children) show(row);
    say();
  });
  new MutationObserver(() => void sync()).observe(box, { attributes: true, attributeFilter: ['class'] });
  document.addEventListener('visibilitychange', () => void sync());
  setInterval(() => void sync(), 1500);
})();
