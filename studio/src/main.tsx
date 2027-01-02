import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import type { UIMessage } from 'ai';
import { IconChevronDown, IconDeviceDesktop, IconHeadphones, IconHeadphonesOff, IconMicrophone, IconMicrophoneOff, IconPlayerPlayFilled, IconPlayerSkipForward, IconPlayerStopFilled, IconPower, IconRefresh, IconVideo, IconVideoOff, IconVolume, IconVolumeOff } from '@tabler/icons-react';
import { ConversationView } from './ConversationView';
import { PerformanceView, type PerformanceEntry } from './PerformanceView';
import { createStudioEvents } from '../../src/ui/studio-events.js';
import { createHistory } from '../../src/ui/history.js';
import { pages, settings } from '../../src/ui/nav.js';
import './styles.css';
import './shell.css';

type View = 'conversation' | 'performance' | 'avatar' | 'controls';
type Route = 'local' | 'mumble' | 'discord';
type Mutes = Partial<Record<`${Route}_input` | `${Route}_output` | 'deafened', boolean>>;
/** Her camera in a call, as /integrations/mumble tells it. Null without a call that can show it. */
type Video = { on: boolean; state: 'off' | 'starting' | 'live'; message: string } | null;
type DesktopState = { running: boolean; mode: string; pid?: number | null; binary_ready?: boolean; display?: boolean } | null;
type ServiceState = { running: boolean; container_running?: boolean; busy?: boolean; stopped_by_user?: boolean; can_manage?: boolean } | null;
type PersonaMode = 'assistant' | 'streamer';
type Past = { busy: boolean; failed: string; more: boolean };
type Message = { key: number; role: 'user' | 'assistant' | 'system'; eventType: string; source: string; author: string | null; text: string; stage?: string | null; wall: number | null; vocalTone?: string | null };
const filters = [['all', 'All'], ['mic', 'Local mic'], ['typed', 'Typed'], ['mumble', 'Mumble'], ['discord', 'Discord'], ['chat', 'TikTok and chat'], ['unknown', 'Other']] as const;
const names: Record<View, string> = { conversation: 'Conversation', performance: 'Performance', avatar: 'Avatar studio', controls: 'Console' };

async function post(path: string, body?: unknown) {
  const result = await fetch(path, { method: 'POST', headers: { 'x-vtuber': '1', ...(body === undefined ? {} : { 'content-type': 'application/json' }) }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) }).catch(() => { throw new Error('Could not reach Nova.'); });
  if (!result.ok) {
    const why = String((await result.json().catch(() => null))?.error || `Nova refused that (${result.status})`);
    throw new Error(why[0].toUpperCase() + why.slice(1) + (/[.!?]$/.test(why) ? '' : '.'));
  }
  return result;
}

