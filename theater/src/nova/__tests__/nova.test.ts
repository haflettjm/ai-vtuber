import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { forgetChoiceForTests, novaAnswers, readChoice, writeChoice } from '../choice';
import { askNova } from '../mode';
import { endPageReply, novaReads, pageVoice, voiceLines, withFloor } from '../pageVoice';
import { allowModel, allowedModels, modelBytes, repoOf, sizeText } from '../models';
import { NovaEar, toPcm16 } from '../ear';
import { resolveBestMirrorConfig } from '@/llm/modelMirror';
import { getWebLLMEngine } from '@/llm/webLLMProvider';
import { APP_CONFIG } from '@/config';

type Call = { path: string; body: unknown; headers: Record<string, string> };
let calls: Call[] = [];
let answer: (path: string, body: any) => { status?: number; json?: unknown } | Promise<{ status?: number; json?: unknown }> = () => ({});

beforeEach(() => {
  const kept = new Map<string, string>();
  const localStorage = {
    getItem: (k: string) => kept.get(k) ?? null,
    setItem: (k: string, v: string) => void kept.set(k, v),
    removeItem: (k: string) => void kept.delete(k),
  };
  vi.stubGlobal('localStorage', localStorage);
  vi.stubGlobal('window', { location: { pathname: '/theater/', search: '' }, localStorage, isSecureContext: true, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => true });
  forgetChoiceForTests();
  calls = [];
  answer = () => ({});
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const body = typeof init.body === 'string' ? JSON.parse(init.body) : init.body;
    calls.push({ path: String(path), body, headers: (init.headers ?? {}) as Record<string, string> });
    const a = await answer(String(path), body);
    return new Response(JSON.stringify(a.json ?? {}), { status: a.status ?? 200 });
  });
});
afterEach(() => { endPageReply(); vi.unstubAllGlobals(); });
const paths = () => calls.map((c) => (c.path === '/floor' ? `/floor ${(c.body as { hold: boolean }).hold}` : c.path));

describe('who answers', () => {
  it('is Nova until the owner picks otherwise, and can be put back', () => {
    expect(readChoice()).toEqual({ brain: 'nova', voice: 'nova' });
    expect(novaAnswers()).toBe(true);
    writeChoice({ brain: 'page', voice: 'off' });
    forgetChoiceForTests();
    expect(readChoice()).toEqual({ brain: 'page', voice: 'off' });
    expect(novaAnswers()).toBe(false);
    localStorage.setItem('nova.choice', 'broken');
    forgetChoiceForTests();
    expect(novaAnswers()).toBe(true);
  });

  it('sends pictures to her eyes and shows her reason when she refuses', async () => {
    await askNova('hi');
    await askNova('look', ['data:image/png;base64,AA==']);
    expect(paths()).toEqual(['/say', '/look']);
    expect(calls[1]!.headers['x-vtuber']).toBe('1');
    answer = () => ({ status: 409, json: { error: 'reads text only' } });
    await expect(askNova('look', ['x'])).rejects.toThrow('reads text only');
  });
});

describe('one voice at a time', () => {
  it('waits until Nova is quiet, and gives the floor back', async () => {
    let busy = 2;
    answer = (p, b) => (p === '/floor' && b.hold && busy-- > 0 ? { status: 409 } : {});
    const play = vi.fn(async () => { expect(paths().at(-1)).toBe('/floor true'); });
    expect(await withFloor(play, () => {})).toBe(true);
    expect(play).toHaveBeenCalledOnce();
    expect(paths()).toEqual(['/floor true', '/floor true', '/floor true', '/floor false']);
  });

  it('is silent when the reply was ended while it waited', async () => {
    answer = () => ({ status: 409 });
    const play = vi.fn(async () => {});
    const reply = withFloor(play, () => {});
    await new Promise((r) => setTimeout(r, 20));
    endPageReply();
    expect(await reply).toBe(false);
    expect(play).not.toHaveBeenCalled();
  });

  it('starts a second reply only after the first is silent and has given the floor back', async () => {
    const log: string[] = [];
    let end = () => {};
    const first = withFloor(() => new Promise<void>((r) => { log.push('first'); end = r; }), () => { log.push('stop'); setTimeout(end, 30); });
    await vi.waitFor(() => expect(log).toEqual(['first']));
    const second = withFloor(async () => { log.push(`second after ${paths().at(-2)}`); }, () => {});
    expect(await first).toBe(false);
    expect(await second).toBe(true);
    expect(log).toEqual(['first', 'stop', 'second after /floor false']);
  });

  it('has Nova read line by line and stops when she is interrupted', async () => {
    answer = (p) => (p === '/read-out' ? { json: { interrupted: calls.length > 1 } } : {});
    await novaReads(`${'a'.repeat(400)}. ${'b'.repeat(400)}. ${'c'.repeat(400)}.`);
    expect(paths()).toEqual(['/read-out', '/read-out']);
  });

  it('splits long text without losing any', () => {
    const text = `One. Two! ${'x'.repeat(1200)} 三。`;
    const lines = voiceLines(text);
    expect(lines.every((l) => l.length <= 500)).toBe(true);
    expect(lines.join('').replace(/\s/g, '')).toBe(text.replace(/\s/g, ''));
  });

  it('has no page voice without a voice service', () => {
    writeChoice({ brain: 'page', voice: 'page' });
    expect(pageVoice()).toBe('off');
    localStorage.setItem('xiaochun.tts.mode', 'custom:mine');
    expect(pageVoice()).toBe('page');
  });
});

