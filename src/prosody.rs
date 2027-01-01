//! Pure-std 16 kHz mono acoustic prosody extractor.

const SAMPLE_RATE: f32 = 16_000.0;
const FRAME_LEN: usize = 512;
const MIN_DB: f32 = -96.0;
const PAUSE_DB: f32 = -45.0;
const MIN_LAG: usize = 36; // ~444 Hz ceiling
const MAX_LAG: usize = 213; // ~75 Hz floor
const VOICING_THRESHOLD: f32 = 0.6;

/// How a clip was spoken, apart from the words.
#[derive(Debug, Clone, PartialEq)]
pub struct ProsodyStats {
    /// Loudness in dBFS, from -96 to 0.
    pub rms_db: f32,
    /// Middle pitch in hertz, 75 to 450. None without a clear voice.
    pub f0_hz: Option<f32>,
    /// Distance between low and high pitch, in semitones.
    pub pitch_span_st: f32,
    /// Share of quiet frames, 0 to 1.
    pub pause_ratio: f32,
    /// Words per minute, counted over the whole clip.
    pub wpm: f32,
    /// "quiet", "normal" or "loud".
    pub energy_label: &'static str,
    /// "flat", "normal" or "expressive".
    pub pitch_label: &'static str,
    /// "slow", "normal" or "fast".
    pub rate_label: &'static str,
}

impl ProsodyStats {
    /// The same as a short tag for a prompt.
    pub fn header_tag(&self) -> String {
        format!(
            "<user_tone energy={} pitch={} rate={}/>",
            self.energy_label, self.pitch_label, self.rate_label
        )
    }
}

/// Measures a clip of 16 kHz mono audio. `word_count` comes from the transcript.
pub fn analyze(samples_16k: &[f32], word_count: usize) -> ProsodyStats {
    let rms_db = frame_rms_db(samples_16k);
    let wpm = compute_wpm(samples_16k.len(), word_count);
    let (pause_ratio, mut voiced_f0) = analyze_frames(samples_16k);

    voiced_f0.sort_by(f32::total_cmp);
    let f0_hz = median_sorted(&voiced_f0);
    let pitch_span_st = pitch_span_semitones(&voiced_f0);

    ProsodyStats {
        rms_db,
        f0_hz,
        pitch_span_st,
        pause_ratio,
        wpm,
        energy_label: classify_energy(rms_db),
        pitch_label: classify_pitch(pitch_span_st),
        rate_label: classify_rate(wpm),
    }
}

fn analyze_frames(samples: &[f32]) -> (f32, Vec<f32>) {
    let frames = samples.chunks_exact(FRAME_LEN);
    let total = frames.len();
    if total == 0 {
        return (0.0, Vec::new());
    }

    let mut paused = 0usize;
    let mut voiced_f0 = Vec::new();
    for frame in frames {
        if frame_rms_db(frame) < PAUSE_DB {
            paused += 1;
            continue;
        }
        if let Some(f0) = estimate_frame_f0(frame) {
            voiced_f0.push(f0);
        }
    }
    (paused as f32 / total as f32, voiced_f0)
}

fn frame_rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return MIN_DB;
    }
    let mean_sq = samples.iter().map(|&s| s * s).sum::<f32>() / samples.len() as f32;
    let rms = mean_sq.sqrt();
    if rms <= 0.0 || !rms.is_finite() {
        return MIN_DB;
    }
    (20.0 * rms.log10()).max(MIN_DB)
}

// Pitch from the delay at which the sound repeats itself.
fn estimate_frame_f0(frame: &[f32]) -> Option<f32> {
    if frame.len() <= MAX_LAG {
        return None;
    }
    let mean = frame.iter().sum::<f32>() / frame.len() as f32;
    let centered: Vec<f32> = frame.iter().map(|&s| s - mean).collect();

    let mut corr = [0.0f32; MAX_LAG + 2];
    let mut max_r = 0.0f32;
    for lag in (MIN_LAG - 1)..=(MAX_LAG + 1) {
        let r = normalized_autocorr(&centered, lag);
        corr[lag] = r;
        if (MIN_LAG..=MAX_LAG).contains(&lag) && r > max_r {
            max_r = r;
        }
    }
    if max_r < VOICING_THRESHOLD {
        return None;
    }

    let peak_lag = first_strong_peak(&corr, max_r)?;
    let refined = parabolic_peak(&corr, peak_lag);
    let f0 = SAMPLE_RATE / refined;
    (75.0..=450.0).contains(&f0).then_some(f0)
}

fn normalized_autocorr(x: &[f32], lag: usize) -> f32 {
    let n = x.len() - lag;
    let (mut num, mut e1, mut e2) = (0.0f32, 0.0f32, 0.0f32);
    for i in 0..n {
        let a = x[i];
        let b = x[i + lag];
        num += a * b;
        e1 += a * a;
        e2 += b * b;
    }
    let denom = (e1 * e2).sqrt();
    if denom <= 0.0 { 0.0 } else { num / denom }
}

