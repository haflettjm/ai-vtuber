import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

type HistoryLine = { text: string };
export type HistoryTurn = {
  id: number;
  role: string;
  name: string;
  channel: string;
  to: string;
  wall: number | null;
  text: string;
  lines: HistoryLine[];
  interrupted: boolean;
};
export type HistoryPage = { turns: HistoryTurn[]; next: number | null };
const PAGE_SIZE = 50;
class Refused extends Error {}
const box: React.CSSProperties = { border: '1px solid var(--studio-line, var(--border))', borderRadius: 16, background: 'rgba(255,255,255,.025)', padding: '12px 14px', minWidth: 0 };
const muted: React.CSSProperties = { color: 'var(--muted, #bcb1a8)', fontSize: 12, lineHeight: 1.5 };
const object = (v: unknown): Record<string, unknown> | null => v !== null && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : null;
const string = (v: unknown) => typeof v === 'string' ? v : '';
const validId = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v > 0;

/** Validate the cursor before using it in a request; reject broken or repeating pages. */
export function parseHistoryPage(value: unknown, before: number | null): HistoryPage {
  const root = object(value);
  if (!root || !Array.isArray(root.turns) || !(root.next === null || validId(root.next))) throw new Error('Invalid history page');
  if (before !== null && validId(root.next) && root.next >= before) throw new Error('Invalid history cursor');
  const turns = root.turns.map(item => {
    const row = object(item);
    if (!row || !validId(row.id) || (before !== null && row.id >= before)) throw new Error('Invalid history turn');
    const wall = typeof row.wall === 'number' && Number.isFinite(row.wall) && row.wall > 0 && row.wall * 1000 <= 8640000000000000 ? row.wall : null;
    const lines = Array.isArray(row.lines) ? row.lines.map(object).filter((line): line is Record<string, unknown> => line !== null).map(line => ({ text: string(line.text) })).filter(line => line.text.trim()) : [];
    return { id: row.id, role: string(row.role), name: string(row.name), channel: string(row.channel), to: string(row.to), wall, text: string(row.text), lines, interrupted: row.interrupted === true };
  });
  return { turns, next: root.next as number | null };
}
/** Stable ID ordering and deduplication are independent of page arrival order. */
export function mergeHistory(older: HistoryTurn[], current: HistoryTurn[]): HistoryTurn[] {
  const byId = new Map<number, HistoryTurn>();
  for (const turn of [...older, ...current]) byId.set(turn.id, turn);
  return [...byId.values()].sort((a, b) => a.id - b.id);
}
function channel(value: string): string {
  const labels: Record<string, string> = { mic: 'Local mic', typed: 'Typed', mumble: 'Mumble', discord: 'Discord', chat: 'TikTok and chat', stream_chat: 'TikTok and chat' };
  return labels[value.toLowerCase()] || value.replaceAll('_', ' ');
}
function turnText(turn: HistoryTurn): string {
  const lines = turn.lines.map(line => line.text).filter(text => text.trim());
  return lines.length ? lines.join('\n') : turn.text;
}
function label(turn: HistoryTurn): string {
  if (turn.role === 'nova') return ['Nova', turn.to ? `to ${turn.to}` : '', turn.channel ? channel(turn.channel) : '', turn.interrupted ? 'Interrupted' : ''].filter(Boolean).join(' · ');
  return [turn.name.trim() || 'Someone', turn.channel ? channel(turn.channel) : '', turn.interrupted ? 'Interrupted' : ''].filter(Boolean).join(' · ');
}

/** Pure display component, also usable for testing the endpoint's text and attribution. */
export function HistoryEntries({ turns }: { turns: HistoryTurn[] }) {
  return <>{turns.map(turn => <article key={turn.id} style={{ ...box, marginBottom: 8 }}>
    <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'baseline', justifyContent: 'space-between', gap: '4px 12px', marginBottom: 6 }}>
      <strong style={{ fontSize: 12, color: turn.role === 'nova' ? 'var(--studio-orange-soft, #ffc895)' : 'var(--fg, #f7f3ef)', overflowWrap: 'anywhere' }}>{label(turn)}</strong>
      {turn.wall !== null && <time style={muted} dateTime={new Date(turn.wall * 1000).toISOString()}>{new Date(turn.wall * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })}</time>}
    </div>
    <p style={{ margin: 0, fontSize: 13, lineHeight: 1.55, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{turnText(turn)}</p>
  </article>)}</>;
}

