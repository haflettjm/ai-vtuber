// Performance view for the console. It stands alone: the page only passes on each event
// ("nova" on window), so a new page layout cannot lose it.
(() => {
const el = (tag, props = {}, ...kids) => { const n = Object.assign(document.createElement(tag), props); n.append(...kids); return n; };
const css = `
#perf{position:fixed;inset:auto 0 0 0;height:min(56vh,560px);z-index:40;background:var(--panel);border-top:1px solid var(--line);display:grid;grid-template-rows:auto minmax(0,1fr);box-shadow:0 -12px 32px #0008}
#perf[hidden],#perf [hidden]{display:none!important}
#perf .top{display:flex;gap:8px;align-items:center;padding:10px 20px;border-bottom:1px solid var(--line);flex-wrap:wrap}
#perf .top h2{margin-right:8px}#perf .top .end{margin-left:auto;display:flex;gap:8px}
#perf [role=tab][aria-selected=true]{border-color:var(--blue);color:var(--blue)}
#perf .pane{overflow:auto;padding:14px 20px}
#perf .tiles{display:grid;grid-template-columns:repeat(auto-fill,minmax(210px,1fr));gap:12px}
#perf .tile{background:var(--card);border:1px solid var(--line);border-radius:var(--radius);padding:10px 12px}
#perf .tile span{color:var(--mute);font-size:12.5px;display:block}
#perf .tile b{font-size:19px;font-variant-numeric:tabular-nums;font-weight:650}
#perf .tile small{color:var(--mute);margin-left:6px;font-size:12px}
#perf .tile svg{display:block;width:100%;height:34px;margin-top:6px;stroke:var(--blue);stroke-width:1.5}
#perf .tile.bad b{color:var(--amber)}
#perf table{width:100%;border-collapse:collapse;font-size:13px;font-variant-numeric:tabular-nums}
#perf th,#perf td{text-align:right;padding:6px 8px;border-bottom:1px solid var(--line);white-space:nowrap}
#perf th{color:var(--mute);font-weight:550;position:sticky;top:-14px;background:var(--panel)}
#perf th:first-child,#perf td:first-child,#perf .said{text-align:left}
#perf .said{white-space:normal;min-width:180px;color:var(--mute)}
#perf .slow{color:var(--amber)}#perf tr.sum td{font-weight:650}
#perf .log{font:12px/1.6 ui-monospace,monospace}
#perf .log details{border-bottom:1px solid var(--line);padding:3px 0}
#perf .log summary{cursor:pointer;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
#perf .log i{font-style:normal;color:var(--mute);margin-right:10px}#perf .log b{color:var(--blue);margin-right:10px;font-weight:600}
#perf .log .err b{color:var(--red)}
#perf .log pre{margin:4px 0 8px;white-space:pre-wrap;overflow-wrap:anywhere;color:var(--mute)}
#perf input{padding:0 10px;min-height:36px}
#perf .none{color:var(--mute)}
#perf .use h3{margin:16px 0 4px}#perf .use td small{display:block;color:var(--mute);font-size:11.5px}#perf .use td.none{font-style:italic}
#perf .use .range{display:flex;gap:8px;align-items:center;flex-wrap:wrap;margin-bottom:12px}
#perf .use [aria-pressed=true]{border-color:var(--blue);color:var(--blue)}#perf .use p{text-align:left;margin:10px 0 0;padding:0;max-width:none;font-size:12.5px}
@media(max-width:700px){#perf{height:70vh}#perf .top{padding:10px 12px}#perf .pane{padding:12px}}`;
document.head.append(el('style', { textContent: css }));

const LOG_MAX = 500, KEEP = 60;
const log = [], replies = [], series = {};
let paused = false, filter = '', tab = 'live', dirty = true;
const open = el('button', { type: 'button', textContent: 'Performance', title: 'Timings, load and the event log' });
open.setAttribute('aria-expanded', 'false');
open.setAttribute('aria-controls', 'perf');
document.querySelector('header .controls')?.prepend(open);

const panes = { live: el('div', { className: 'pane tiles' }), replies: el('div', { className: 'pane' }), usage: el('div', { className: 'pane use' }), log: el('div', { className: 'pane log' }) };
const tabs = {};
const strip = el('div', { className: 'top' }, el('h2', { textContent: 'Performance' }));
const tablist = el('div', { style: 'display:flex;gap:8px' });
tablist.setAttribute('role', 'tablist');
for (const [k, name] of [['live', 'Live'], ['replies', 'Reply timings'], ['usage', 'Token use'], ['log', 'Event log']]) {
  const b = tabs[k] = el('button', { type: 'button', textContent: name, id: 'perf-tab-' + k, onclick: () => show(k) });
  b.setAttribute('role', 'tab');
  b.setAttribute('aria-controls', 'perf-' + k);
  panes[k].id = 'perf-' + k;
  panes[k].setAttribute('role', 'tabpanel');
  panes[k].setAttribute('aria-labelledby', b.id);
  tablist.append(b);
}
const find = el('input', { type: 'search', placeholder: 'Filter events', oninput: () => { filter = find.value.trim().toLowerCase(); draw(true); } });
find.setAttribute('aria-label', 'Filter events');
const hold = el('button', { type: 'button', textContent: 'Pause', onclick: () => { paused = !paused; hold.textContent = paused ? 'Resume' : 'Pause'; draw(true); } });
const save = el('button', { type: 'button', textContent: 'Save log', onclick: () => {
  const a = el('a', { href: URL.createObjectURL(new Blob([log.map(e => JSON.stringify(e)).join('\n')], { type: 'application/jsonl' })), download: 'nova-events.jsonl' });
  a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 1000);
} });
const close = el('button', { type: 'button', textContent: 'Close', onclick: () => toggle(false) });
strip.append(tablist, el('div', { className: 'end' }, find, hold, save, close));
const box = el('div', { id: 'perf', hidden: true }, strip, ...Object.values(panes));
box.setAttribute('role', 'region');
box.setAttribute('aria-label', 'Performance');
document.body.append(box);

function toggle(on) {
  box.hidden = !on;
  open.setAttribute('aria-expanded', String(on));
  if (on) { show(tab); poll(); tabs[tab].focus(); } else open.focus();
}
open.onclick = () => toggle(box.hidden);
addEventListener('keydown', e => { if (e.key === 'Escape' && !box.hidden && !e.defaultPrevented) toggle(false); });
tablist.addEventListener('keydown', e => {
  const names = Object.keys(tabs), step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  show(names[(names.indexOf(tab) + step + names.length) % names.length]);
  tabs[tab].focus();
});
function show(k) {
  tab = k;
  for (const n in panes) { panes[n].hidden = n !== k; tabs[n].setAttribute('aria-selected', String(n === k)); tabs[n].tabIndex = n === k ? 0 : -1; }
  find.hidden = hold.hidden = save.hidden = k !== 'log';
  if (k === 'usage') pollUsage();
  draw(true);
}

const s = x => x == null ? '--' : x.toFixed(2) + ' s';
const ms = x => x == null ? '--' : Math.round(x) + ' ms';
const gb = x => x == null ? '--' : (x / 1e9).toFixed(1) + ' GB';
const note = (k, v) => { if (v == null || !Number.isFinite(v)) return; (series[k] ??= []).push(v); if (series[k].length > KEEP) series[k].shift(); dirty = true; };

// One row per reply, put together from when each step was reached.
let turn = {};
function onEvent(e) {
  const d = e.data || {}, t = e.wall || Date.now() / 1000;
  if (e.type === 'perf') { note('vad', d.vad_us_avg / 1000); note('backlog', d.backlog_ms_max); }
  if (e.type === 'avatar_telemetry') { const m = d.sample || d; note('fps', m.fps); note('hitch', m.dt_max_ms); }
  if (e.type === 'voice_end') { if (!turn.user) turn = { end: t }; }
  else if (e.type === 'final_text') { note('asr', d.asr_s); note('rtf', d.rtf); if (!turn.user) Object.assign(turn, { text: t, asr: d.asr_s, rtf: d.rtf }); }
  else if (e.type === 'operator_decision') { note('gate', d.latency_ms); if (!turn.user) turn.gate = d.latency_ms; }
  else if (e.type === 'user_turn') turn.user = t;
  else if (e.type === 'speech_start' && !d.filler) turn.speak = t;
  else if (e.type === 'reply') {
    const m = d.timings || {}, out = m.speaker_tokens?.[1];
    const row = { at: t, said: d.text || '', gate: turn.gate, asr: turn.asr, rtf: turn.rtf, memory: m.retrieve_ms, model: m.speaker_s,
      tokens: m.speaker_tokens, rate: out && m.speaker_s ? out / m.speaker_s : null, total: m.total_s, end: turn.end, ttfa: turn.ttfa };
    replies.unshift(row); if (replies.length > KEEP) replies.pop();
    note('model', row.model); note('rate', row.rate);
    waitFor(row);
  }
  else if (e.type === 'speech_end' && !d.filler) {
    turn.ttfa = d.ttfa_ms; note('ttfa', d.ttfa_ms);
    // The reply event can come before or after the voice ends.
    if (replies[0] && replies[0].ttfa == null && t - replies[0].at < 60) { replies[0].ttfa = d.ttfa_ms; waitFor(replies[0]); }
    else if (turn.speak) turn.left = true;
    if (!turn.left || replies[0]?.wait != null) turn = {};
  }
  else if (e.type === 'turn_cancel') turn = {};
  if (e.type === 'speech_viseme') return;
  log.push(e); if (log.length > LOG_MAX) log.shift();
  dirty = true;
}
function waitFor(row) {
  if (row.wait == null && row.end && turn.speak && row.ttfa != null) row.wait = turn.speak - row.end + row.ttfa / 1000;
}
addEventListener('nova', e => onEvent(e.detail));

function line(k) {
  const v = series[k] || [];
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 100 30'); svg.setAttribute('preserveAspectRatio', 'none'); svg.setAttribute('aria-hidden', 'true');
  if (v.length > 1) {
    const top = Math.max(...v) * 1.1 || 1, p = document.createElementNS(svg.namespaceURI, 'polyline');
    p.setAttribute('points', v.map((y, i) => `${(100 * i / (v.length - 1)).toFixed(1)},${(29 - 28 * y / top).toFixed(1)}`).join(' '));
    p.setAttribute('vector-effect', 'non-scaling-stroke');
    svg.append(p);
  }
  return svg;
}
let machine = {};
function drawLive() {
  const last = k => series[k]?.at(-1), g = machine.gpu;
  const pc = x => x == null ? '--' : Math.round(x) + '%';
  const tiles = [
    ['Graphics card', pc(g?.busy_pct), '', 'gpu', g?.busy_pct > 95],
    ['Graphics memory', gb(g?.vram_used), 'of ' + gb(g?.vram_total), 'vram', g && g.vram_used / g.vram_total > .95],
    ['Processor', pc(machine.cpu_pct), '', 'cpu', machine.cpu_pct > 90],
    ['Nova’s processor use', pc(machine.nova_cpu_pct), '100% is one core', 'own'],
    ['Memory', gb(machine.ram_used), 'of ' + gb(machine.ram_total) + ', Nova ' + gb(machine.nova_ram), 'ram', machine.ram_used / machine.ram_total > .92],
    ['Avatar frame rate', last('fps') == null ? '--' : Math.round(last('fps')) + ' fps', last('hitch') == null ? 'avatar page closed' : 'slowest frame ' + ms(last('hitch')), 'fps', last('fps') < 30],
    ['Voice detection', last('vad') == null ? '--' : last('vad').toFixed(2) + ' ms', 'per audio frame', 'vad'],
    ['Audio waiting', ms(last('backlog')), 'longest queue', 'backlog', last('backlog') > 100],
    ['Whisper', s(last('asr')), last('rtf') == null ? '' : last('rtf').toFixed(2) + 'x real time', 'asr', last('rtf') > .5],
    ['Turn decision', ms(last('gate')), '', 'gate', last('gate') > 500],
    ['Language model', s(last('model')), last('rate') == null ? '' : last('rate').toFixed(0) + ' tokens/s', 'model', last('model') > 3],
    ['First sound of her voice', ms(last('ttfa')), '', 'ttfa', last('ttfa') > 600],
  ];
  panes.live.replaceChildren(...tiles.map(([name, v, more, k, bad]) => el('div', { className: 'tile' + (bad ? ' bad' : '') },
    el('span', { textContent: name }), el('b', { textContent: v }), el('small', { textContent: more }), line(k))));
}
function drawReplies() {
  if (!replies.length) { panes.replies.replaceChildren(el('p', { className: 'none', textContent: 'No replies since this page opened' })); return; }
  const cols = [['Whisper', 'asr', s, 1.5], ['Turn decision', 'gate', ms, 500], ['Memory', 'memory', ms, 100], ['Model', 'model', s, 3],
    ['Tokens/s', 'rate', x => x == null ? '--' : x.toFixed(0)], ['First sound', 'ttfa', ms, 600], ['Reply made in', 'total', s, 3], ['Wait they had', 'wait', s, 4]];
  const cell = (r, [, k, f, slow]) => el('td', { textContent: f(r[k]), className: slow && r[k] > slow ? 'slow' : '' });
  const mid = k => { const v = replies.map(r => r[k]).filter(x => x != null).sort((a, b) => a - b); return v.length ? v[Math.floor((v.length - 1) / 2)] : null; };
  const head = el('tr', {}, el('th', { textContent: 'Time' }), ...cols.map(c => el('th', { textContent: c[0] })), el('th', { className: 'said', textContent: 'She said' }));
  const typical = Object.fromEntries(cols.map(c => [c[1], mid(c[1])]));
  panes.replies.replaceChildren(el('table', {}, el('thead', {}, head), el('tbody', {},
    el('tr', { className: 'sum' }, el('td', { textContent: 'Typical' }), ...cols.map(c => cell(typical, c)), el('td')),
    ...replies.map(r => el('tr', {}, el('td', { textContent: new Date(r.at * 1000).toLocaleTimeString() }), ...cols.map(c => cell(r, c)), el('td', { className: 'said', textContent: r.said.slice(0, 120) }))))));
}
function drawLog() {
  const hits = log.filter(e => !filter ? !['perf', 'avatar_telemetry'].includes(e.type) : JSON.stringify(e).toLowerCase().includes(filter)).slice(-200).reverse();
  panes.log.replaceChildren(...(hits.length ? hits.map(e => {
    const row = el('details', { className: /error/.test(e.type) ? 'err' : '' }, el('summary', {},
      el('i', { textContent: new Date((e.wall || 0) * 1000).toLocaleTimeString() }), el('b', { textContent: e.type }), JSON.stringify(e.data ?? {}).slice(0, 220)));
    row.addEventListener('toggle', () => { if (row.open && !row.querySelector('pre')) row.append(el('pre', { textContent: JSON.stringify(e.data, null, 2) })); });
    return row;
  }) : [el('p', { className: 'none', textContent: filter ? 'No events match' : 'No events since this page opened' })]));
}
function draw(force) {
  if (box.hidden || (!force && !dirty)) return;
  // Leave the log alone while it is paused or someone is reading an entry.
  if (tab === 'log' && !force && (paused || panes.log.scrollTop > 0 || panes.log.querySelector('details[open]'))) return;
  dirty = false;
  ({ live: drawLive, replies: drawReplies, usage: drawUsage, log: drawLog })[tab]();
}
// What the models used. Counted by Nova herself (src/usage.rs); null means nobody reported it.
let usage = null, usageText = '', usageError = false, askingUsage = false, range = 'session';
const ranges = { session: 'This session', today: 'Today', all: 'All time' };
const rangeBar = el('div', { className: 'range' }), usageBody = el('div');
const rangeButtons = Object.entries(ranges).map(([k, name]) => {
  const b = el('button', { type: 'button', textContent: name, onclick: () => { range = k; draw(true); } });
  b.dataset.range = k;
  return b;
});
const since = el('span', { className: 'none' });
rangeBar.setAttribute('role', 'group');
rangeBar.setAttribute('aria-label', 'Period');
rangeBar.append(...rangeButtons, since);
panes.usage.append(rangeBar, usageBody);

const num = x => x == null ? 'unknown' : Math.round(x).toLocaleString();
const usd = x => x == null ? 'unknown' : x === 0 ? '$0' : '$' + x.toFixed(x < .01 ? 6 : x < 1 ? 4 : 2);
const pct = x => x == null ? 'unknown' : x.toFixed(1) + '%';
const plural = (n, one, many = one + 's') => `${num(n)} ${n === 1 ? one : many}`;
const useCell = (text, small = '') => {
  const td = el('td', { textContent: text, className: text === 'unknown' ? 'none' : '' });
  if (small) td.append(el('small', { textContent: small }));
  return td;
};
const callsCell = r => useCell(num(r.calls), [r.failed && plural(r.failed, 'failed', 'failed'), r.cancelled && plural(r.cancelled, 'cut off', 'cut off')].filter(Boolean).join(', '));
const useTable = (label, heads, rows) => {
  const table = el('table', {}, el('thead', {}, el('tr', {}, ...heads.map(h => el('th', { textContent: h, scope: 'col' })))), el('tbody', {}, ...rows));
  table.setAttribute('aria-label', label);
  return table;
};
const useCols = [['Tokens in', 'input', num], ['From cache', 'cached', num], ['Cache hits', 'cache_hit_pct', pct], ['Written to cache', 'cache_write', num],
  ['Tokens out', 'output', num], ['Reasoning', 'reasoning', num], ['Cost reported', 'cost_usd', usd], ['Cost at list price', 'estimate_usd', usd]];
function useRow(name, where, r, sum) {
  const answered = r.calls - r.unknown;
  const first = el('td', { textContent: name });
  if (where) first.append(el('small', { textContent: where }));
  return el('tr', { className: sum ? 'sum' : '' }, first, callsCell(r), useCell(num(r.unknown)), ...useCols.map(([, k, f]) => {
    const n = r.reported_by[k === 'cache_hit_pct' ? 'cached' : k];
    return useCell(f(r[k]), r[k] != null && n < answered ? `from ${num(n)} of ${plural(answered, 'call')}` : '');
  }));
}
function useTile(name, value, more) {
  return el('div', { className: 'tile' }, el('span', { textContent: name }), el('b', { textContent: value }), el('small', { textContent: more }));
}
function drawUsage() {
  for (const b of rangeButtons) b.setAttribute('aria-pressed', String(b.dataset.range === range));
  if (!usage) { since.textContent = ''; usageBody.replaceChildren(el('p', { className: 'none', textContent: usageError ? 'Nova did not answer. Trying again.' : 'Loading' })); return; }
  const u = usage[range], t = u.total, money = usage.balance, heads = ['Calls', 'No usage reported', ...useCols.map(c => c[0])];
  since.textContent = (u.since ? 'since ' + new Date(u.since * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) : '') + (usageError ? '. Nova did not answer just now, so these figures may be old' : '');
  const parts = [];
  if (t.calls || money) parts.push(el('div', { className: 'tiles' },
    useTile('Tokens in', num(t.input), ''), useTile('From cache', num(t.cached), t.cache_hit_pct == null ? '' : pct(t.cache_hit_pct) + ' of tokens in'), useTile('Tokens out', num(t.output), ''),
    useTile(t.cost_usd != null ? 'Cost reported' : 'Estimated cost', usd(t.cost_usd ?? t.estimate_usd), t.cost_usd != null && t.estimate_usd != null ? usd(t.estimate_usd) + ' at list price' : ''),
    ...(money ? [useTile('Left on the account', usd(money.remaining_usd), money.at ? 'at ' + new Date(money.at * 1000).toLocaleTimeString() : money.error || '')] : [])));
  if (u.jev && u.jev.calls) parts.push(
    el('h3', { textContent: 'TypeSafe Jev (Turn & overlap decisions)' }),
    el('div', { className: 'tiles' },
      useTile('Jev decisions', num(u.jev.calls), [u.jev.failed && plural(u.jev.failed, 'failed', 'failed'), u.jev.cancelled && plural(u.jev.cancelled, 'timed out', 'timed out')].filter(Boolean).join(', ')),
      useTile('Jev tokens in', num(u.jev.input_tokens), u.jev.avg_input_tokens == null ? '' : Math.round(u.jev.avg_input_tokens) + ' avg/call'),
      useTile('Jev cost ($0.042/M)', usd(u.jev.effective_cost_usd), 'output free'),
      useTile('Per 1k decisions', usd(u.jev.cost_per_1k_calls_usd), '')));
  if (t.calls) parts.push(
    el('h3', { textContent: 'By model' }), useTable('Token use by model', ['Model', ...heads],
      [...u.models.map(r => useRow(r.model, r.host, r)), ...(u.models.length > 1 ? [useRow('All models', '', t, true)] : [])]),
    el('h3', { textContent: 'By job' }), useTable('Token use by job', ['Job', ...heads], u.jobs.map(r => useRow(r.job, '', r))),
    el('p', { className: 'none note', textContent: 'Tokens from cache are part of tokens in, and reasoning is part of tokens out. The list price leaves out cache discounts the provider does not list.'
      + (t.unknown ? ` ${plural(t.unknown, 'call')} ended without a usage report, so the real totals can be higher.` : '') }));
  else parts.push(el('p', { className: 'none', textContent: 'No language model calls in this period' }));
  if (u.speech.length) parts.push(el('h3', { textContent: 'Voice and hearing' }), useTable('Voice and hearing', ['Model', 'Job', 'Calls', 'Sent', 'Billed'],
    u.speech.map(r => el('tr', {}, (() => { const td = el('td', { textContent: r.model }); td.append(el('small', { textContent: r.host })); return td; })(), el('td', { textContent: r.job }), callsCell(r),
      useCell(r.unit === 'seconds' ? num(r.amount) + ' s of sound' : plural(r.amount, 'character')),
      r.host === 'this computer' ? useCell('nothing') : useCell(r.billed == null ? 'unknown' : plural(r.billed, 'character'), r.billed != null && r.billed_by < r.calls ? `from ${num(r.billed_by)} of ${plural(r.calls, 'call')}` : '')))));
  usageBody.replaceChildren(...parts);
}
async function pollUsage() {
  if (askingUsage || box.hidden || tab !== 'usage' || document.hidden) return;
  askingUsage = true;
  const failed = usageError;
  try {
    const r = await fetch('/usage?day_start=' + new Date().setHours(0, 0, 0, 0) / 1000);
    if (!r.ok) throw new Error(r.status);
    const text = await r.text();
    usageError = false;
    if (text !== usageText || failed) { usageText = text; usage = JSON.parse(text); dirty = true; }
  } catch (_) { usageError = true; dirty ||= !failed; }
  askingUsage = false;
}
let polling = false;
let telemetry = null;
async function poll() {
  if (polling || document.hidden || document.documentElement.classList.contains('studio-embed')) return;
  polling = true;
  try {
    const r = await fetch('/telemetry');
    if (r.ok) {
      telemetry = await r.json();
      machine = telemetry.machine || {};
      note('gpu', machine.gpu?.busy_pct); note('vram', machine.gpu?.vram_used); note('cpu', machine.cpu_pct); note('own', machine.nova_cpu_pct); note('ram', machine.ram_used);
      const m2e = telemetry.histograms?.mouth_to_ear_ms?.window_5m?.p50;
      const bi = telemetry.histograms?.barge_in_stop_ms?.window_5m?.p50;
      const pi = telemetry.histograms?.pi_run_ms?.window_5m?.p50;
      note('m2e', m2e); note('barge', bi); note('pi', pi);
    } else {
      const rp = await fetch('/perf');
      if (rp.ok) {
        machine = await rp.json();
        note('gpu', machine.gpu?.busy_pct); note('vram', machine.gpu?.vram_used); note('cpu', machine.cpu_pct); note('own', machine.nova_cpu_pct); note('ram', machine.ram_used);
      }
    }
  } catch (_) { machine = {}; dirty = true; }
  polling = false;
}
setInterval(poll, 2000);
setInterval(pollUsage, 2000);
setInterval(draw, 1000);
poll();
})();
