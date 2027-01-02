import React, { useEffect, useState } from 'react';

type Range = 'session' | 'today' | 'all';
type Values = Record<string, unknown>;
const ranges: [Range, string][] = [['session', 'Session'], ['today', 'Today'], ['all', 'All time']];
const metrics = [
  ['input', 'Input tokens'], ['cached', 'Cached input'], ['cache_hit_pct', 'Cache hits'],
  ['cache_write', 'Cache writes'], ['output', 'Output tokens'], ['reasoning', 'Reasoning tokens'],
  ['cost_usd', 'Reported cost'], ['estimate_usd', 'List price estimate'],
] as const;

const record = (value: unknown): Values => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Values : {};
const items = (value: unknown): Values[] => Array.isArray(value) ? value.filter(v => v !== null && typeof v === 'object' && !Array.isArray(v)).map(record) : [];
const number = (value: unknown): number | null => typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null;
const text = (value: unknown, fallback = 'Unknown') => typeof value === 'string' && value.trim() ? value : fallback;
const count = (value: unknown): string => number(value) === null ? 'unknown' : Math.round(number(value)!).toLocaleString();
const money = (value: unknown): string => {
  const n = number(value);
  return n === null ? 'unknown' : n === 0 ? '$0' : `$${n.toFixed(n < .01 ? 6 : n < 1 ? 4 : 2)}`;
};
const metricValue = (key: string, value: unknown): string => {
  if (key === 'cost_usd' || key === 'estimate_usd') return money(value);
  if (key === 'cache_hit_pct') { const n = number(value); return n === null ? 'unknown' : `${n.toFixed(1)}%`; }
  return count(value);
};
const time = (value: unknown): string | null => {
  const n = number(value);
  if (n === null || n === 0 || n * 1000 > 8640000000000000) return null;
  return new Date(n * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
};
const formatAmount = (row: Values): string => {
  const n = number(row.amount);
  if (n === null) return 'unknown';
  if (row.unit === 'seconds') return `${n.toLocaleString(undefined, { maximumFractionDigits: 2 })} s of audio`;
  if (row.unit === 'characters') return `${count(n)} characters`;
  return `${n.toLocaleString()} ${text(row.unit, 'units')}`;
};
function CallDetails({ row }: { row: Values }) {
  const failed = number(row.failed), cancelled = number(row.cancelled);
  const details = [failed ? `${count(failed)} failed` : '', cancelled ? `${count(cancelled)} cut off` : ''].filter(Boolean);
  return <>{count(row.calls)}{details.length > 0 && <small>{details.join(' · ')}</small>}</>;
}

function Metric({ row, metric }: { row: Values; metric: string }) {
  const reported = number(record(row.reported_by)[metric === 'cache_hit_pct' ? 'cached' : metric]);
  const calls = number(row.calls), missing = number(row.unknown);
  const answered = calls !== null && missing !== null ? Math.max(0, calls - missing) : null;
  const partial = number(row[metric]) !== null && reported !== null && answered !== null && reported < answered;
  return <>{metricValue(metric, row[metric])}{partial && <small>From {count(reported)} of {count(answered)} calls</small>}</>;
}

function Figure({ label, children }: { label: string; children: React.ReactNode }) {
  return <div><dt>{label}</dt><dd>{children}</dd></div>;
}

function TokenRows({ group, rows }: { group: 'model' | 'job'; rows: Values[] }) {
  return <section className="usage-breakdown" aria-label={`Usage by ${group}`}>
    <h3>By {group}</h3>
    {rows.map((row, index) => <details className="usage-detail" key={`${text(row[group])}-${text(row.host, '')}-${index}`}>
      <summary>
        <span>{text(row[group])}{group === 'model' && <small>{text(row.host, '')}</small>}</span>
        <small>{count(row.calls)} calls</small>
      </summary>
      <dl className="usage-figures">
        <Figure label="Calls"><CallDetails row={row} /></Figure>
        <Figure label="Calls without usage">{count(row.unknown)}</Figure>
        {metrics.map(([key, label]) => <Figure key={key} label={label}><Metric row={row} metric={key} /></Figure>)}
      </dl>
    </details>)}
  </section>;
}

function SpeechRows({ rows }: { rows: Values[] }) {
  return <section className="usage-breakdown" aria-label="Voice and hearing usage">
    <h3>Voice and hearing</h3>
    {rows.map((row, index) => <details className="usage-detail" key={`${text(row.model)}-${text(row.job)}-${index}`}>
      <summary>
        <span>{text(row.model)}<small>{[text(row.job, ''), text(row.host, '')].filter(Boolean).join(' · ')}</small></span>
        <small>{formatAmount(row)}</small>
      </summary>
      <dl className="usage-figures">
        <Figure label="Calls"><CallDetails row={row} /></Figure>
        <Figure label="Sent">{formatAmount(row)}</Figure>
        <Figure label="Billed">
          {row.host === 'this computer' ? 'Nothing' : number(row.billed) === null ? 'Unknown' : `${count(row.billed)} characters`}
          {number(row.billed) !== null && number(row.billed_by) !== null && number(row.calls) !== null
            && number(row.billed_by)! < number(row.calls)! && <small>From {count(row.billed_by)} of {count(row.calls)} calls</small>}
        </Figure>
      </dl>
    </details>)}
  </section>;
}

function JevBilling({ jev }: { jev: Values }) {
  const calls = number(jev.calls) ?? 0;
  if (calls === 0) return null;
  const rate = number(jev.rate_per_1m_input_usd) ?? 0.042;
  const avg = number(jev.avg_input_tokens);
  const failed = number(jev.failed) ?? 0;
  const cancelled = number(jev.cancelled) ?? 0;
  const notes = [failed ? `${count(failed)} failed` : '', cancelled ? `${count(cancelled)} timed out` : ''].filter(Boolean);
  return <section className="usage-breakdown" aria-label="TypeSafe Jev billing">
    <h3>TypeSafe Jev (Turn &amp; overlap decisions)</h3>
    <dl className="usage-overview">
      <Figure label="Jev decisions">{count(calls)}{notes.length > 0 && <small>{notes.join(' · ')}</small>}</Figure>
      <Figure label="Input tokens">{count(jev.input_tokens)}{avg !== null && <small>{Math.round(avg)} avg/call</small>}</Figure>
      <Figure label="Estimated cost">{money(jev.effective_cost_usd)}<small>${rate.toFixed(3)} / 1M input, output free</small></Figure>
      <Figure label="Per 1k decisions">{money(jev.cost_per_1k_calls_usd)}</Figure>
    </dl>
  </section>;
}

/** Displays one period of the /usage response without treating unreported values as zero. */
export function UsageSummary({ data, range }: { data: unknown; range: Range }) {
  const root = record(data), period = record(root[range]), total = record(period.total), jev = record(period.jev);
  const models = items(period.models), jobs = items(period.jobs), speech = items(period.speech), balance = record(root.balance);
  const calls = number(total.calls), missing = number(total.unknown), since = time(period.since), balanceTime = time(balance.at);
  const hasReportedCost = number(total.cost_usd) !== null;
  return <>
    {since && <p className="usage-note">Since {since}</p>}
    <dl className="usage-overview">
      <Figure label="Calls">{count(total.calls)}</Figure>
      <Figure label="Input tokens">{count(total.input)}</Figure>
      <Figure label="Output tokens">{count(total.output)}</Figure>
      <Figure label={hasReportedCost ? 'Reported cost' : 'Estimated cost'}>
        {money(hasReportedCost ? total.cost_usd : total.estimate_usd)}
        {hasReportedCost && number(total.estimate_usd) !== null && <small>{money(total.estimate_usd)} list price</small>}
      </Figure>
      {Object.keys(balance).length > 0 && <Figure label="Account balance">
        {money(balance.remaining_usd)}
        {(balanceTime || text(balance.error, '')) && <small>{[balanceTime ? `As of ${balanceTime}` : '', text(balance.error, '')].filter(Boolean).join(' · ')}</small>}
      </Figure>}
    </dl>
    <JevBilling jev={jev} />
    {missing !== null && missing > 0 && <p className="usage-note">{count(missing)} {missing === 1 ? 'call' : 'calls'} without a usage report. Totals may be higher.</p>}
    <details className="usage-detail usage-totals">
      <summary>Token and cost details</summary>
      <dl className="usage-figures">
        <Figure label="Calls without usage">{count(total.unknown)}</Figure>
        {metrics.filter(([key]) => !['input', 'output', 'cost_usd'].includes(key)).map(([key, label]) =>
          <Figure key={key} label={label}><Metric row={total} metric={key} /></Figure>)}
      </dl>
      <p className="usage-note">Input includes cached tokens. Output includes reasoning tokens. List price estimates can exclude cache discounts.</p>
    </details>
    {calls === 0 && <p className="usage-note">No model calls in this period.</p>}
    {models.length > 0 && <TokenRows group="model" rows={models} />}
    {jobs.length > 0 && <TokenRows group="job" rows={jobs} />}
    {speech.length > 0 && <SpeechRows rows={speech} />}
  </>;
}

/** Fetches on mount and on explicit refresh. */
export function UsagePanel() {
  const [range, setRange] = useState<Range>('session');
  const [data, setData] = useState<unknown>(null);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(true);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    const dayStart = Math.floor(new Date().setHours(0, 0, 0, 0) / 1000);
    fetch(`/usage?day_start=${dayStart}`, { cache: 'no-store', signal: controller.signal })
      .then(response => { if (!response.ok) throw new Error('Usage unavailable'); return response.json(); })
      .then(value => {
        if (controller.signal.aborted) return;
        const root = record(value);
        if (!ranges.every(([key]) => Object.keys(record(root[key])).length > 0)) throw new Error('Invalid usage response');
        setData(value);
        setError('');
      })
      .catch(() => { if (!controller.signal.aborted) setError('Could not load usage.'); })
      .finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [revision]);
  function refresh() {
    setLoading(true);
    setError('');
    setRevision(value => value + 1);
  }
  return <section aria-label="Model usage" className="usage-panel perf-usage">
    <div className="usage-toolbar">
      <div className="performance-switch" role="group" aria-label="Usage period">
        {ranges.map(([key, label]) => <button type="button" key={key} className="filter"
          aria-pressed={range === key} onClick={() => setRange(key)}>{label}</button>)}
      </div>
      <button type="button" className="control usage-refresh" aria-label="Refresh usage" title="Refresh usage"
        onClick={refresh} disabled={loading}><span aria-hidden="true">↻</span></button>
    </div>
    {loading && <p role="status" className="usage-note">{data === null ? 'Loading usage…' : 'Refreshing…'}</p>}
    {error && <p role="alert" className="perf-warning">{error}{data !== null && ' Showing the last update.'}</p>}
    {data !== null && <UsageSummary key={range} data={data} range={range} />}
  </section>;
}
export default UsagePanel;