describe('models in the browser', () => {
  it('does not load a model the owner did not agree to', async () => {
    await expect(getWebLLMEngine()).rejects.toThrow('Brain and voice');
    expect(calls).toEqual([]);
    allowModel('a');
    allowModel('a');
    expect(allowedModels()).toEqual(['a']);
  });

  it('uses only the official places and asks nobody for the region', async () => {
    expect(await resolveBestMirrorConfig()).toEqual({
      hfOrigins: ['https://huggingface.co'],
      wasmLibPrefixes: ['https://raw.githubusercontent.com/mlc-ai/binary-mlc-llm-libs/main'],
    });
    expect(calls).toEqual([]);
    expect(repoOf('https://huggingface.co/mlc-ai/x-MLC/resolve/main/')).toBe('mlc-ai/x-MLC');
    expect(repoOf('https://hf-mirror.com/mlc-ai/x')).toBeNull();
  });

  it('states the size that Hugging Face gives', async () => {
    answer = () => ({ json: [{ type: 'file', size: 1_500_000_000 }, { type: 'directory', size: 5 }, { type: 'file', size: 40_000_000 }] });
    expect(sizeText(await modelBytes('o/m'))).toBe('1.54 GB');
    answer = () => ({ status: 404 });
    await expect(modelBytes('o/m')).rejects.toThrow('404');
  });

  it('has no address of the original author in its settings', () => {
    expect(JSON.stringify(APP_CONFIG)).not.toMatch(/firetable\.tech/);
  });
});

describe('the microphone button', () => {
  const loud = () => Float32Array.from({ length: 16_000 }, (_, i) => Math.sin(i / 5) / 2);
  const events = (ear: NovaEar) => { const got: any[] = []; ear.on((e) => { if (e.type !== 'partial_rms' && e.type !== 'speech_prob') got.push(e.type === 'state' ? e.state : e); }); return got; };

  it('explains itself when her own microphone is on', async () => {
    answer = () => ({ json: { mic_live: true, ear: true } });
    const ear = new NovaEar(), got = events(ear);
    await ear.start();
    expect(got.at(-1).message).toContain('already hears you');
    expect(ear.getState()).toBe('error');
  });

  it('has the words written down, or throws the sound away', async () => {
    answer = () => ({ json: { text: 'hello there' } });
    const ear = new NovaEar(), got = events(ear);
    ear.take(loud(), 16_000);
    await ear.stop(true);
    expect((calls[0]!.body as ArrayBuffer).byteLength).toBe(32_000);
    expect(got).toEqual(['recognizing', { type: 'text', text: 'hello there', isFinal: true, rawText: 'hello there' }, 'idle']);
    ear.take(loud(), 16_000);
    await ear.stop(false);
    expect(calls).toHaveLength(1);
  });

  it('ends by itself after speech and quiet, and drops words that come after the message was sent', async () => {
    let write = (_: unknown) => {};
    answer = () => new Promise((r) => { write = r as typeof write; });
    const ear = new NovaEar(), got = events(ear);
    ear.take(new Float32Array(32_000), 16_000);
    expect(calls).toHaveLength(0);
    ear.take(loud(), 16_000);
    ear.take(new Float32Array(32_000), 16_000);
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    ear.resetSession();
    write({ json: { text: 'late' } });
    await new Promise((r) => setTimeout(r, 10));
    expect(got).toEqual(['recognizing', 'idle']);
  });

  it('writes samples as 16-bit numbers', () => {
    const v = new DataView(toPcm16([Float32Array.from([0, 2, -1])]));
    expect([v.getInt16(0, true), v.getInt16(2, true), v.getInt16(4, true)]).toEqual([0, 32767, -32767]);
  });
});
