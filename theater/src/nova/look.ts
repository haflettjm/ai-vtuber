/**
 * Her look: outfit, body and avatar. Nova keeps it on disk and tells every open page about a change,
 * so the Studio, her stage and this app always show the same one.
 */
import { isNova } from './mode';

export interface LookControl {
  key: string; label: string; type: 'select' | 'toggle' | 'slider';
  options?: { id: string; label: string; osc_value?: number }[];
  min?: number; max?: number; step?: number; osc_param?: string; osc_type?: string;
}
export interface Look {
  id: string;
  manifest: { categories?: Record<string, LookControl[]>; presets?: { label: string; values: Record<string, unknown> }[] } | null;
  values: Record<string, unknown>;
}

let look: Look = { id: '', manifest: null, values: {} };
const listeners = new Set<() => void>();
export const getLook = (): Look => look;
export const onLook = (cb: () => void): (() => void) => { listeners.add(cb); return () => { listeners.delete(cb); }; };
/** Called by the driver with what Nova has saved. */
export function setLook(next: Look): void {
  if (next.id !== look.id && pending.expected_active_id) {
    clearTimeout(timer);
    pending = { values: {}, osc: [] };
    failed?.('Avatar changed before the pending look edit could be saved.');
  }
  look = next;
  listeners.forEach(cb => cb());
}

let pending: { expected_active_id?: string; values: Record<string, unknown>; osc: unknown[] } = { values: {}, osc: [] };
let timer: ReturnType<typeof setTimeout> | undefined;
let failed: ((message: string) => void) | undefined;
export const onLookError = (cb: (message: string) => void): void => { failed = cb; };

function send(): void {
  clearTimeout(timer);
  if (!Object.keys(pending.values).length) return;
  if (!pending.expected_active_id || pending.expected_active_id !== look.id) {
    pending = { values: {}, osc: [] };
    failed?.('Avatar changed before the pending look edit could be saved.');
    return;
  }
  const body = JSON.stringify(pending);
  pending = { values: {}, osc: [] };
  // keepalive: a change made just before the page closes is still saved.
  fetch('/avatar/options', { method: 'POST', keepalive: true, headers: { 'content-type': 'application/json', 'x-vtuber': '1' }, body })
    .then(async r => { const d = r.ok ? await r.json() : { save_error: r.status === 409 ? 'Avatar changed before the look edit could be saved.' : `Nova refused it (${r.status})` }; if (d.save_error) failed?.(d.save_error); })
    .catch(() => failed?.('Nova did not answer'));
}
if (typeof window !== 'undefined') window.addEventListener('pagehide', send);

/** Save part of her look. Quick changes go together; none is dropped. */
export function saveLook(values: Record<string, unknown>): void {
  if (!isNova()) return;
  if (!look.id) { failed?.('No avatar is selected'); return; }
  pending.expected_active_id = look.id;
  const controls = Object.values(look.manifest?.categories ?? {}).flat();
  for (const [key, value] of Object.entries(values)) {
    const c = controls.find(x => x.key === key);
    if (!c?.osc_param) continue;
    if (c.type === 'toggle') pending.osc.push({ param: c.osc_param, kind: 'bool', value: Boolean(value) });
    else if (c.type === 'slider') pending.osc.push({ param: c.osc_param, kind: 'float', value: Number(value) });
    else pending.osc.push({ param: c.osc_param, kind: c.osc_type ?? 'int', value: c.options?.find(o => o.id === value)?.osc_value ?? 0 });
  }
  Object.assign(pending.values, values);
  setLook({ ...look, values: { ...look.values, ...values } });
  clearTimeout(timer);
  timer = setTimeout(send, 60);
}