/** A read-only saved conversation view. Load older uses the server's exclusive cursor. */
export function HistoryPanel() {
  const [turns, setTurns] = useState<HistoryTurn[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [started, setStarted] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [lastAttempt, setLastAttempt] = useState<'initial' | 'older'>('initial');
  const request = useRef<AbortController | null>(null);
  const requestId = useRef(0);
  const busy = useRef(false);
  const list = useRef<HTMLDivElement>(null);
  const scroll = useRef<{ fromBottom: number } | 'bottom' | null>(null);
  const load = useCallback(async (before: number | null, replace: boolean) => {
    if (!replace && busy.current) return;
    request.current?.abort();
    const controller = new AbortController(); request.current = controller;
    const id = ++requestId.current; busy.current = true;
    setLoading(true); setError(''); setLastAttempt(replace ? 'initial' : 'older');
    try {
      const url = `/conversation?limit=${PAGE_SIZE}${before === null ? '' : `&before=${encodeURIComponent(before)}`}`;
      const response = await fetch(url, { cache: 'no-store', signal: controller.signal });
      if (response.status === 503) throw new Refused('History unavailable while Nova’s model is off.');
      if (!response.ok) throw new Error('History unavailable');
      const page = parseHistoryPage(await response.json(), before);
      if (controller.signal.aborted || id !== requestId.current) return;
      scroll.current = replace ? 'bottom' : list.current ? { fromBottom: list.current.scrollHeight - list.current.scrollTop } : null;
      setTurns(previous => replace ? mergeHistory([], page.turns) : mergeHistory(page.turns, previous));
      setNext(page.next); setStarted(true);
    } catch (reason) {
      if (!controller.signal.aborted && id === requestId.current) setError(reason instanceof Refused ? reason.message : replace ? 'Could not refresh history.' : 'Could not load older messages.');
    } finally {
      if (id === requestId.current) { busy.current = false; setLoading(false); }
    }
  }, []);
  useEffect(() => {
    void load(null, true);
    return () => { request.current?.abort(); requestId.current++; busy.current = false; };
  }, [load]);
  useLayoutEffect(() => {
    const element = list.current, position = scroll.current;
    if (!element || !position) return;
    element.scrollTop = position === 'bottom' ? element.scrollHeight : element.scrollHeight - position.fromBottom;
    scroll.current = null;
  }, [turns]);
  return <section aria-label="Saved conversation" className="history-panel">
    <div className="history-toolbar">
      {started && next !== null && <button type="button" className="control" disabled={loading} onClick={() => void load(next, false)}><span aria-hidden="true">↑</span> {loading && lastAttempt === 'older' ? 'Loading…' : 'Load older'}</button>}
      {loading && lastAttempt === 'initial' && <p role="status" style={muted}>Loading history…</p>}
      <button type="button" className="control history-refresh" aria-label="Refresh history" title="Refresh history" onClick={() => void load(null, true)} disabled={loading}><span aria-hidden="true">↻</span></button>
    </div>
    {error && <p role="alert" style={{ color: '#ffb4ad', margin: '0 0 12px', fontSize: 13 }}>{error}{started && lastAttempt === 'initial' ? ' Showing older results.' : ''}</p>}
    {started && turns.length === 0 && next === null && <p style={muted}>Nothing saved yet.</p>}
    <div ref={list} role="log" aria-label="Saved messages, oldest first" aria-live="off" tabIndex={0} className="history-list"><HistoryEntries turns={turns} /></div>
  </section>;
}
export default HistoryPanel;
