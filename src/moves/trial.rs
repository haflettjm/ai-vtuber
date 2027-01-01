//! Moves that are only tried out: made with other instructions and measured on an open
//! stage, with the animator and the avatar that she has there. Nobody sees them.

use super::*;
use tokio::sync::oneshot;

/// Measurements by name, see `check_score`.
pub(crate) type Score = BTreeMap<String, f64>;

/// How long a stage may take to animate and measure a move.
const TIME: Duration = Duration::from_secs(20);
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Who waits for which trial.
static WAITING: Mutex<BTreeMap<u64, oneshot::Sender<Score>>> = Mutex::new(BTreeMap::new());

/// Forgets the job also when the run ends in the middle.
struct Waits(u64);
impl Drop for Waits { fn drop(&mut self) { WAITING.lock().unwrap().remove(&self.0); } }

/// Lets a stage animate the poses and gives back its measurements.
pub(crate) async fn measure(spec: &Value) -> Result<Score, String> {
    if !crate::stage::watched() { return Err(NO_STAGE.into()); }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    WAITING.lock().unwrap().insert(id, tx);
    let _gone = Waits(id);
    crate::stage::send(json!({ "t": "build", "id": id, "spec": spec, "trial": true }));
    match tokio::time::timeout(TIME, rx).await {
        Ok(Ok(score)) if !score.is_empty() => Ok(score),
        Ok(_) => Err("her stage sent no measurements. Reload it".into()),
        Err(_) => Err("her stage did not answer. Is it open in a visible window?".into()),
    }
}

/// The error of [`measure`] when nothing can be measured now. Callers compare it to know that.
pub(crate) const NO_STAGE: &str = "her stage is not open";

/// False when nobody waits for it: another stage was faster, or the run is over.
pub(crate) fn answer(id: u64, file: &[u8]) -> Result<bool, String> {
    let score = check_score(&check_file(file)?["score"]);
    Ok(WAITING.lock().unwrap().remove(&id).is_some_and(|w| w.send(score).is_ok()))
}

/// Asks for the poses of a move with these instructions, as `think` does while she talks. An
/// unusable answer gets one more chance.
pub(crate) async fn poses(llm: &dyn Llm, system: String, about: &str) -> anyhow::Result<Value> {
    let mut messages = vec![Msg::system(system), Msg::user(format!("Create this move: {about}\nIt goes with a line she is saying now: 3 to 6 seconds.\n"))];
    for last in [false, true] {
        let answer = llm.chat(messages.clone(), false).await?;
        match read_poses(&answer.text, None) {
            Ok(spec) => return Ok(spec),
            Err(e) if last => anyhow::bail!("the model wrote a move that cannot be used: {e}"),
            Err(e) => {
                messages.push(Msg::assistant(answer.text.chars().take(6000).collect::<String>()));
                messages.push(Msg::user(format!("That cannot be used: {e}. Send the whole corrected answer and nothing else.")));
            }
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_open_stage_measures_and_only_the_first_answer_counts() {
        let spec = read_poses("3 happy easy\n1 lh waist", None).unwrap();
        assert_eq!(measure(&spec).await, Err(NO_STAGE.into()));
        let mut stage = crate::stage::listen();
        let job = async {
            let v: Value = serde_json::from_str(&stage.recv().await.unwrap()).unwrap();
            assert_eq!((v["t"].as_str(), v["trial"].as_bool(), &v["spec"]), (Some("build"), Some(true), &spec));
            let id = v["id"].as_u64().unwrap();
            let file = tests_file(json!({ "score": { "jolt": 3.5 } }));
            assert!(answer(id, b"junk").is_err() && answer(id + 1, &file) == Ok(false));
            assert_eq!((answer(id, &file), answer(id, &file)), (Ok(true), Ok(false)));
        };
        assert_eq!(tokio::join!(measure(&spec), job).0.unwrap()["jolt"], 3.5);
        assert!(WAITING.lock().unwrap().is_empty());
    }

    fn tests_file(extras: Value) -> Vec<u8> { super::super::tests::vrma_with(extras) }
}
