let lastBundle = null;
const el = id => document.getElementById(id);
const postJson = (url, body = {}) => fetch(url, {
  method: 'POST',
  headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
  body: JSON.stringify(body),
}).then(r => r.json().catch(() => ({ ok: r.ok })));

function setKv(node, rows) {
  node.innerHTML = rows.map(([k, v]) => `<span>${k}</span><span>${v ?? 'n/a'}</span>`).join('');
}

function fmt(v, suffix = '') {
  return (v === null || v === undefined || Number.isNaN(v)) ? '-' : `${Number(v).toFixed(v >= 100 ? 0 : 1)}${suffix}`;
}

function render(b) {
  lastBundle = b;
  const sc = b.health_score ?? 0;
  const scoreEl = el('health-score');
  scoreEl.textContent = `${sc}/100`;
  scoreEl.className = `dbg-score ${sc >= 85 ? 'dbg-ok' : sc >= 60 ? 'dbg-warn' : 'dbg-err'}`;
  el('health-note').textContent = `${(b.findings || []).length} finding(s) · stage ${b.stage?.watched ? 'connected' : 'offline'} · ${b.persona_mode || 'unknown'} mode`;

  const sel = b.brains?.selected || {};
  setKv(el('models-kv'), [
    ['Speaker', sel.speaker || b.brains?.active || '-'],
    ['Thinker', sel.thinker || '-'],
    ['Vision', sel.vision || '-'],
    ['Pi harness', b.pi?.enabled ? (b.pi?.busy ? 'busy' : 'online') : 'off'],
    ['Shadowed skills', (b.skills?.shadowed_overrides || []).length],
  ]);

  const mv = b.moves || {};
  setKv(el('moves-kv'), [
    ['Saved moves', mv.total ?? 0],
    ['Auto cached', mv.auto_count ?? 0],
    ['Avg stretch', mv.avg_stretch_ratio ? `${mv.avg_stretch_ratio}x` : '-'],
    ['Max foot slide', mv.max_foot_slide_cm ? `${mv.max_foot_slide_cm} cm` : '-'],
    ['Max jolt', mv.max_jolt ?? '-'],
  ]);

  const findings = b.findings || [];
  el('findings-list').innerHTML = findings.length
    ? findings.map(f => `<div class="dbg-finding ${f.severity === 'error' ? 'error' : ''}">
        <strong>[${f.subsystem}] ${f.summary}</strong>
        <div class="dbg-meta">Metric: ${f.metric} = ${JSON.stringify(f.value)} (target: ${f.target}) · Fix: ${f.suggested_action}</div>
      </div>`).join('')
    : '<span class="dbg-ok">All checked subsystems are healthy.</span>';

  const wins = b.stage?.windows || {};
  const keys = Object.keys(wins);
  el('stage-windows').innerHTML = keys.length ? keys.map(k => {
    const w = wins[k];
    return `<div class="dbg-card">
      <h2>Window: ${k} (${w.rig_tier || 'unknown'})</h2>
      <div class="dbg-kv">
        <span>FPS / avg dt</span><span>${fmt(w.fps)} / ${fmt(w.dt_avg_ms, ' ms')}</span>
        <span>Phase / emotion</span><span>${w.phase || '-'} / ${w.emotion || '-'}</span>
        <span>Motion writer</span><span>${w.motion_writer || '-'}</span>
        <span>Active clip</span><span>${w.active_vrma || 'none'}</span>
        <span>FootIK / Loco</span><span>${fmt(w.foot_ik_weight)} / ${fmt(w.locomotion_weight)}</span>
        <span>Knee bend / Pelvis</span><span>${fmt(w.knee_bend_deg, '°')} / ${fmt(w.pelvis_tilt_deg, '°')}</span>
        <span>Foot slide</span><span>${fmt(w.foot_slide_cm, ' cm')}</span>
        <span>Queue depth</span><span>${w.move_queue_depth ?? 0}</span>
        <span>Face bindings / active</span><span>${w.face_rig_bindings ?? 0} / ${w.face_active_channels ?? 0}</span>
        <span>Smile / Brow max</span><span>${fmt(w.smile_max)} / ${fmt(w.brow_span)}</span>
        <span>Neuro prosody / blinks</span><span>${fmt(w.neuro_prosody_max)} / ${w.blink_count ?? 0}</span>
        <span>Visemes ok / stale</span><span>${w.visemes_ok ?? 0} / ${w.visemes_dropped_stale ?? 0}</span>
      </div>
      <div class="dbg-meta" style="margin-top:6px">${w.posture_summary || ''}</div>
    </div>`;
  }).join('') : '<div class="dbg-meta">No stage window has reported telemetry yet.</div>';

  const hists = b.telemetry?.histograms || {};
  el('hist-body').innerHTML = Object.entries(hists).map(([name, val]) => {
    const w = val.window_5m || {};
    if (!w.count && !w.total_count) return '';
    return `<tr><td>${name}</td><td>${w.count ?? 0}</td><td>${fmt(w.p50)}</td><td>${fmt(w.p95)}</td><td>${fmt(w.p99)}</td><td>${fmt(w.max)}</td></tr>`;
  }).join('');

  el('moves-body').innerHTML = (mv.moves || []).slice(0, 40).map(m => `<tr>
    <td>${m.name}</td><td>${m.requested_s ?? '-'}</td><td>${m.actual_s}</td>
    <td>${m.stretch_ratio ? `${m.stretch_ratio}x` : '-'}</td><td>${m.pose_count}</td>
    <td>${m.hips_usual ?? '-'}</td><td>${m.hands_usual ?? '-'}</td>
    <td>${m.jolt ?? '-'}</td><td>${m.foot_slide_cm ?? '-'}</td><td>${m.liking}</td>
  </tr>`).join('');

  el('calls-list').innerHTML = (b.recent_model_calls || []).slice(0, 12).map(c => {
    const d = c.data || {};
    return `<div style="margin-bottom:5px"><strong>${d.job || 'call'}</strong> (${d.model || '-'}) · ${fmt(d.secs, 's')} · ${d.end || '-'}${d.error ? ` · <span class="dbg-err">${d.error}</span>` : ''}</div>`;
  }).join('') || 'No recent model calls.';

  el('traces-list').innerHTML = (b.telemetry?.recent_traces || []).slice(0, 12).map(tr =>
    `<div><button data-trace="${tr.trace_id}" style="all:unset;cursor:pointer;text-decoration:underline">${tr.trace_id}</button> · ${tr.kind} · ${fmt(tr.duration_ms, ' ms')} · ${tr.span_count} spans${tr.errors ? ` · <span class="dbg-err">${tr.errors} err</span>` : ''}</div>`
  ).join('') || 'No traces yet.';
}