fn first_strong_peak(corr: &[f32], max_r: f32) -> Option<usize> {
    let gate = (max_r * 0.85).max(VOICING_THRESHOLD);
    for lag in MIN_LAG..=MAX_LAG {
        let r = corr[lag];
        if r >= gate && r >= corr[lag - 1] && r >= corr[lag + 1] {
            return Some(lag);
        }
    }
    None
}

fn parabolic_peak(corr: &[f32], lag: usize) -> f32 {
    let denom = 2.0 * (corr[lag - 1] - 2.0 * corr[lag] + corr[lag + 1]);
    if denom.abs() < 1e-6 {
        return lag as f32;
    }
    let shift = (corr[lag - 1] - corr[lag + 1]) / denom;
    lag as f32 + shift.clamp(-0.5, 0.5)
}

fn median_sorted(sorted: &[f32]) -> Option<f32> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        Some(0.5 * (sorted[n / 2 - 1] + sorted[n / 2]))
    }
}

fn pitch_span_semitones(sorted: &[f32]) -> f32 {
    if sorted.len() < 2 {
        return 0.0;
    }
    let p10 = percentile_sorted(sorted, 0.10);
    let p90 = percentile_sorted(sorted, 0.90);
    if p10 <= 0.0 || p90 <= p10 {
        return 0.0;
    }
    12.0 * (p90 / p10).log2()
}

fn percentile_sorted(sorted: &[f32], p: f32) -> f32 {
    let pos = p * (sorted.len() - 1) as f32;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn compute_wpm(sample_count: usize, word_count: usize) -> f32 {
    if sample_count == 0 {
        return 0.0;
    }
    let duration_s = sample_count as f32 / SAMPLE_RATE;
    (word_count as f32 * 60.0) / duration_s
}

fn classify_energy(rms_db: f32) -> &'static str {
    if rms_db < -28.0 {
        "quiet"
    } else if rms_db > -14.0 {
        "loud"
    } else {
        "normal"
    }
}

fn classify_pitch(span_st: f32) -> &'static str {
    if span_st < 2.0 {
        "flat"
    } else if span_st > 5.5 {
        "expressive"
    } else {
        "normal"
    }
}

fn classify_rate(wpm: f32) -> &'static str {
    if wpm < 110.0 {
        "slow"
    } else if wpm > 170.0 {
        "fast"
    } else {
        "normal"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine_wave(freq_hz: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (TAU * freq_hz * i as f32 / SAMPLE_RATE).sin())
            .collect()
    }

    #[test]
    fn silence_clamps_db_and_reports_unvoiced() {
        let stats = analyze(&vec![0.0; 16_000], 0);
        assert_eq!(stats.rms_db, -96.0);
        assert_eq!(stats.f0_hz, None);
        assert_eq!(stats.pitch_span_st, 0.0);
        assert_eq!(stats.pause_ratio, 1.0);
        assert_eq!(stats.wpm, 0.0);
        assert_eq!(stats.energy_label, "quiet");
    }

    #[test]
    fn quiet_vs_loud_sine_wave_energy() {
        let quiet = analyze(&sine_wave(200.0, 0.02, 16_000), 2);
        let loud = analyze(&sine_wave(200.0, 0.5, 16_000), 2);
        assert!(quiet.rms_db < -28.0);
        assert!(loud.rms_db > -14.0);
        assert_eq!(quiet.energy_label, "quiet");
        assert_eq!(loud.energy_label, "loud");
    }

    #[test]
    fn detects_120hz_vs_240hz_f0() {
        let s120 = analyze(&sine_wave(120.0, 0.25, 16_000), 3);
        let s240 = analyze(&sine_wave(240.0, 0.25, 16_000), 3);
        let f120 = s120.f0_hz.expect("120 Hz should be voiced");
        let f240 = s240.f0_hz.expect("240 Hz should be voiced");
        assert!((f120 - 120.0).abs() < 2.0, "got {f120}");
        assert!((f240 - 240.0).abs() < 2.0, "got {f240}");
    }

    #[test]
    fn pause_ratio_on_half_silent_signal() {
        let mut samples = sine_wave(180.0, 0.2, 8_000);
        samples.extend(std::iter::repeat_n(0.0, 8_000));
        let stats = analyze(&samples, 2);
        assert!(
            (stats.pause_ratio - 0.5).abs() < 0.05,
            "pause_ratio was {}",
            stats.pause_ratio
        );
    }

    #[test]
    fn header_tag_formats_all_labels() {
        let stats = ProsodyStats {
            rms_db: -10.0,
            f0_hz: Some(210.0),
            pitch_span_st: 6.0,
            pause_ratio: 0.1,
            wpm: 185.0,
            energy_label: "loud",
            pitch_label: "expressive",
            rate_label: "fast",
        };
        assert_eq!(
            stats.header_tag(),
            "<user_tone energy=loud pitch=expressive rate=fast/>"
        );
    }
}
