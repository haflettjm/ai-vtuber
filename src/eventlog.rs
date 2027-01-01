//! Writes every event to a JSONL file so sessions can be replayed and debugged.

use crate::events::{Event, SESSION_END};
use anyhow::Result;
use std::path::Path;
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast::{error::RecvError, Receiver};

/// Writes events until a `session_end` event has been written (or the bus closes).
pub async fn run(path: &Path, mut rx: Receiver<Event>) -> Result<()> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut f = tokio::fs::OpenOptions::new().create(true).append(true).open(path).await?;
    loop {
        match rx.recv().await {
            Ok(e) => {
                let mut line = serde_json::to_string(&e)?;
                line.push('\n');
                f.write_all(line.as_bytes()).await?;
                f.flush().await?;
                if e.kind == SESSION_END {
                    break;
                }
            }
            Err(RecvError::Lagged(n)) => {
                let warn = format!("{{\"type\":\"log_lagged\",\"data\":{{\"missed\":{n}}}}}\n");
                f.write_all(warn.as_bytes()).await?;
            }
            Err(RecvError::Closed) => break,
        }
    }
    Ok(())
}

/// Reads a log back. One line that is not an event makes the whole call fail.
pub fn read(path: &Path) -> Result<Vec<Event>> {
    let text = std::fs::read_to_string(path)?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Bus, FINAL_TEXT, VOICE_END, VOICE_START};
    use serde_json::json;

    #[tokio::test]
    async fn log_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let bus = Bus::new();
        let task = tokio::spawn({
            let (p, rx) = (path.clone(), bus.subscribe());
            async move { run(&p, rx).await }
        });
        let sent = vec![
            Event::new(VOICE_START, json!({"utterance_id": 1})),
            Event::new(VOICE_END, json!({"utterance_id": 1, "duration_s": 1.5})),
            Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "hello"})),
            Event::new(SESSION_END, json!({})),
        ];
        for e in &sent {
            bus.publish(e.clone());
        }
        task.await.unwrap().unwrap();
        assert_eq!(read(&path).unwrap(), sent);
    }
}
