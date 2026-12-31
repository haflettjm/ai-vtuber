import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import type { UIMessage } from 'ai';
import {
  IconActivityHeartbeat, IconAdjustmentsHorizontal, IconArrowRight,
  IconArrowUpRight, IconMessageCircle, IconMessages, IconMicrophone,
  IconMicrophoneOff, IconPlayerStopFilled, IconSparkles, IconUserCircle,
  IconVolume, IconVolumeOff,
} from '@tabler/icons-react';
import { AgentChat } from './vendor/agent-elements/components/agent-chat';
import { createStudioEvents } from '../../src/ui/studio-events.js';
import './styles.css';

type View = 'conversation' | 'performance' | 'avatar' | 'controls';
type Mutes = { local_input?: boolean; local_output?: boolean; deafened?: boolean };
type Entry = { eventType: string; t: number | null; metrics: Record<string, number>; message?: string; reason?: string; warnings?: string[]; phase?: string; rig?: string };
type Message = { role: 'user' | 'assistant' | 'system'; source: string; author: string | null; text: string };
const filters = [['all', 'All'], ['mic', 'Mic'], ['typed', 'Typed'], ['mumble', 'Mumble'], ['discord', 'Discord'], ['chat', 'Stream chat'], ['unknown', 'Other']] as const;
const names: Record<View, string> = { conversation: 'Conversation', performance: 'Performance log', avatar: 'Avatar studio', controls: 'Session controls' };
const viewIcons = { conversation: IconMessages, performance: IconActivityHeartbeat, avatar: IconUserCircle, controls: IconAdjustmentsHorizontal } satisfies Record<View, React.ElementType>;

