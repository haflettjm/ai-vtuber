import { isEmbed, isTauri } from '@/lib/platform';

/** True when Nova hosts this stage: her full view at /theater, or her page at /embed/?nova. */
export function isNova(): boolean {
  if (typeof window === 'undefined') return false;
  return Boolean(window.location?.pathname?.startsWith('/theater')) || new URLSearchParams(window.location?.search).has('nova');
}
/** True in the desktop app, where she stands on the desktop with nothing behind her. */
export function isNovaDesktop(): boolean {
  if (!isNova() || !isTauri() || !isEmbed()) return false;
  try {
    return window.self === window.top;
  } catch {
    return false;
  }
}
export const NOVA_MODEL = '/avatar/model.vrm';

/** Sends something to Nova. When she refuses, the error holds her reason in plain words. */
export async function postNova(path: string, body: unknown): Promise<Record<string, unknown>> {
  const raw = body instanceof ArrayBuffer;
  const r = await fetch(path, {
    method: 'POST',
    headers: { 'content-type': raw ? 'application/octet-stream' : 'application/json', 'x-vtuber': '1' },
    body: raw ? body : JSON.stringify(body),
  }).catch(() => { throw new Error('Could not reach Nova. Check that she is running.'); });
  const v = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) throw new Error(typeof v.error === 'string' ? v.error : `Nova did not take it (${r.status})`);
  return v;
}

/** The chat box talks to Nova's own brain. Her answer comes back as voice on the event feed. */
export async function askNova(text: string, pictures: string[] = []): Promise<void> {
  if (pictures.length > 0) await postNova('/look', { text, pictures });
  else await postNova('/say', { text }); // as her co-host, so she always answers
}

/** Stops what Nova is saying. */
export async function hushNova(): Promise<void> {
  await postNova('/interrupt', {}).catch(() => {});
}

export interface Senses { sees: boolean; why_blind: string | null; ear: boolean; mic_live: boolean; voice: boolean; in_call: boolean }

/** What Nova can do right now. */
export async function senses(): Promise<Senses> {
  const r = await fetch('/senses', { cache: 'no-store' });
  if (!r.ok) throw new Error(`Nova did not answer (${r.status})`);
  return (await r.json()) as Senses;
}
