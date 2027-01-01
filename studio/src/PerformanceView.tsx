import { UsagePanel } from './UsagePanel';
import './performance.css';

export type PerformanceEntry = {
  key: number;
  eventType: string;
  wall: number | null;
  metrics: Record<string, number>;
  message?: string;
  reason?: string;
  warnings?: string[];
  phase?: string;
  rig_tier?: string;
};

type PerformanceTab = 'events' | 'usage';
type EventFilter = 'all' | 'avatar' | 'voice';
type Props = {
  entries: PerformanceEntry[];
  tab: PerformanceTab;
  onTabChange: (tab: PerformanceTab) => void;
  filter: EventFilter;
  onFilterChange: (filter: EventFilter) => void;
};

const eventNames: Record<string, string> = {
  perf: 'Voice detection', final_text: 'Transcription', operator_decision: 'Turn decision',
  reply: 'Reply', speech_end: 'Voice playback', avatar_telemetry: 'Avatar',
  turn_cancel: 'Reply stopped', error: 'Problem', llm_error: 'Model error',
};
const labels: Record<string, [string, string]> = {
  frames: ['Frames', ''], vad_us_avg: ['Avg. frame', ' µs'], vad_us_max: ['Slowest frame', ' µs'],
  backlog_ms_max: ['Audio backlog', ' ms'], audio_s: ['Speech', ' s'], asr_s: ['Transcription', ' s'],
  wait_s: ['Wait', ' s'], rtf: ['Real time', '×'], latency_ms: ['Decision', ' ms'],
  speaker_s: ['Model', ' s'], total_s: ['Total', ' s'], ttfa_ms: ['First audio', ' ms'],
  playback_s: ['Playback', ' s'], fps: ['FPS', ''], dt_avg_ms: ['Avg. frame', ' ms'],
  dt_max_ms: ['Slowest frame', ' ms'], hitches: ['Stutters', ''], visemes_ok: ['Mouth shapes', ''],
  vrma_weight: ['Motion blend', ''], head_span_deg: ['Head span', '°'], torso_span_deg: ['Torso span', '°'],
  arms_span_deg: ['Arm span', '°'], fingers_span_deg: ['Finger span', '°'], hips_legs_span_deg: ['Leg span', '°'],
  hips_shift_cm: ['Hip shift', ' cm'], max_step_deg: ['Largest step', '°'], peak_vel_deg_s: ['Peak velocity', '°/s'],
  snap_count: ['Snaps', ''], min_hand_mouth_cm: ['Hand to mouth distance', ' cm'],
  face_occluded_frames: ['Face covered', ' frames'], jaw_open_max: ['Jaw opening', ''],
  visemes_dropped_stale: ['Stale visemes', ''], visemes_dropped_not_speaking: ['Visemes outside speech', ''],
};
const avatarSummary = new Set(['fps', 'dt_avg_ms', 'dt_max_ms', 'hitches', 'visemes_ok']);
const filters: [EventFilter, string][] = [['all', 'All'], ['avatar', 'Avatar'], ['voice', 'Voice & system']];
const localTime = new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' });

function MetricList({ entries }: { entries: [string, number][] }) {
  if (!entries.length) return null;
  return <dl className="perf-metrics">{entries.map(([key, value]) => {
    const [label, unit] = labels[key] ?? [key.replaceAll('_', ' '), ''];
    const figure = Number.isInteger(value) ? String(value) : value.toFixed(unit === ' ms' || unit === ' µs' ? 1 : 2);
    return <div key={key}><dt>{label}</dt><dd>{figure}{unit}</dd></div>;
  })}</dl>;
}

function EventRow({ entry }: { entry: PerformanceEntry }) {
  const avatar = entry.eventType === 'avatar_telemetry';
  const metrics = Object.entries(entry.metrics);
  const summary = avatar ? metrics.filter(([key]) => avatarSummary.has(key)) : metrics;
  const details = avatar ? metrics.filter(([key]) => !avatarSummary.has(key)) : [];
  const date = typeof entry.wall === 'number' ? new Date(entry.wall * 1000) : null;
  return <li className="perf-event">
    <div className="perf-event-heading">
      <strong>{eventNames[entry.eventType] ?? entry.eventType.replaceAll('_', ' ')}</strong>
      {date && Number.isFinite(date.getTime()) && <time dateTime={date.toISOString()}>{localTime.format(date)}</time>}
    </div>
    {(entry.message || entry.reason) && <p className="perf-event-note">{entry.message || entry.reason}</p>}
    <MetricList entries={summary} />
    {entry.warnings?.map((warning, index) => <p className="perf-warning" key={`${index}:${warning}`}>
      <span aria-hidden="true">⚠︎</span> {warning}
    </p>)}
    {(details.length > 0 || entry.phase || entry.rig_tier) && <details className="perf-event-details">
      <summary>Motion and lip-sync details</summary>
      {(entry.phase || entry.rig_tier) && <p className="perf-event-note">{[entry.phase, entry.rig_tier].filter(Boolean).join(' · ')}</p>}
      <MetricList entries={details} />
    </details>}
  </li>;
}

export function PerformanceView({ entries, tab, onTabChange, filter, onFilterChange }: Props) {
  const shown = tab === 'events' ? entries.filter(entry => filter === 'all'
    || (filter === 'avatar' ? entry.eventType === 'avatar_telemetry' : entry.eventType !== 'avatar_telemetry')) : [];

  return <section className="view-panel performance-panel perf-panel" aria-label="Performance details">
    <div className="performance-toolbar">
      <div className="performance-switch" role="group" aria-label="Performance view">
        <button type="button" className="filter" aria-pressed={tab === 'events'} onClick={() => onTabChange('events')}>
          <span aria-hidden="true">≋</span> Events
        </button>
        <button type="button" className="filter" aria-pressed={tab === 'usage'} onClick={() => onTabChange('usage')}>
          <span aria-hidden="true">∑</span> Usage
        </button>
      </div>
      {tab === 'events' && <span className="perf-count">{shown.length} {shown.length === 1 ? 'event' : 'events'}</span>}
    </div>
    {tab === 'events' ? <>
      <div className="perf-filters" role="group" aria-label="Performance event type">
        {filters.map(([id, label]) => <button type="button" key={id} className="filter" aria-pressed={filter === id}
          onClick={() => onFilterChange(id)}>{label}</button>)}
      </div>
      <div className="log-list perf-events-scroll">
        {shown.length > 0 ? <ol className="perf-events" aria-label="Recent events">
          {shown.reverse().map(entry => <EventRow key={entry.key} entry={entry} />)}
        </ol> : <p className="perf-empty">No {filter === 'all' ? '' : `${filter === 'avatar' ? 'avatar' : 'voice or system'} `}events yet.</p>}
      </div>
    </> : <UsagePanel />}
  </section>;
}
