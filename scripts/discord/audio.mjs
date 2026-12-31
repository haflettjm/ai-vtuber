// Discord voice is 48 kHz, signed 16-bit little-endian stereo, in 20 ms frames.
export const FRAME = 960 * 2 * 2;

export class Mixer {
  constructor() { this.sources = new Map(); }
  push(id, data) {
    const prior = this.sources.get(id) ?? Buffer.alloc(0);
    const joined = Buffer.concat([prior, data]);
    // Bound latency when a speaker's network stream bursts.
    this.sources.set(id, joined.subarray(Math.max(0, joined.length - FRAME * 10)));
  }
  remove(id) { this.sources.delete(id); }
  frame() {
    const sum = new Int32Array(FRAME / 2);
    for (const [id, pcm] of this.sources) {
      const n = Math.min(FRAME, pcm.length) & ~1;
      for (let i = 0; i < n; i += 2) sum[i / 2] += pcm.readInt16LE(i);
      if (n === pcm.length) this.sources.delete(id);
      else this.sources.set(id, pcm.subarray(n));
    }
    const out = Buffer.alloc(FRAME);
    for (let i = 0; i < sum.length; i++) out.writeInt16LE(Math.max(-32768, Math.min(32767, sum[i])), i * 2);
    return out;
  }
}

export class Gate {
  constructor(threshold = 16, hangover = 15) {
    this.threshold = threshold; this.hangover = hangover; this.remaining = 0; this.pre = [];
  }
  feed(frame) {
    let loud = false;
    for (let i = 0; i + 1 < frame.length; i += 2) {
      if (Math.abs(frame.readInt16LE(i)) >= this.threshold) { loud = true; break; }
    }
    if (loud) {
      this.remaining = this.hangover;
      const out = Buffer.concat([...this.pre, frame]); this.pre = []; return out;
    }
    if (this.remaining > 0) { this.remaining--; return frame; }
    this.pre.push(frame);
    if (this.pre.length > 3) this.pre.shift();
    return null;
  }
}
