/**
 * Microphone button for Nova: records in the browser and has Nova's own Whisper write it down.
 * Same calls and events as SttClient, so the chat box and its hold-to-talk button work unchanged.
 * The sound goes only to this computer and is not kept.
 */
import { meanRms, resampleTo, type SttClientEvent, type SttUiState } from '@/stt/sttClient';
import { hushNova, postNova, senses } from './mode';

type Listener = (ev: SttClientEvent) => void;
const RATE = 16_000;
const MAX_S = 29;
const SPEECH_RMS = 0.012;
/** After a click, this much quiet after speech ends the sentence. While the button is held only letting go does. */
const QUIET_S = 1.3;

export function toPcm16(parts: Float32Array[]): ArrayBuffer {
  const n = parts.reduce((a, p) => a + p.length, 0);
  const v = new DataView(new ArrayBuffer(n * 2));
  let at = 0;
  for (const p of parts) for (const x of p) { v.setInt16(at, Math.max(-1, Math.min(1, x)) * 32767, true); at += 2; }
  return v.buffer as ArrayBuffer;
}

export class NovaEar {
  private listeners = new Set<Listener>();
  private state: SttUiState = 'idle';
  private parts: Float32Array[] = [];
  private length = 0;
  private spoke = false;
  private quiet = 0;
  private held = false;
  /** Goes up with each start, stop and send, so late results are dropped. */
  private session = 0;
  private ctx: AudioContext | null = null;
  private stream: MediaStream | null = null;
  private analyser: AnalyserNode | null = null;

  on(f: Listener): () => void { this.listeners.add(f); return () => { this.listeners.delete(f); }; }
  getState(): SttUiState { return this.state; }
  getAnalyser(): AnalyserNode | null { return this.analyser; }
  setTtsSpeakingProvider(): void { /* Nova is asked to be quiet when recording starts */ }
  private emit(ev: SttClientEvent): void { this.listeners.forEach((f) => f(ev)); }
  private set(state: SttUiState): void { this.state = state; this.emit({ type: 'state', state }); }

  async toggle(): Promise<void> {
    if (this.state === 'idle' || this.state === 'error') await this.start(false);
    else await this.stop(true);
  }

  async start(held = true): Promise<void> {
    const mine = ++this.session;
    this.clear();
    this.held = held;
    this.set('listening');
    try {
      const able = await senses();
      if (mine !== this.session) return;
      if (able.mic_live) throw new Error("Nova already hears you through this computer's microphone. Just talk, or mute that microphone in the console first.");
      if (!able.ear) throw new Error("Nova's speech recognition is not running.");
      if (!window.isSecureContext) throw new Error('mic_insecure');
      if (!navigator.mediaDevices?.getUserMedia) throw new Error('mic_unsupported');
      const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
      if (mine !== this.session) { stream.getTracks().forEach((t) => t.stop()); return; }
      void hushNova();
      this.emit({ type: 'speech_start' });
      this.stream = stream;
      const ctx = (this.ctx = new AudioContext());
      const source = ctx.createMediaStreamSource(stream);
      this.analyser = ctx.createAnalyser();
      this.analyser.fftSize = 256;
      this.analyser.smoothingTimeConstant = 0;
      source.connect(this.analyser);
      const tap = ctx.createScriptProcessor(4096, 1, 1);
      const silent = ctx.createGain();
      silent.gain.value = 0;
      tap.onaudioprocess = (e) => { if (mine === this.session) this.take(e.inputBuffer.getChannelData(0), ctx.sampleRate); };
      source.connect(tap).connect(silent).connect(ctx.destination);
    } catch (e) {
      if (mine !== this.session) return;
      this.session++;
      this.close();
      const err = e as Error;
      const kind = { NotAllowedError: 'mic_denied', NotFoundError: 'mic_not_found', SecurityError: 'mic_insecure' }[err.name] ?? err.message;
      this.set('error');
      this.emit({ type: 'error', message: kind });
    }
  }

  /** One block of sound from the microphone. */
  take(block: Float32Array, rate: number): void {
    // The browser uses the block again, so it is copied.
    const pcm = Float32Array.from(resampleTo(RATE, block, rate));
    const rms = meanRms(pcm);
    this.parts.push(pcm);
    this.length += pcm.length;
    this.emit({ type: 'partial_rms', rms });
    this.emit({ type: 'speech_prob', prob: rms > SPEECH_RMS ? 0.95 : 0 });
    if (rms > SPEECH_RMS) { this.spoke = true; this.quiet = 0; } else this.quiet += pcm.length / RATE;
    if (this.length >= MAX_S * RATE || (!this.held && this.spoke && this.quiet > QUIET_S)) void this.stop(true);
  }

  /** Ends the recording. With `finish` its words go to the chat box, without it they are thrown away. */
  async stop(finish: boolean): Promise<void> {
    const mine = ++this.session;
    const parts = this.parts;
    this.clear();
    this.close();
    if (!finish || parts.length === 0) return this.set('idle');
    this.set('recognizing');
    try {
      const { text } = await postNova('/hear', toPcm16(parts));
      if (mine !== this.session) return;
      if (typeof text === 'string' && text) this.emit({ type: 'text', text, isFinal: true, rawText: text });
      else this.emit({ type: 'error', message: 'empty_transcript' });
      this.set('idle');
    } catch (e) {
      if (mine !== this.session) return;
      this.set('error');
      this.emit({ type: 'error', message: (e as Error).message });
    }
  }

  /** The owner typed or sent the message: what was recorded so far no longer belongs to it. */
  resetSession(): void {
    this.clear();
    if (this.state === 'recognizing') { this.session++; this.set('idle'); }
  }

  dispose(): void { this.session++; this.clear(); this.close(); this.listeners.clear(); }

  private clear(): void { this.parts = []; this.length = 0; this.spoke = false; this.quiet = 0; }
  private close(): void {
    this.stream?.getTracks().forEach((t) => t.stop());
    void this.ctx?.close().catch(() => {});
    this.stream = this.ctx = this.analyser = null;
  }
}
