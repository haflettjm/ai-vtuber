/** Who answers in the chat box and whose voice is heard. Nova does both unless the owner picks otherwise. */
import { useSyncExternalStore } from 'react';
import { isNova } from './mode';

export interface NovaChoice {
  /** 'nova': her own brain. 'page': a model in this browser, or a provider the owner added here. */
  brain: 'nova' | 'page';
  /** Only counts for brain 'page': Nova's voice reads the reply, the owner's provider does, or nobody. */
  voice: 'nova' | 'page' | 'off';
}

const KEY = 'nova.choice';
const DEFAULT: NovaChoice = { brain: 'nova', voice: 'nova' };
let current: NovaChoice | null = null;
const listeners = new Set<() => void>();

export function readChoice(): NovaChoice {
  if (current) return current;
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<NovaChoice>;
    current = {
      brain: v.brain === 'page' ? 'page' : 'nova',
      voice: v.voice === 'page' || v.voice === 'off' ? v.voice : 'nova',
    };
  } catch {
    current = DEFAULT;
  }
  return current;
}

export function writeChoice(next: NovaChoice): void {
  current = next;
  try { localStorage.setItem(KEY, JSON.stringify(next)); } catch { /* private window: lasts until reload */ }
  listeners.forEach((f) => f());
}

export function onChoice(f: () => void): () => void {
  listeners.add(f);
  return () => { listeners.delete(f); };
}

export function useChoice(): NovaChoice {
  return useSyncExternalStore(onChoice, readChoice, () => DEFAULT);
}

/** True when a chat message goes to Nova herself. */
export function novaAnswers(): boolean {
  return isNova() && readChoice().brain === 'nova';
}

export function forgetChoiceForTests(): void { current = null; }
