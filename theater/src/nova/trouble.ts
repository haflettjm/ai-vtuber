/** What is wrong with the stage right now. Shown by StageNotice, reported from wherever it goes wrong. */
export type Trouble = 'webgl' | 'avatar' | 'offline';

const now = new Set<Trouble>();
const listeners = new Set<() => void>();
/** The one to show first: without 3D nothing else matters, and without Nova no avatar can load. */
const ORDER: Trouble[] = ['webgl', 'offline', 'avatar'];

export function trouble(what: Trouble, on: boolean): void {
  if (now.has(what) === on) return;
  if (on) now.add(what);
  else now.delete(what);
  listeners.forEach((f) => f());
}
export const worst = (): Trouble | null => ORDER.find((t) => now.has(t)) ?? null;
export function onTrouble(f: () => void): () => void {
  listeners.add(f);
  return () => { listeners.delete(f); };
}