const navGlyphs: Record<View, string> = { conversation: '✉︎', performance: '∿', avatar: '✦', controls: settings.glyph };
const navLabels: Record<View, string> = { conversation: 'Conversation', performance: 'Performance', avatar: 'Avatar', controls: settings.name };
const hashes: Record<View, string> = { conversation: 'conversation', performance: 'performance', avatar: 'avatar', controls: settings.id };
/** The view that the address asks for, so that other pages can link to it. */
const viewFromHash = () => (Object.keys(hashes) as View[]).find(id => `#${hashes[id]}` === location.hash) ?? (location.hash === '#session' ? 'controls' : 'conversation'); // its old address
const places: Record<Route, string> = { local: 'Local mic', mumble: 'Mumble call', discord: 'Discord call' };
const sourceName = (source: string) => filters.find(([id]) => id === source)?.[1] ?? 'Other';
/** The time, with the day when it was not today. */
function when(wall: number | null) {
  if (!wall) return '';
  const at = new Date(wall * 1000), today = at.toDateString() === new Date().toDateString();
  return at.toLocaleString([], { ...(today ? {} : { day: 'numeric', month: 'short' }), hour: '2-digit', minute: '2-digit' });
}
/** The same words as in the console, with the technical part after them. */
function problem({ text, stage, eventType }: Message) {
  const what = eventType === 'error' ? 'Something went wrong.' : /tcp connect|Connection refused/.test(text) ? 'Nova cannot answer: her AI model is switched off.'
    : stage === 'speaker' ? 'Nova could not think of a reply.' : 'Nova had a problem in the background.';
  return `**Problem:** ${what}\n\n\`${text.replaceAll('`', "'")}\``;
}
/** What is wrong with her brain or her voice, or nothing. */
function trouble(status: { ok?: boolean; brain?: string; voice?: string }) {
  if (status.ok === false) return `Nova cannot reply. ${(status.brain ?? '').replace(/^brain( off)?: /, '')}`;
  if (!status.voice?.startsWith('voice off')) return '';
  const why = status.voice.replace(/^voice off:? ?/, '');
  return `Nova cannot speak, only write. ${why === '(disabled)' ? 'Her voice is turned off in config.toml.' : why}`;
}
function App() {
  const events = useMemo(() => createStudioEvents(), []);
  const [view, setView] = useState<View>(viewFromHash);
  const [avatarLoaded, setAvatarLoaded] = useState(false);
  const [avatarReady, setAvatarReady] = useState(false);
  const [avatarSlow, setAvatarSlow] = useState(false);
  const [avatarEpoch, setAvatarEpoch] = useState(0);
  const [profileRect, setProfileRect] = useState<{left: number; top: number; width: number; height: number} | null>(null);
  const [filter, setFilter] = useState('all');
  const [logFilter, setLogFilter] = useState<'all' | 'avatar' | 'voice'>('all');
  const [performanceTab, setPerformanceTab] = useState<'events' | 'usage'>('events');
  const [version, setVersion] = useState(0);
  const [connected, setConnected] = useState(false);
  const [activity, setActivity] = useState('Connecting');
  const activityState = useRef({ listening: false, thinking: false, speaking: false });
  const avatarFrame = useRef<HTMLIFrameElement>(null);
  const profileSlot = useRef<HTMLDivElement>(null);
  const controlMenu = useRef<HTMLDetailsElement>(null);
  const [mutes, setMutes] = useState<Mutes>({ deafened: false, local_input: false, local_output: false });
  const [route, setRoute] = useState<Route>('local');
  const [routeKnown, setRouteKnown] = useState(true);
  const [error, setError] = useState('');
  const [wrong, setWrong] = useState(''); // What she cannot do now, from /status.
  const [lost, setLost] = useState(false);
  const [thinking, setThinking] = useState(false);
  const [justInterrupted, setJustInterrupted] = useState(false);
  const [stopBusy, setStopBusy] = useState(false);
  const [past, setPast] = useState<Past>({ busy: true, failed: '', more: false });
  const history = useMemo(() => createHistory(events.past(() => setVersion(v => v + 1), setPast)), [events]);
  const changing = useRef(false);
  const muteRevision = useRef(0);
  const [soundBusy, setSoundBusy] = useState(false);
  const [video, setVideo] = useState<Video>(null);
  const videoChanging = useRef(false);
  const [videoBusy, setVideoBusy] = useState(false);
  const [desktop, setDesktop] = useState<DesktopState>(null);
  const desktopChanging = useRef(false);
  const [desktopBusy, setDesktopBusy] = useState(false);
  const [service, setService] = useState<ServiceState>(null);
  const [serviceBusy, setServiceBusy] = useState(false);
  const [personaMode, setPersonaMode] = useState<PersonaMode>('assistant');
  const modeChanging = useRef(false);
  const [modeBusy, setModeBusy] = useState(false);
  const [wipeConfirm, setWipeConfirm] = useState(false);
  const [wipeBusy, setWipeBusy] = useState(false);
  const wipeTimer = useRef<number | null>(null);

  async function refreshMutes() {
    const revision = muteRevision.current;
    try {
      const r = await fetch('/mutes');
      if (r.ok) {
        const now = await r.json();
        if (!changing.current && revision === muteRevision.current) setMutes(now);
      }
    }
    catch { /* Keep last known mute state during transient reconnects. */ }
    // The buttons are for the source in use, as in the console: a call turns the local mic off.
    try {
      const [mumble, discord] = await Promise.all(['mumble', 'discord'].map(async id => { const r = await fetch(`/integrations/${id}`); if (!r.ok) return 'none'; const now = await r.json(); if (id === 'mumble' && !videoChanging.current) setVideo(now.state === 'connected' ? now.video ?? null : null); return String(now.state); }));
      if (mumble === 'connected' || mumble === 'waiting') setRoute('mumble');
      else if (discord === 'connected') setRoute('discord');
      else if (mumble !== 'restarting' && discord !== 'restarting') setRoute('local');
      setRouteKnown(true);
    } catch { /* Keep the last one until Nova answers. */ }
  }
  async function refreshStatus() {
    try { const r = await fetch('/status'); if (r.ok) setWrong(trouble(await r.json())); } catch { /* The lost connection has its own message. */ }
  }
  async function refreshDesktop() {
    try {
      const r = await fetch('/avatar/desktop');
      if (r.ok && !desktopChanging.current) setDesktop(await r.json());
    } catch { /* Keep last state until Nova answers. */ }
  }
  async function refreshMode() {
    try {
      const r = await fetch('/mode');
      if (r.ok && !modeChanging.current) {
        const data = await r.json();
        if (data?.mode === 'assistant' || data?.mode === 'streamer') setPersonaMode(data.mode);
      }
    } catch { /* Keep last mode until Nova answers. */ }
  }
  async function refreshService() {
    try {
      const r = await fetch('/__service/status', { cache: 'no-store' });
      if (r.ok) setService(await r.json());
    } catch { /* Gateway may be unavailable. */ }
  }
  async function servicePower(action: 'stop' | 'start' | 'restart') {
    if (serviceBusy) return;
    setServiceBusy(true);
    setError('');
    if (controlMenu.current) controlMenu.current.open = false;
    try {
      await post('/__service/power', { action });
      await refreshService();
      void refreshStatus();
      void refreshMutes();
    } catch (reason) {
      setError(`Could not ${action} Nova service. ${(reason as Error).message}`);
    } finally {
      setServiceBusy(false);
    }
  }
  useEffect(() => {
    void refreshMutes(); void refreshStatus(); void refreshDesktop(); void refreshMode(); void refreshService(); void history.sync();
    const timer = window.setInterval(() => { void refreshMutes(); void refreshDesktop(); void refreshService(); }, 3000);
    const slowTimer = window.setInterval(() => void refreshStatus(), 10000);
    const onFocus = () => { void refreshMutes(); void refreshDesktop(); void refreshMode(); void refreshService(); };
    window.addEventListener('focus', onFocus);
    const stream = new EventSource('/events');
    stream.onopen = () => { activityState.current = { listening: false, thinking: false, speaking: false }; setConnected(true); setLost(false); setError(''); setThinking(false); setActivity('Idle'); void refreshMutes(); void refreshStatus(); void refreshDesktop(); void refreshMode(); void history.sync(); };
    stream.onerror = () => { activityState.current = { listening: false, thinking: false, speaking: false }; setConnected(false); setLost(true); setThinking(false); setActivity('Disconnected'); };
    stream.onmessage = ({ data }) => {
      try {
        const event = JSON.parse(data);
        const result = events.ingest(event);
        if (result.message || result.log) setVersion(v => v + 1);
        if (['reply', 'speech_end', 'turn_cancel', 'llm_error'].includes(event.type) && !event.data?.filler) history.soon(); // Turns are saved around now.
        const state = activityState.current;
        if (event.type === 'voice_start') state.listening = true;
        if (['voice_end', 'voice_discard', 'final_text'].includes(event.type)) state.listening = false;
        if (event.type === 'user_turn') state.thinking = true;
        if (event.type === 'speech_start') { state.speaking = true; if (!event.data?.filler) state.thinking = false; } // Some lines come without a reply event.
        if (event.type === 'speech_end') state.speaking = false;
        if (event.type === 'reply') state.thinking = false;
        if (['turn_cancel', 'error', 'llm_error'].includes(event.type)) { state.thinking = false; state.speaking = false; }
        if (event.type === 'mode_change' && (event.data?.mode === 'assistant' || event.data?.mode === 'streamer')) {
          if (!modeChanging.current) setPersonaMode(event.data.mode);
        }
        if (event.type === 'situation_change') void refreshMode();
        if (event.type === 'memory_wiped') { events.clear(); setVersion(v => v + 1); void history.sync(); }
        setActivity(state.speaking ? 'Speaking' : state.thinking ? 'Thinking' : state.listening ? 'Listening' : 'Idle');
        setThinking(state.thinking);
      } catch { /* Ignore malformed events without interrupting the stream. */ }
    };
    return () => { stream.close(); window.clearInterval(timer); window.clearInterval(slowTimer); window.removeEventListener('focus', onFocus); };
  }, [events, history]);
  useEffect(() => {
    void refreshMutes();
    if (controlMenu.current) controlMenu.current.open = false;
    setWipeConfirm(false);
  }, [view]);
  useEffect(() => {
    const dismiss = (event: PointerEvent) => {
      const menu = controlMenu.current;
      if (menu?.open && !menu.contains(event.target as Node)) menu.open = false;
    };
    document.addEventListener('pointerdown', dismiss);
    return () => document.removeEventListener('pointerdown', dismiss);
  }, []);
  useEffect(() => {
    const follow = () => setView(viewFromHash());
    window.addEventListener('hashchange', follow);
    return () => window.removeEventListener('hashchange', follow);
  }, []);
  const open = (next: View) => { setView(next); if (viewFromHash() !== next) location.hash = hashes[next]; };
  useLayoutEffect(() => {
    if (view !== 'conversation' || !profileSlot.current) { setProfileRect(null); return; }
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
  }, [view, error, wrong, lost]);
  const profileMode = view === 'conversation';
  const stageVisible = view === 'avatar' || view === 'performance' || (profileMode && !!profileRect);
  useEffect(() => { if (stageVisible) setAvatarLoaded(true); }, [stageVisible]);
  useEffect(() => {
    avatarFrame.current?.contentWindow?.postMessage({ type: 'nova-stage-visibility', active: stageVisible, compact: view !== 'avatar' }, location.origin);
  }, [view, stageVisible, avatarLoaded]);
  useEffect(() => {
    if (!avatarLoaded || !stageVisible || avatarReady) return;
    let elapsed = 0;
    const check = () => {
      try {
        const outer = avatarFrame.current?.contentDocument;
        const nested = outer?.querySelector<HTMLIFrameElement>('iframe[title="Nova on her stage"]');
        const stage = nested?.contentWindow;
        const nova = (stage as (Window & { nova?: { vrmEngine?: { currentVRM?: unknown } } }) | null)?.nova;
        const fallback = nested?.contentDocument;
        const old = nested ? fallback : outer;
        const empty = old?.querySelector<HTMLElement>('#empty');
        const canvas = old?.querySelector<HTMLCanvasElement>('canvas');
        if (nova?.vrmEngine?.currentVRM || (empty?.hidden && canvas && !canvas.hidden)) {
          setAvatarReady(true); setAvatarSlow(false); return;
        }
      } catch { /* The frame may be navigating; retry on the next poll. */ }
      elapsed += 500;
      if (elapsed >= 30000) setAvatarSlow(true);
    };
    check();
    const timer = window.setInterval(check, 500);
    return () => window.clearInterval(timer);
  }, [avatarLoaded, stageVisible, avatarReady, avatarEpoch]);
  function retryAvatar() {
    setAvatarReady(false); setAvatarSlow(false); setAvatarEpoch(n => n + 1);
    try { avatarFrame.current?.contentWindow?.location.reload(); } catch { setAvatarSlow(true); }
  }
  const known = routeKnown && mutes.deafened !== undefined;
  const callRoute: 'mumble' | 'discord' = route === 'discord' ? 'discord' : 'mumble';
  const callLabel = route === 'discord' ? 'Discord' : route === 'mumble' ? 'Mumble' : 'Call';
  const localHears = !(mutes.deafened || mutes.local_input);
  const callHears = !(mutes.deafened || (route === 'local' ? (mutes.mumble_input && mutes.discord_input) : mutes[`${callRoute}_input`]));
  const hears = localHears || callHears;
  const speaks = !(mutes.local_output || (route !== 'local' && mutes[`${callRoute}_output`])); // local_output is her voice everywhere.
  const paused = !hears && !speaks;
  const hearingSummary = !routeKnown
    ? 'Checking input'
    : route === 'local'
      ? (localHears ? 'Local mic' : 'Local mic muted')
      : localHears && callHears
        ? `${callLabel} call + Local mic`
        : callHears
          ? `${callLabel} call (Local muted)`
          : localHears
            ? `Local mic (${callLabel} muted)`
            : `${callLabel} and Local muted`;
  async function applyMuteUpdates(changes: Array<[keyof Mutes, boolean]>, optimistic: Mutes) {
    if (changing.current) return;
    changing.current = true;
    muteRevision.current++;
    setSoundBusy(true);
    const prev = mutes;
    setMutes(optimistic);
    try {
      let now = optimistic;
      for (const [key, muted] of changes) {
        now = await (await post('/mutes', { route: key, muted })).json();
      }
      setMutes(now); setError('');
    } catch (reason) {
      setMutes(prev); setError(`Could not change the mute. ${(reason as Error).message}`);
    } finally {
      changing.current = false; muteRevision.current++; setSoundBusy(false); void refreshMutes();
    }
  }
  async function toggleLocalHearing(on: boolean) {
    const changes: Array<[keyof Mutes, boolean]> = [];
    const optimistic: Mutes = { ...mutes, local_input: !on };
    if (on && mutes.deafened) {
      if (!callHears) {
        changes.push(['mumble_input', true], ['discord_input', true]);
        optimistic.mumble_input = true;
        optimistic.discord_input = true;
      }
      changes.push(['local_input', false], ['deafened', false]);
      optimistic.deafened = false;
    } else {
      changes.push(['local_input', !on]);
    }
    await applyMuteUpdates(changes, optimistic);
  }
  async function toggleCallHearing(on: boolean) {
    const callKeys: (keyof Mutes)[] = route === 'local' ? ['mumble_input', 'discord_input'] : [`${callRoute}_input`];
    const changes: Array<[keyof Mutes, boolean]> = [];
    const optimistic: Mutes = { ...mutes };
    if (on && mutes.deafened) {
      if (!localHears) {
        changes.push(['local_input', true]);
        optimistic.local_input = true;
      }
      for (const key of callKeys) {
        changes.push([key, false]);
        optimistic[key] = false;
      }
      changes.push(['deafened', false]);
      optimistic.deafened = false;
    } else {
      for (const key of callKeys) {
        changes.push([key, !on]);
        optimistic[key] = !on;
      }
    }
    await applyMuteUpdates(changes, optimistic);
  }
  async function toggleVoice(on: boolean) {
    const own: keyof Mutes = route === 'local' ? 'local_output' : `${callRoute}_output`;
    const keys = on ? [...new Set(['local_output', own] as (keyof Mutes)[])].filter(k => mutes[k]) : [own];
    const optimistic: Mutes = { ...mutes, [own]: !on };
    if (on) optimistic.local_output = false;
    await applyMuteUpdates(keys.map(k => [k, !on]), optimistic);
  }
  async function stopAll() {
    if (changing.current || stopBusy) return;
    changing.current = true;
    setStopBusy(true);
    const prev = mutes;
    const ownOut = `${callRoute}_output` as keyof Mutes;
    setMutes({ ...prev, deafened: true, local_input: true, mumble_input: true, discord_input: true, local_output: true, [ownOut]: true });
    activityState.current = { listening: false, thinking: false, speaking: false };
    setThinking(false);
    setActivity('Paused');
    try {
      await post('/interrupt').catch(() => {});
      let now = prev;
      for (const key of ['deafened', 'local_input', 'mumble_input', 'discord_input', 'local_output'] as (keyof Mutes)[]) {
        now = await (await post('/mutes', { route: key, muted: true })).json();
      }
      setMutes(now); setError('');
    } catch (reason) { setMutes(prev); setError(`Could not stop Nova. ${(reason as Error).message}`); }
    finally { changing.current = false; setStopBusy(false); }
  }
  async function startAll() {
    if (changing.current || stopBusy) return;
    changing.current = true;
    setStopBusy(true);
    const prev = mutes;
    const ownOut = `${callRoute}_output` as keyof Mutes;
    setMutes({ ...prev, deafened: false, local_input: false, mumble_input: false, discord_input: false, local_output: false, [ownOut]: false });
    setActivity('Idle');
    try {
      let now = prev;
      for (const key of ['deafened', 'local_input', 'mumble_input', 'discord_input', 'local_output', ownOut] as (keyof Mutes)[]) {
        now = await (await post('/mutes', { route: key, muted: false })).json();
      }
      setMutes(now); setError('');
    } catch (reason) { setMutes(prev); setError(`Could not start Nova. ${(reason as Error).message}`); }
    finally { changing.current = false; setStopBusy(false); }
  }
  async function toggleVideo() {
    if (videoChanging.current) return;
    videoChanging.current = true; setVideoBusy(true);
    try { setVideo(await (await post('/integrations/mumble/video', { on: !video?.on })).json()); setError(''); }
    catch (reason) { setError(`Could not change the video. ${(reason as Error).message}`); }
    finally { videoChanging.current = false; setVideoBusy(false); }
  }
  async function toggleDesktop() {
    if (desktopChanging.current) return;
    desktopChanging.current = true; setDesktopBusy(true);
    try {
      setDesktop(await (await post('/avatar/desktop', { on: !desktop?.running })).json());
      setError('');
    } catch (reason) {
      setError(`Could not toggle desktop avatar. ${(reason as Error).message}`);
    } finally {
      desktopChanging.current = false; setDesktopBusy(false);
    }
  }
  async function switchMode(next: PersonaMode) {
    if (modeChanging.current || next === personaMode) return;
    const prev = personaMode;
    modeChanging.current = true; setModeBusy(true);
    setPersonaMode(next);
    try {
      const data = await (await post('/mode', { mode: next })).json();
      if (data?.mode === 'assistant' || data?.mode === 'streamer') setPersonaMode(data.mode);
      setError('');
    } catch (reason) {
      setPersonaMode(prev);
      setError(`Could not switch mode. ${(reason as Error).message}`);
    } finally {
      modeChanging.current = false; setModeBusy(false);
    }
  }
  async function wipeMemory() {
    if (wipeBusy) return;
    if (!wipeConfirm) {
      setWipeConfirm(true);
      if (wipeTimer.current !== null) window.clearTimeout(wipeTimer.current);
      wipeTimer.current = window.setTimeout(() => { setWipeConfirm(false); wipeTimer.current = null; }, 4000);
      return;
    }
    if (wipeTimer.current !== null) { window.clearTimeout(wipeTimer.current); wipeTimer.current = null; }
    setWipeConfirm(false);
    setWipeBusy(true);
    try {
      await post('/memory/wipe', { sure: 'forget', keep_lore: false, wipe_voiceprints: false });
      events.clear();
      setVersion(v => v + 1);
      void history.sync();
      setError('');
    } catch (reason) {
      setError(`Could not wipe memory. ${(reason as Error).message}`);
    } finally {
      setWipeBusy(false);
    }
  }
  async function interrupt() {
    setJustInterrupted(true);
    window.setTimeout(() => setJustInterrupted(false), 900);
    activityState.current.thinking = false;
    activityState.current.speaking = false;
    setThinking(false);
    setActivity(paused ? 'Paused' : 'Idle');
    try { await post('/interrupt'); setError(''); } catch (reason) { setError(`Could not interrupt. ${(reason as Error).message}`); }
  }
  async function send({ content }: { content: string }) {
    if (!content.trim()) return;
    if (content.trim().length > 2000) { setError('Not sent. It is longer than 2000 characters.'); throw new Error('too long'); }
    try { await post('/say', { text: content }); setError(''); }
    catch (err) { setError(`Not sent. ${(err as Error).message}`); throw err; }
  }
  const messages = useMemo<UIMessage[]>(() => (events.messages(filter) as Message[]).map(message => ({
    id: `m${message.key}`, role: message.role === 'system' ? 'assistant' : message.role,
    parts: [{ type: 'text', text: message.role === 'system' ? problem(message)
      : message.role === 'user' ? `${[message.source === 'typed' ? 'You' : message.author || 'Someone', sourceName(message.source), message.vocalTone ? `[${message.vocalTone}]` : '', when(message.wall)].filter(Boolean).join(' · ')}\n${message.text}` : message.text }],
  })), [events, filter, version]);
  const entries = useMemo(() => events.logs() as PerformanceEntry[], [events, version]);
  const status = thinking ? 'submitted' : 'ready';

  const navButton = (item: View) => {
    const about = item === 'controls' ? settings.about : names[item];
    return <button key={item} type="button" className={`nav-item${view === item ? ' active' : ''}${item === 'controls' ? ' last' : ''}`} aria-current={view === item ? 'page' : undefined} aria-label={about} title={about} onClick={() => open(item)}>
      <span className="nav-glyph" aria-hidden="true">{navGlyphs[item]}</span><span className="nav-label">{navLabels[item]}</span>
    </button>;
  };

  return <div className="app-shell">
    <aside className="rail">
      <img className="brand-mark" src="/favicon.png" alt="Nova" />
      <nav aria-label="Studio views">{(Object.keys(names) as View[]).filter(item => item !== 'controls').map(navButton)}
        {pages.map(page => <a key={page.id} className="nav-item" href={page.href} aria-label={page.about} title={page.about} {...(page.away && { target: '_blank', rel: 'noopener' })}>
          <span className="nav-glyph" aria-hidden="true">{page.glyph}</span><span className="nav-label">{page.name}</span>
        </a>)}
        {navButton('controls')}</nav>
    </aside>
    <main className="workspace" data-view={view}>
      <header className="topbar">
        <h1>{names[view]}</h1>
        <div className="top-controls">
          {service && !service.running ? (
            <span className="live-pill"><span className="status-orb" />Service Off</span>
          ) : (
            <span className="live-pill"><span className={!connected ? 'status-orb' : paused ? 'status-orb paused' : 'status-orb online'} />{!connected ? activity : paused ? 'Paused' : activity}</span>
          )}
          {service && !service.running && (
            <button type="button" className="control start" disabled={serviceBusy} aria-label="Turn on Nova service" title="Start the Nova backend container" onClick={() => void servicePower('start')}>
              <IconPower className="ui-icon" aria-hidden="true" size={16} /><span>{serviceBusy ? 'Starting…' : 'Turn On Service'}</span>
            </button>
          )}
          {view !== 'controls' && <>
            <button type="button" className={localHears ? 'control active-toggle' : 'control muted'} disabled={!known || soundBusy || stopBusy} aria-pressed={localHears} aria-label="Toggle desktop microphone hearing" title={`Desktop mic hearing ${localHears ? 'on' : 'off'} (controls whether Nova hears you on the desktop)`} onClick={() => void toggleLocalHearing(!localHears)}>
              {localHears ? <IconMicrophone className="ui-icon" aria-hidden="true" size={17} /> : <IconMicrophoneOff className="ui-icon" aria-hidden="true" size={17} />}<span>{localHears ? 'Local On' : 'Local Off'}</span>
            </button>
            <button type="button" className={callHears ? 'control active-toggle' : 'control muted'} disabled={!known || soundBusy || stopBusy} aria-pressed={callHears} aria-label="Toggle call hearing" title={`${callLabel} hearing ${callHears ? 'on' : 'off'} (controls whether Nova hears people in the call)`} onClick={() => void toggleCallHearing(!callHears)}>
              {callHears ? <IconHeadphones className="ui-icon" aria-hidden="true" size={17} /> : <IconHeadphonesOff className="ui-icon" aria-hidden="true" size={17} />}<span>{callHears ? `${callLabel} On` : `${callLabel} Off`}</span>
            </button>
            <button type="button" className={speaks ? 'control active-toggle' : 'control muted'} disabled={!known || soundBusy || stopBusy} aria-pressed={speaks} aria-label="Toggle Nova's voice" title={`Voice ${speaks ? 'on' : 'off'}`} onClick={() => void toggleVoice(!speaks)}>
              {speaks ? <IconVolume className="ui-icon" aria-hidden="true" size={17} /> : <IconVolumeOff className="ui-icon" aria-hidden="true" size={17} />}<span>{speaks ? 'Voice On' : 'Voice Off'}</span>
            </button>
            {(activity === 'Speaking' || activity === 'Thinking' || justInterrupted) && !paused && (
              <button type="button" className="control" aria-label="Skip current reply" title="Interrupt just the current reply" onClick={() => void interrupt()}>
                <IconPlayerSkipForward className="ui-icon" aria-hidden="true" size={16} /><span>{justInterrupted ? 'Skipped' : 'Skip'}</span>
              </button>
            )}
            {paused ? (
              <button type="button" className="control start" disabled={stopBusy} aria-label="Start Nova" title="Resume hearing and voice" onClick={() => void startAll()}>
                <IconPlayerPlayFilled className="ui-icon" aria-hidden="true" size={15} /><span>Start</span>
              </button>
            ) : (
              <button type="button" className="control interrupt" disabled={stopBusy} aria-label="Stop Nova" title="Interrupt speech and pause hearing and voice" onClick={() => void stopAll()}>
                <IconPlayerStopFilled className="ui-icon" aria-hidden="true" size={15} /><span>Stop</span>
              </button>
            )}
          </>}
          <details ref={controlMenu} className="control-menu" onKeyDown={event => {
            if (event.key !== 'Escape' || !event.currentTarget.open) return;
            event.preventDefault();
            event.currentTarget.open = false;
            event.currentTarget.querySelector('summary')?.focus();
          }}>
            <summary className="control">Controls <IconChevronDown size={15} aria-hidden="true" /></summary>
            <div className="control-menu-panel">
              <label className="control-menu-row">
                Nova mode
                <select aria-label="Nova mode" value={personaMode} disabled={!connected || modeBusy} onChange={event => void switchMode(event.target.value as PersonaMode)}>
                  <option value="assistant">Assistant</option>
                  <option value="streamer">Streamer</option>
                </select>
              </label>
              <div className="control-menu-row">
                <span>Input</span>
                <span className="menu-value">{routeKnown ? places[route] : 'Checking…'}</span>
              </div>
              {video && <button type="button" className="control-menu-action" disabled={!connected || videoBusy} aria-pressed={video.on} onClick={() => void toggleVideo()}>
                {video.on ? <IconVideo size={17} aria-hidden="true" /> : <IconVideoOff size={17} aria-hidden="true" />}
                {videoBusy || video.state === 'starting' ? 'Updating call video…' : video.on ? 'Turn call video off' : 'Turn call video on'}
              </button>}
              <button type="button" className="control-menu-action" disabled={!connected || desktopBusy} aria-pressed={!!desktop?.running} onClick={() => void toggleDesktop()}>
                <IconDeviceDesktop size={17} aria-hidden="true" />
                {desktopBusy ? 'Updating desktop avatar…' : desktop?.running ? 'Hide desktop avatar' : 'Show desktop avatar'}
              </button>
              {view === 'conversation' && <button type="button" className="control-menu-action wipe" data-confirm={wipeConfirm} disabled={!connected || wipeBusy} onClick={() => void wipeMemory()}>
                {wipeBusy ? 'Erasing memories…' : wipeConfirm ? 'Confirm erase all memories' : 'Start fresh…'}
              </button>}
              <button type="button" className="control-menu-action" disabled={serviceBusy} onClick={() => void servicePower('restart')}>
                <IconRefresh size={17} aria-hidden="true" />
                {serviceBusy ? 'Working…' : 'Restart service'}
              </button>
              {service?.running !== false && (
                <button type="button" className="control-menu-action wipe" disabled={serviceBusy} onClick={() => void servicePower('stop')}>
                  <IconPower size={17} aria-hidden="true" />
                  {serviceBusy ? 'Stopping…' : 'Turn service off'}
                </button>
              )}
            </div>
          </details>
          {view === 'controls' && <a className="control console-link" href="/console" target="_blank" rel="noreferrer">Full page <span aria-hidden="true">↗</span></a>}
        </div>
      </header>
      <div className="notices" role="alert">
        {/* The console shows the same notices, with buttons. */}
        {view !== 'controls' && (lost ? <div className="error-banner">Connection lost. Reconnecting…</div> : wrong && <div className="error-banner">{wrong}</div>)}
        {error && <div className="error-banner">{error}<button type="button" className="control" aria-label="Dismiss error" onClick={() => setError('')}>×</button></div>}
      </div>
      <div className="conversation-layout" hidden={view !== 'conversation'}>
        <ConversationView sources={filters} source={filter} onSource={setFilter} messages={messages} status={status} busy={past.busy} failed={past.failed} connected={!lost} onRetry={() => void history.retry()} onSend={send} onStop={() => void interrupt()} />
        <aside className="context-panel">
          <div ref={profileSlot} className="orbit" role="img" aria-label="Live selected avatar preview" />
          <div className="companion-actions">
            <span className="companion-route">{hearingSummary}</span>
            <button type="button" className="primary-link" disabled={lost || desktopBusy} onClick={() => void toggleDesktop()}>{desktop?.running ? 'Hide desktop' : 'Spawn desktop'}</button>
            <button type="button" className="primary-link" onClick={() => open('avatar')}>Avatar <span aria-hidden="true">↗</span></button>
          </div>
        </aside>
      </div>
      {view === 'performance' && <PerformanceView entries={entries} tab={performanceTab} onTabChange={setPerformanceTab} filter={logFilter} onFilterChange={setLogFilter} />}
      <section key="avatar-stage" className={profileMode ? 'embedded-panel avatar-stage avatar-profile' : view === 'performance' ? 'embedded-panel avatar-stage avatar-mini' : 'embedded-panel avatar-stage'} hidden={!stageVisible} style={profileMode && profileRect ? { left: profileRect.left, top: profileRect.top, width: profileRect.width, height: profileRect.height } : undefined}>{!avatarReady && <div role="status" aria-live="polite" style={{position:"absolute",top:12,left:"50%",transform:"translateX(-50%)",width:"max-content",maxWidth:"calc(100% - 12px)",zIndex:6,padding:"8px 12px",borderRadius:10,background:"rgba(13,13,15,.92)",color:"#f8fafc",fontSize:12,pointerEvents:"auto"}}>{avatarSlow ? <>The avatar is taking long to load. <button type="button" onClick={retryAvatar} style={{textDecoration:"underline",marginLeft:4}}>Try again</button></> : "Loading avatar"}</div>}<div className="panel-heading stage-heading">{view === 'performance' ? <h2>Live avatar</h2> : <a className="external-link" href="/avatar" target="_blank" rel="noreferrer">Open avatar <span aria-hidden="true">↗</span></a>}</div>{avatarLoaded && <iframe ref={avatarFrame} title="Nova avatar studio" aria-hidden={profileMode || undefined} tabIndex={view === 'avatar' ? 0 : -1} src="/avatar?cam=half" onLoad={() => { setAvatarReady(false); setAvatarSlow(false); setAvatarEpoch(n => n + 1); avatarFrame.current?.contentWindow?.postMessage({ type: 'nova-stage-visibility', active: stageVisible, compact: view !== 'avatar' }, location.origin); }} />}</section>
      {view === 'controls' && <section key="controls" className="embedded-panel session-panel" aria-label="Console"><iframe title="Nova console" src="/console?embed=studio" /></section>}
    </main>
  </div>;
}

createRoot(document.getElementById('root')!).render(<React.StrictMode><App /></React.StrictMode>);
