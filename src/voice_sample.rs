//! Short voice samples for the web console. Audio goes back to the browser that asked and
//! never to Nova's own output, so voices can be compared without speaking into a call.

use crate::voice::{TtsEngine, VOICE_PRESETS};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

/// The only sentence a sample can say, so the endpoint cannot be used to spend on other text.
pub const SAMPLE_TEXT: &str = "Hey, good to see you. This is how I sound when we talk.";

/// A short recording of a voice, ready for the browser.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSample {
    /// Type of the audio, such as "audio/mpeg".
    pub mime: &'static str,
    /// The whole file.
    pub audio: Vec<u8>,
}

/// The voice id of a preset, by key or id. Any other voice is refused.
pub fn preset_voice_id(input: &str) -> Option<&'static str> {
    let t = input.trim();
    VOICE_PRESETS.iter().find(|p| p.key.eq_ignore_ascii_case(t) || p.voice_id == t).map(|p| p.voice_id)
}

/// One sample per voice, kept until Nova restarts.
#[derive(Clone, Default)]
pub struct VoiceSamples(Arc<Mutex<HashMap<&'static str, VoiceSample>>>);

impl VoiceSamples {
    /// The lock is held while a sample is made, so clicking twice pays once. The work runs in
    /// its own task, so closing the page does not throw away a sample already paid for.
    pub async fn get(&self, tts: Arc<dyn TtsEngine>, voice_id: &'static str) -> Result<VoiceSample> {
        let samples = self.0.clone();
        tokio::spawn(async move {
            let mut samples = samples.lock().await;
            if let Some(sample) = samples.get(voice_id) {
                return Ok(sample.clone());
            }
            let sample = tts.sample(voice_id, SAMPLE_TEXT).await?;
            samples.insert(voice_id, sample.clone());
            Ok(sample)
        })
        .await
        .map_err(|e| anyhow!("voice sample stopped: {e}"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::FakeTts;
    use std::time::Duration;

    #[test]
    fn only_presets_can_be_sampled() {
        assert_eq!(preset_voice_id(" Emma "), Some(VOICE_PRESETS.iter().find(|p| p.key == "emma").unwrap().voice_id));
        assert_eq!(preset_voice_id(VOICE_PRESETS[0].voice_id), Some(VOICE_PRESETS[0].voice_id));
        // Valid for the voice picker, but not a preset.
        assert_eq!(preset_voice_id("FGY2WhTYpPnrIDTdsKH5"), None);
        assert_eq!(preset_voice_id(""), None);
    }

    #[tokio::test]
    async fn each_voice_is_made_once_and_never_played() {
        let tts = Arc::new(FakeTts::new(Duration::from_millis(1)));
        let samples = VoiceSamples::default();
        let (a, b) = (VOICE_PRESETS[0].voice_id, VOICE_PRESETS[1].voice_id);
        let (one, two) = tokio::join!(samples.get(tts.clone(), a), samples.get(tts.clone(), a));
        assert_eq!(one.unwrap(), two.unwrap());
        samples.get(tts.clone(), b).await.unwrap();
        samples.get(tts.clone(), a).await.unwrap();
        assert_eq!(tts.samples.lock().unwrap().as_slice(), [(a.to_string(), SAMPLE_TEXT.to_string()), (b.to_string(), SAMPLE_TEXT.to_string())]);
        assert!(tts.logged().is_empty(), "a sample must not be spoken");
    }
}