async function post(path: string, body?: unknown) {
  const result = await fetch(path, { method: 'POST', headers: { 'x-vtuber': '1', ...(body === undefined ? {} : { 'content-type': 'application/json' }) }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
  if (!result.ok) throw new Error(`Request failed (${result.status})`);
  return result;
}

function App() {
  const events = useMemo(() => createStudioEvents(), []);
  const [view, setView] = useState<View>('conversation');
  const [avatarLoaded, setAvatarLoaded] = useState(false);
  const [widePreview, setWidePreview] = useState(() => window.matchMedia('(min-width: 1001px)').matches);
  const [profileRect, setProfileRect] = useState<{left: number; top: number; width: number; height: number} | null>(null);
  const [filter, setFilter] = useState('all');
  const [logFilter, setLogFilter] = useState<'all' | 'avatar' | 'voice'>('all');
  const [version, setVersion] = useState(0);
  const [connected, setConnected] = useState(false);
  const [activity, setActivity] = useState('Connecting');
  const activityState = useRef({ listening: false, thinking: false, speaking: false });
  const avatarFrame = useRef<HTMLIFrameElement>(null);
  const profileSlot = useRef<HTMLDivElement>(null);
  const [mutes, setMutes] = useState<Mutes>({});
  const [error, setError] = useState('');

  async function refreshMutes() {
    try { const r = await fetch('/mutes'); if (!r.ok) throw new Error('Mute state unavailable'); setMutes(await r.json()); }
    catch { setMutes({}); }
  }
  useEffect(() => {
    void refreshMutes();
    const timer = window.setInterval(() => void refreshMutes(), 3000);
    const onFocus = () => void refreshMutes();
    window.addEventListener('focus', onFocus);
    const stream = new EventSource('/events');
    stream.onopen = () => { activityState.current = { listening: false, thinking: false, speaking: false }; setConnected(true); setActivity('Monitoring'); void refreshMutes(); };
    stream.onerror = () => { activityState.current = { listening: false, thinking: false, speaking: false }; setConnected(false); setActivity('Disconnected'); };
    stream.onmessage = ({ data }) => {
      try {
        const event = JSON.parse(data);
        const result = events.ingest(event);
        if (result.message || result.log) setVersion(v => v + 1);
        const state = activityState.current;
        if (event.type === 'voice_start') state.listening = true;
        if (['voice_end', 'voice_discard', 'final_text'].includes(event.type)) state.listening = false;
        if (event.type === 'user_turn') state.thinking = true;
        if (event.type === 'speech_start') state.speaking = true;
        if (event.type === 'speech_end') state.speaking = false;
        if (event.type === 'reply') state.thinking = false;
        if (['turn_cancel', 'error', 'llm_error'].includes(event.type)) { state.thinking = false; state.speaking = false; }
        setActivity(state.speaking ? 'Speaking' : state.thinking ? 'Thinking' : state.listening ? 'Listening' : 'Monitoring');
      } catch { /* Ignore malformed events without interrupting the stream. */ }
    };
    return () => { stream.close(); window.clearInterval(timer); window.removeEventListener('focus', onFocus); };
  }, [events]);
  useEffect(() => { void refreshMutes(); }, [view]);
  useEffect(() => {
    const media = window.matchMedia('(min-width: 1001px)');
    const update = () => setWidePreview(media.matches);
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, []);
  useLayoutEffect(() => {
    if (view !== 'conversation' || !widePreview || !profileSlot.current) { setProfileRect(null); return; }
    const slot = profileSlot.current;
    const measure = () => {
      const r = slot.getBoundingClientRect();
      setProfileRect(old => old && old.left === r.left && old.top === r.top && old.width === r.width && old.height === r.height ? old : { left: r.left, top: r.top, width: r.width, height: r.height });
    };
    const observer = new ResizeObserver(measure);
    observer.observe(slot);
    const header = document.querySelector('.topbar');
    if (header) observer.observe(header);
    window.addEventListener('resize', measure); window.addEventListener('scroll', measure, true); measure();
    return () => { observer.disconnect(); window.removeEventListener('resize', measure); window.removeEventListener('scroll', measure, true); };
  }, [view, widePreview, error]);
  const profileMode = view === 'conversation' && widePreview;
  const stageVisible = view === 'avatar' || view === 'performance' || (profileMode && !!profileRect);
  useEffect(() => { if (stageVisible) setAvatarLoaded(true); }, [stageVisible]);
  useEffect(() => {
    avatarFrame.current?.contentWindow?.postMessage({ type: 'nova-stage-visibility', active: stageVisible, compact: view !== 'avatar' }, location.origin);
  }, [view, stageVisible, avatarLoaded]);
  async function toggle(route: 'local_input' | 'local_output', value: boolean) {
    try {
      const current = await fetch('/mutes');
      if (!current.ok) throw new Error('Mute state unavailable');
      const latest = await current.json();
      if (typeof latest[route] !== 'boolean' || latest[route] !== !value) {
        setMutes(latest); setError('Mute state changed in another control. Review it and try again.'); return;
      }
      const r = await post('/mutes', { route, muted: value }); setMutes(await r.json()); setError('');
    } catch { setMutes({}); setError('Could not update the mute setting.'); }
  }
  async function send({ content }: { content: string }) {
    if (!content.trim()) return;
    try { await post('/say', { text: content }); setError(''); }
    catch (err) { setError('Message not sent. Check that Nova is connected.'); throw err; }
  }
  const messages: UIMessage[] = (events.messages(filter) as Message[]).map((message, index) => ({
    id: `${index}-${message.source}`, role: message.role === 'system' ? 'assistant' : message.role,
    parts: [{ type: 'text', text: message.role === 'system' ? `System error: ${message.text}` : message.role === 'user' ? `[${message.author || 'User'} · ${message.source}]\n${message.text}` : message.text }],
  }));
  const entries = events.logs() as Entry[];
  const visibleEntries = entries.filter(entry => logFilter === 'all' || (logFilter === 'avatar' ? entry.eventType === 'avatar_telemetry' : entry.eventType !== 'avatar_telemetry'));
  void version;
  const status = 'ready'; // Typed messages can interrupt an active spoken turn.

  return <div className="app-shell">
    <aside className="rail">
      <div className="brand-mark" aria-hidden="true"><IconSparkles size={24} stroke={1.7} /></div>
      <div className="brand-copy"><strong>NOVA</strong><span>STUDIO / LIVE</span></div>
      <div className="rail-label">WORKSPACE</div>
      <nav aria-label="Studio views">{(Object.keys(names) as View[]).map(item => { const Icon = viewIcons[item]; return <button key={item} className={view === item ? 'nav-item active' : 'nav-item'} aria-current={view === item ? 'page' : undefined} aria-label={names[item]} title={names[item]} onClick={() => setView(item)}><Icon className="ui-icon" aria-hidden="true" focusable="false" size={19} stroke={1.75} /><span className="nav-label">{names[item]}</span></button>; })}</nav>
      <div className="rail-foot"><span className={connected ? 'status-orb online' : 'status-orb'} />{connected ? 'Event stream connected' : 'Waiting for events'}<small>Local workspace</small></div>
    </aside>
    <main className="workspace">
      <header className="topbar"><div><div className="eyebrow">AI VTUBER / CONTROL ROOM</div><h1>{names[view]}</h1></div>
        <div className="top-controls"><span className="live-pill"><span className={connected ? 'status-orb online' : 'status-orb'} />{activity}</span>
          <button className={mutes.local_input ? 'control muted' : 'control'} disabled={mutes.local_input === undefined} aria-pressed={!!mutes.local_input} onClick={() => void toggle('local_input', !mutes.local_input)}>{mutes.local_input ? <IconMicrophoneOff className="ui-icon" aria-hidden="true" focusable="false" size={17} stroke={1.75} /> : <IconMicrophone className="ui-icon" aria-hidden="true" focusable="false" size={17} stroke={1.75} />}{mutes.local_input ? 'Unmute mic' : 'Mute mic'}</button>
          <button className={mutes.local_output ? 'control muted' : 'control'} disabled={mutes.local_output === undefined} aria-pressed={!!mutes.local_output} onClick={() => void toggle('local_output', !mutes.local_output)}>{mutes.local_output ? <IconVolumeOff className="ui-icon" aria-hidden="true" focusable="false" size={17} stroke={1.75} /> : <IconVolume className="ui-icon" aria-hidden="true" focusable="false" size={17} stroke={1.75} />}{mutes.local_output ? 'Unmute Nova' : 'Mute Nova'}</button>
          <button className="control interrupt" onClick={() => void post('/interrupt').catch(() => setError('Could not interrupt Nova.'))}><IconPlayerStopFilled className="ui-icon" aria-hidden="true" focusable="false" size={15} />Interrupt</button>
        </div>
      </header>
      {error && <div className="error-banner" role="alert">{error}</div>}
      <div className="conversation-layout" hidden={view !== 'conversation'}>
        <section className="conversation-panel"><div className="panel-heading"><div><span className="section-kicker">LIVE CHANNEL</span><h2>Talk with Nova</h2></div><span className="subtle">Events since this page opened</span></div>
          <div className="filter-row" role="group" aria-label="Conversation source">{filters.map(([id, title]) => <button key={id} aria-pressed={filter === id} className={filter === id ? 'filter active' : 'filter'} onClick={() => setFilter(id)}>{title}</button>)}</div>
          <div className="chat-surface">{messages.length === 0 && <div className="chat-welcome"><div className="welcome-icon" aria-hidden="true"><IconMessageCircle size={23} stroke={1.75} /></div><h3>Your conversation starts here</h3><p>Say something to Nova, or type a message below.</p></div>}<AgentChat messages={messages} status={status} onSend={send} onStop={() => { void post('/interrupt').catch(() => setError('Could not interrupt Nova.')); }} /></div>
          <p className="footnote">Nova’s replies appear in every source view; source-to-reply links aren’t available yet.</p>
        </section>
        <aside className="context-panel"><div ref={profileSlot} className="orbit" role="img" aria-label="Live selected avatar preview"><IconSparkles aria-hidden="true" size={44} stroke={1.25} /></div><div className="section-kicker">YOUR LIVE COMPANION</div><h2>{activity === 'Monitoring' ? 'Standing by' : activity}</h2><p>Conversation, voice and avatar controls in one place.</p><button className="primary-link" onClick={() => setView('avatar')}>Open avatar studio <IconArrowRight className="ui-icon" aria-hidden="true" focusable="false" size={18} stroke={1.75} /></button><div className="context-divider"/><div className="context-row"><span>Event stream</span><strong>{connected ? 'Connected' : 'Offline'}</strong></div><div className="context-row"><span>Microphone</span><strong>{mutes.local_input === undefined ? 'Unknown' : mutes.local_input ? 'Muted' : 'Enabled'}</strong></div><div className="context-row"><span>Nova’s voice</span><strong>{mutes.local_output === undefined ? 'Unknown' : mutes.local_output ? 'Muted' : 'Enabled'}</strong></div><div className="context-row"><span>Live events</span><strong>{entries.length}</strong></div></aside>
      </div>
      {view === 'performance' && <section key="performance" className="view-panel performance-panel"><div className="panel-heading"><div><span className="section-kicker">OBSERVABILITY</span><h2>Performance log</h2><p>Measured events since this page opened. Avatar metrics appear while its preview is rendering.</p></div><span className="count-badge">{visibleEntries.length} EVENTS</span></div><div className="filter-row" role="group" aria-label="Performance event type">{([['all','All events'],['avatar','Avatar'],['voice','Voice & system']] as const).map(([id,label]) => <button key={id} className={logFilter === id ? 'filter active' : 'filter'} aria-pressed={logFilter === id} onClick={() => setLogFilter(id)}>{label}</button>)}</div><div className="log-list">{visibleEntries.length === 0 ? <div className="empty-state">No performance events yet.<br/><span>Timings will appear here as Nova listens and responds.</span></div> : [...visibleEntries].reverse().map((entry, index) => <div className="log-row" key={`${entry.t}-${index}`}><span className="log-dot"/><div><strong>{entry.eventType === 'avatar_telemetry' ? 'Avatar performance' : entry.eventType.replaceAll('_', ' ')}</strong><small>{entry.message || entry.reason || Object.entries(entry.metrics).filter(([k]) => entry.eventType !== 'avatar_telemetry' || ['fps','dt_avg_ms','dt_max_ms','hitches','visemes_ok'].includes(k)).map(([k, v]) => `${k.replaceAll('_', ' ')}: ${Number(v).toFixed(2)}`).join(' · ') || 'Event recorded'}</small>{entry.warnings?.map((warning, i) => <small className="log-warning" key={i}>{warning}</small>)}{entry.eventType === 'avatar_telemetry' && <details><summary>Motion and lip-sync details</summary><small>{Object.entries(entry.metrics).map(([k,v]) => `${k.replaceAll('_', ' ')}: ${Number(v).toFixed(2)}`).join(' · ')}</small></details>}</div><time>{entry.t == null ? '—' : `${entry.t.toFixed(1)}s`}</time></div>)}</div></section>}
      <section key="avatar-stage" className={profileMode ? 'embedded-panel avatar-stage avatar-profile' : view === 'performance' ? 'embedded-panel avatar-stage avatar-mini' : 'embedded-panel avatar-stage'} hidden={!stageVisible} style={profileMode && profileRect ? { left: profileRect.left, top: profileRect.top, width: profileRect.width, height: profileRect.height } : undefined}><div className="panel-heading"><div><span className="section-kicker">CHARACTER &amp; VRCHAT</span><h2>{view === 'performance' ? 'Live avatar' : 'Avatar studio'}</h2><p>{view === 'performance' ? 'Rendering to collect live performance samples.' : 'Preview, wardrobe and VRChat options. OSC delivery depends on your configured backend and avatar.'}</p></div>{view !== 'performance' && <a className="external-link" href="/avatar" target="_blank" rel="noreferrer">Open separately <IconArrowUpRight className="ui-icon" aria-hidden="true" focusable="false" size={15} stroke={1.75} /></a>}</div>{avatarLoaded && <iframe ref={avatarFrame} title="Nova avatar studio" aria-hidden={profileMode || undefined} tabIndex={profileMode ? -1 : 0} src="/avatar?cam=half" onLoad={() => avatarFrame.current?.contentWindow?.postMessage({ type: 'nova-stage-visibility', active: stageVisible, compact: view !== 'avatar' }, location.origin)} />}</section>
      {view === 'controls' && <section key="controls" className="embedded-panel"><div className="panel-heading"><div><span className="section-kicker">SESSION SETUP</span><h2>Existing controls</h2><p>Voice, calls, routing, memory and rig controls from the current console.</p></div><a className="external-link" href="/console" target="_blank" rel="noreferrer">Open separately <IconArrowUpRight className="ui-icon" aria-hidden="true" focusable="false" size={15} stroke={1.75} /></a></div><iframe title="Nova session controls" src="/console" /></section>}
    </main>
  </div>;
}

createRoot(document.getElementById('root')!).render(<React.StrictMode><App /></React.StrictMode>);