async function refresh() {
  const errEl = el('dbg-error');
  try {
    const r = await fetch('/debug/bundle', { cache: 'no-store' });
    if (!r.ok) {
      throw new Error(`HTTP ${r.status} while loading /debug/bundle`);
    }
    const b = await r.json();
    if (errEl) { errEl.hidden = true; errEl.textContent = ''; }
    render(b);
  } catch (err) {
    if (errEl) {
      errEl.hidden = false;
      errEl.textContent = `Could not load diagnostics: ${err?.message || err}`;
    }
  }
}

el('btn-refresh').onclick = refresh;
el('btn-copy').onclick = async () => {
  if (!lastBundle) await refresh();
  await navigator.clipboard.writeText(JSON.stringify(lastBundle, null, 2));
  el('bench-status').textContent = 'Copied diagnostic bundle JSON to clipboard.';
};
el('btn-snap').onclick = async () => {
  const r = await fetch('/avatar/snapshot/capture', { method: 'POST', headers: { 'x-vtuber': '1' } });
  if (!r.ok) { el('bench-status').textContent = 'Snapshot unavailable (no open stage).'; return; }
  const data = await r.json();
  const wrap = el('stage-snap-wrap');
  wrap.innerHTML = '';
  const img = document.createElement('img');
  img.className = 'dbg-snap';
  img.alt = 'Live stage snapshot';
  img.style.maxWidth = '480px';
  img.src = data.data_url;
  wrap.appendChild(img);
  el('bench-status').textContent = `Captured snapshot ${data.width}x${data.height} (${data.scene}).`;
};
el('btn-purge-bad').onclick = async () => {
  const res = await postJson('/debug/moves/purge-auto', { only_bad: true });
  el('bench-status').textContent = `Purged ${res.removed ?? 0} bad auto move(s).`;
  refresh();
};
el('btn-purge-all').onclick = async () => {
  const res = await postJson('/debug/moves/purge-auto', { only_bad: false });
  el('bench-status').textContent = `Purged ${res.removed ?? 0} auto move(s).`;
  refresh();
};
el('btn-clear-skills').onclick = async () => {
  const res = await postJson('/debug/skills/clear-overrides');
  el('bench-status').textContent = `Cleared ${(res.removed || []).length} shadowed skill override(s).`;
  refresh();
};
el('btn-build-move').onclick = async () => {
  const about = el('move-prompt').value.trim();
  if (!about) return;
  el('bench-status').textContent = `Building "${about}"...`;
  const res = await postJson('/avatar/moves', { about });
  el('bench-status').textContent = res.error ? `Failed: ${res.error}` : `Started move job #${res.id}. Watch stage inspector below.`;
  setTimeout(refresh, 1500);
};
el('btn-fire-emote').onclick = async () => {
  const gesture = el('sel-emote').value;
  await postJson('/avatar/stage', { set: {}, do: { gesture } });
  el('bench-status').textContent = `Fired emote: ${gesture}`;
};
el('btn-fire-expr').onclick = async () => {
  const expression = el('sel-expr').value;
  await postJson('/avatar/stage', { set: {}, do: { expression } });
  el('bench-status').textContent = `Fired face expression: ${expression}`;
};
el('traces-list').onclick = async ev => {
  const tid = ev.target?.dataset?.trace;
  if (!tid) return;
  const data = await fetch(`/telemetry/traces/${encodeURIComponent(tid)}`, { cache: 'no-store' }).then(r => r.json());
  const pre = el('trace-detail');
  pre.textContent = JSON.stringify(data, null, 2);
  pre.style.display = 'block';
};

refresh();
setInterval(() => { if (el('chk-auto').checked) refresh(); }, 2000);
