/**
 * Sound for replies that did not come from Nova's own brain. Nova's voice and a voice played by this
 * page never overlap: the page plays only while it holds the floor, and Nova waits until it is free.
 */
import { readActiveTtsMode } from '@/llm/activeAudioModes';
import { hushNova, postNova } from './mode';
import { onChoice, readChoice } from './choice';

const RENEW_MS = 6000;
const TRY_MS = 250;
const WAIT_MS = 30_000;
/** One call to Nova's voice takes this much text. */
const LINE_CHARS = 500;

const page = Math.random().toString(36).slice(2);
/** Goes up when the running reply must stop. */
let round = 0;
let stopPage: (() => void) | null = null;
/** The reply before this one, until it is silent and has given the floor back. */
let last: Promise<unknown> = Promise.resolve();
let reading = false;

/** The voice for the next reply. Without a voice provider there is nothing the page could play. */
export function pageVoice(): 'nova' | 'page' | 'off' {
  const { voice } = readChoice();
  return voice === 'page' && readActiveTtsMode().kind !== 'custom' ? 'off' : voice;
}

const floor = (hold: boolean) => postNova('/floor', { page, hold });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Ends a reply of this page: someone talks to Nova, the owner pressed stop, or the choice changed. */
export function endPageReply(): void {
  round++;
  stopPage?.();
}
onChoice(endPageReply);

/** Runs one reply after the one before it has ended. */
function next<T>(run: (mine: number) => Promise<T>): Promise<T> {
  endPageReply();
  const mine = round;
  const now = last.then(() => run(mine));
  last = now.catch(() => {});
  return now;
}

/** Plays with the page's own voice. Resolves false when Nova kept the floor or the reply was ended. */
export function withFloor(play: () => Promise<void>, stop: () => void): Promise<boolean> {
  return next(async (mine) => {
    const until = Date.now() + WAIT_MS;
    for (;;) {
      if (mine !== round) return false;
      if (await floor(true).then(() => true, () => false)) break;
      if (Date.now() > until) return false;
      await wait(TRY_MS);
    }
    // Losing the floor, for example because Nova restarted, ends the sound at once.
    const renew = setInterval(() => { floor(true).catch(stop); }, RENEW_MS);
    try {
      if (mine !== round) return false;
      stopPage = stop;
      await play();
    } finally {
      clearInterval(renew);
      stopPage = null;
      await floor(false).catch(() => {});
    }
    return mine === round;
  });
}

/** Splits at sentence ends so that no line is too long for one call. */
export function voiceLines(text: string): string[] {
  const out: string[] = [];
  for (const sentence of text.match(/[^.!?。！？]+[.!?。！？]*\s*/g) ?? [text]) {
    const last = out.length - 1;
    if (last >= 0 && out[last]!.length + sentence.length <= LINE_CHARS) out[last] += sentence;
    else for (let i = 0; i < sentence.length; i += LINE_CHARS) out.push(sentence.slice(i, i + LINE_CHARS));
  }
  return out.map((s) => s.trim()).filter(Boolean);
}

/** Nova's voice reads the reply. Her body follows by itself, as with her own lines. */
export async function novaReads(text: string): Promise<void> {
  if (reading) await hushNova();
  return next(async (mine) => {
    reading = true;
    try {
      for (const line of voiceLines(text)) {
        if (mine !== round) return;
        const r = await postNova('/read-out', { text: line });
        if (r.interrupted || r.muted) return;
      }
    } finally {
      reading = false;
    }
  });
}
