//! Counts what every model call uses: tokens, cached tokens, cost, spoken characters, audio.
//! Every request to a model goes through `send`, so a caller cannot forget to report (a test
//! below reads the source for requests that go around it). Only names and numbers are kept:
//! no keys and no text.
//!
//! A figure that a provider did not report stays unknown. It is never filled in with 0 or a guess.
//!
//! A [`Call`] is made before the request and counts itself when it is dropped. The count goes to
//! the one `Meter` of the program, which keeps this session in memory and writes the rest to
//! [`PATH`] every few seconds. The console reads it through [`page`].
use crate::llm::{ChatReply, Llm, Msg};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Where the totals are kept between runs.
pub const PATH: &str = "data/usage.json";
/// The names of the jobs that calls are counted under, as the console shows them.
pub const SPEAKING: &str = "Speaking";
pub const THINKING: &str = "Thinking";
pub const SUMMARY: &str = "Summaries";
pub const MOVES: &str = "Making moves";
pub const WARMING: &str = "Warming up";
pub const TURNS: &str = "Turn decisions";
pub const VOICE: &str = "Voice";
pub const SAMPLES: &str = "Voice samples";
pub const HEARING: &str = "Hearing";
pub const SIGN_IN: &str = "Sign-in check";
pub const AGENT: &str = "Agent harness";
/// The job of a call that was given none.
const OTHER: &str = "Other";
/// The host of a model that runs inside this program.
const HERE: &str = "this computer";
/// TypeSafe Jev published input token price (USD per 1M input tokens; output tokens are free).
pub const JEV_USD_PER_1M_INPUT: f64 = 0.042;

const SAVE_EVERY: Duration = Duration::from_secs(5);
const BALANCE_EVERY: Duration = Duration::from_secs(60);
/// "Today" is counted from these, so that it starts at midnight where the reader is.
const SLOT_S: u64 = 1800;
/// The longest day (25 hours, when the clocks go back) and some room.
const KEEP_S: u64 = 27 * 3600;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---------------- the books ----------------

/// A total and the number of calls that reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
struct Sum<T> { n: u64, sum: T }

impl<T: Copy + std::ops::AddAssign + Serialize> Sum<T> {
    fn note(&mut self, v: Option<T>) { if let Some(v) = v { self.n += 1; self.sum += v; } }
    fn add(&mut self, o: &Self) { self.n += o.n; self.sum += o.sum; }
    fn value(&self) -> Value { if self.n == 0 { Value::Null } else { json!(self.sum) } }
}

/// What a number of calls used together.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Totals {
    calls: u64,
    failed: u64,
    cancelled: u64,
    /// Calls for which the provider reported no usage.
    unknown: u64,
    input: Sum<u64>,
    /// Part of `input`.
    cached: Sum<u64>,
    /// The input of the calls that reported `cached`, for the hit rate.
    cached_of: u64,
    cache_write: Sum<u64>,
    output: Sum<u64>,
    /// Part of `output`.
    reasoning: Sum<u64>,
    /// As reported by the provider, in USD.
    cost: Sum<f64>,
    /// From the list price, in USD. Never mixed with `cost`.
    estimate: Sum<f64>,
    /// Characters or seconds sent, for models without tokens.
    amount: f64,
    /// Characters the provider said it bills.
    billed: Sum<u64>,
}

impl Totals {
    fn add(&mut self, o: &Self) {
        self.calls += o.calls;
        self.failed += o.failed;
        self.cancelled += o.cancelled;
        self.unknown += o.unknown;
        self.input.add(&o.input);
        self.cached.add(&o.cached);
        self.cached_of += o.cached_of;
        self.cache_write.add(&o.cache_write);
        self.output.add(&o.output);
        self.reasoning.add(&o.reasoning);
        self.cost.add(&o.cost);
        self.estimate.add(&o.estimate);
        self.amount += o.amount;
        self.billed.add(&o.billed);
    }

    /// The figures for the page. What nobody reported is null, and `reported_by` tells how many
    /// calls each figure comes from.
    fn tokens(&self) -> Value {
        json!({
            "calls": self.calls, "failed": self.failed, "cancelled": self.cancelled, "unknown": self.unknown,
            "input": self.input.value(), "cached": self.cached.value(), "cache_write": self.cache_write.value(),
            "cache_hit_pct": (self.cached_of > 0).then(|| 100.0 * self.cached.sum as f64 / self.cached_of as f64),
            "output": self.output.value(), "reasoning": self.reasoning.value(),
            "cost_usd": self.cost.value(), "estimate_usd": self.estimate.value(),
            "reported_by": {
                "input": self.input.n, "cached": self.cached.n, "cache_write": self.cache_write.n, "output": self.output.n,
                "reasoning": self.reasoning.n, "cost_usd": self.cost.n, "estimate_usd": self.estimate.n,
            },
        })
    }
}

/// Calls with the same key are counted together.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Key {
    host: String,
    model: String,
    job: String,
    /// "tokens", "characters" or "seconds".
    unit: String,
}

/// One line of the saved file.
#[derive(Clone, Serialize, Deserialize)]
struct Row {
    #[serde(flatten)]
    key: Key,
    #[serde(flatten)]
    totals: Totals,
}

/// Totals by key. It is saved as a list, because JSON keys must be text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<Row>", into = "Vec<Row>")]
struct Book(BTreeMap<Key, Totals>);

impl From<Vec<Row>> for Book {
    fn from(rows: Vec<Row>) -> Self {
        let mut book = Self::default();
        for r in rows { book.0.entry(r.key).or_default().add(&r.totals); }
        book
    }
}
impl From<Book> for Vec<Row> {
    fn from(b: Book) -> Self { b.0.into_iter().map(|(key, totals)| Row { key, totals }).collect() }
}

fn is_jev(host: &str, model: &str) -> bool {
    let h = host.split(':').next().unwrap_or(host);
    h == "api.typesafe.ai" || h.ends_with(".typesafe.ai") || model.starts_with("jev-")
}

fn builtin_price(host: &str, model: &str) -> Option<Price> {
    is_jev(host, model).then_some(Price {
        input: JEV_USD_PER_1M_INPUT / 1_000_000.0,
        output: 0.0,
        cached: None,
    })
}

fn jev_summary(totals: &Totals) -> Value {
    let input = totals.input.sum;
    let avg_input = (totals.input.n > 0).then(|| (input as f64 / totals.input.n as f64 * 10.0).round() / 10.0);
    let effective_cost = (totals.cost.n > 0)
        .then_some(totals.cost.sum)
        .or_else(|| (totals.estimate.n > 0).then_some(totals.estimate.sum));
    let cost_per_1k = (totals.calls > 0)
        .then(|| effective_cost.map(|c| c * 1000.0 / totals.calls as f64))
        .flatten();
    json!({
        "calls": totals.calls,
        "failed": totals.failed,
        "cancelled": totals.cancelled,
        "unknown": totals.unknown,
        "input_tokens": totals.input.value(),
        "cached_tokens": totals.cached.value(),
        "output_tokens": totals.output.value(),
        "cost_usd": totals.cost.value(),
        "estimate_usd": totals.estimate.value(),
        "effective_cost_usd": effective_cost,
        "rate_per_1m_input_usd": JEV_USD_PER_1M_INPUT,
        "avg_input_tokens": avg_input,
        "cost_per_1k_calls_usd": cost_per_1k,
    })
}

impl Book {
    fn add(&mut self, o: &Self) {
        for (k, t) in &o.0 { self.0.entry(k.clone()).or_default().add(t); }
    }

    /// The figures for one stretch of time: by model, by job, in total, and apart from those the
    /// models that bill by character or second.
    fn view(&self, since: Option<u64>) -> Value {
        let (mut models, mut jobs, mut total, mut jev) = (
            BTreeMap::<_, Totals>::new(),
            BTreeMap::<_, Totals>::new(),
            Totals::default(),
            Totals::default(),
        );
        let mut speech = vec![];
        for (k, t) in &self.0 {
            if k.unit == "tokens" {
                models.entry((&k.host, &k.model)).or_default().add(t);
                jobs.entry(&k.job).or_default().add(t);
                total.add(t);
                if is_jev(&k.host, &k.model) {
                    jev.add(t);
                }
            } else {
                speech.push(json!({
                    "host": k.host, "model": k.model, "job": k.job, "unit": k.unit, "calls": t.calls, "failed": t.failed,
                    "cancelled": t.cancelled, "amount": t.amount, "billed": t.billed.value(), "billed_by": t.billed.n,
                }));
            }
        }
        let named = |mut v: Value, names: &[(&str, &String)]| {
            for (k, name) in names { v[*k] = json!(name); }
            v
        };
        json!({
            "since": since,
            "models": models.iter().map(|((h, m), t)| named(t.tokens(), &[("host", *h), ("model", *m)])).collect::<Vec<_>>(),
            "jobs": jobs.iter().map(|(j, t)| named(t.tokens(), &[("job", *j)])).collect::<Vec<_>>(),
            "total": total.tokens(),
            "jev": jev_summary(&jev),
            "speech": speech,
        })
    }
}

/// List price in USD per token.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Price { input: f64, output: f64, cached: Option<f64> }

impl Price {
    /// Finds the price of `model` in the answer to GET /models. Supports both flat `pricing`
    /// and OpenScale schema-2.4 modality pricing arrays. `None` when a price is missing.
    fn from_models(list: &Value, model: &str) -> Option<Self> {
        let entry = list["data"].as_array()?.iter().find(|m| m["id"] == model)?;
        let parse_usd = |v: &Value| {
            v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n: &f64| n.is_finite() && *n >= 0.0)
        };
        let pricing = &entry["pricing"];
        if let (Some(input), Some(output)) = (parse_usd(&pricing["prompt"]), parse_usd(&pricing["completion"])) {
            return Some(Self { input, output, cached: parse_usd(&pricing["input_cache_read"]) });
        }
        let find_mod_price = |modalities: &Value, kind: &str| -> Option<f64> {
            let text_mod = modalities.as_array()?.iter().find(|m| m["type"] == "text")?;
            let item = text_mod["pricing"].as_array()?.iter().find(|p| p["type"] == kind)?;
            parse_usd(&item["cost_usd"])
        };
        let input = find_mod_price(&entry["input_modalities"], "prompt")?;
        let cached = find_mod_price(&entry["input_modalities"], "cached_prompt");
        let output = find_mod_price(&entry["output_modalities"], "completion")?;
        Some(Self { input, output, cached })
    }

    /// The cost in USD. `None` when the input is not known, or when output is billed and unknown.
    /// Cached input without a price of its own counts at the full price.
    fn of(&self, f: &Figures) -> Option<f64> {
        let (input, cached) = (f.input?, f.cached.unwrap_or(0));
        let cached = cached.min(input);
        let out_cost = if self.output == 0.0 {
            0.0
        } else {
            f.output? as f64 * self.output
        };
        Some((input - cached) as f64 * self.input + cached as f64 * self.cached.unwrap_or(self.input) + out_cost)
    }
}

/// What is written to the file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// When counting began.
    since: Option<u64>,
    all: Book,
    /// Half-hour slots of the last day, by start time.
    recent: BTreeMap<u64, Book>,
    /// By "host model".
    prices: BTreeMap<String, Price>,
}

impl Saved {
    fn is_empty(&self) -> bool { self.all.0.is_empty() && self.prices.is_empty() }

    fn add(&mut self, o: &Self) {
        self.since = match (self.since, o.since) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
        self.all.add(&o.all);
        for (slot, book) in &o.recent { self.recent.entry(*slot).or_default().add(book); }
        self.prices.extend(o.prices.iter().map(|(k, v)| (k.clone(), *v)));
    }

    /// Counts a call in the grand total and in its half hour.
    fn note(&mut self, key: &Key, t: &Totals, at: u64) {
        self.since.get_or_insert(at);
        self.all.0.entry(key.clone()).or_default().add(t);
        self.recent.entry(at - at % SLOT_S).or_default().0.entry(key.clone()).or_default().add(t);
    }

    /// Everything from `start` (Unix seconds) on. A slot that began before `start` is left out.
    fn since_time(&self, start: u64) -> Book {
        let mut day = Book::default();
        for book in self.recent.range(start..).map(|(_, b)| b) { day.add(book); }
        day
    }
}

// ---------------- the meter ----------------

type Fetch = Arc<dyn Fn() -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// The provider's balance, the way to ask for it, and when that was last done.
#[derive(Default)]
struct Balance { fetch: Option<Fetch>, asked: Option<Instant>, last: Value }

#[derive(Default)]
struct State {
    /// `None` until [`open`]: then nothing is saved.
    path: Option<PathBuf>,
    /// When this session began, in Unix seconds.
    since: u64,
    session: Book,
    /// What the file held when it was last read or written.
    saved: Saved,
    /// Being written now.
    writing: Saved,
    /// Counted since the last write.
    fresh: Saved,
}

/// All counting of this program. There is one, in `METER`.
pub struct Meter {
    state: Mutex<State>,
    /// Held during a save, so that two saves cannot overlap. `state` stays free, so calls go on.
    saving: Mutex<()>,
    balance: Mutex<Balance>,
}

static METER: LazyLock<Meter> = LazyLock::new(Meter::new);

impl Meter {
    fn new() -> Self {
        Self { state: Mutex::new(State { since: now(), ..Default::default() }), saving: Mutex::new(()), balance: Default::default() }
    }

    fn open(&self, path: &Path, earlier: Option<&str>) {
        let saved = match read(path) {
            Ok(saved) => saved.unwrap_or_default(),
            // Counting goes on. Each save tries to read the file again before it writes.
            Err(e) => { eprintln!("Could not read the usage totals: {e:#}"); Saved::default() }
        };
        let mut s = self.state.lock().unwrap();
        s.path = Some(path.into());
        s.saved = saved;
        if let Some((since, book)) = earlier.and_then(|e| serde_json::from_str::<(u64, Book)>(e).ok()) {
            s.since = since;
            s.session.add(&book);
        }
    }

    fn note(&self, key: Key, t: Totals) { self.note_at(key, t, now()); }

    fn note_at(&self, key: Key, mut t: Totals, at: u64) {
        let mut s = self.state.lock().unwrap();
        if t.input.n > 0 {
            let name = price_name(&key.host, &key.model);
            let price = [&s.fresh, &s.writing, &s.saved]
                .into_iter()
                .find_map(|b| b.prices.get(&name))
                .copied()
                .or_else(|| builtin_price(&key.host, &key.model));
            let used = Figures {
                input: Some(t.input.sum), output: (t.output.n > 0).then_some(t.output.sum),
                cached: (t.cached.n > 0).then_some(t.cached.sum), ..Default::default()
            };
            t.estimate.note(price.and_then(|p| p.of(&used)));
        }
        s.session.0.entry(key.clone()).or_default().add(&t);
        s.fresh.note(&key, &t, at);
    }

    /// Keeps a list price, to estimate the cost of calls whose provider reports none.
    fn price(&self, host: &str, model: &str, price: Price) {
        let mut s = self.state.lock().unwrap();
        let name = price_name(host, model);
        if s.saved.prices.get(&name) != Some(&price) { s.fresh.prices.insert(name, price); }
    }

    /// Adds what was counted since the last save to the file. The file is read again first,
    /// so two Nova programs that share a data folder do not undo each other's counts.
    fn save(&self) -> Result<()> {
        let _one = self.saving.lock().unwrap();
        let path = {
            let mut s = self.state.lock().unwrap();
            let Some(path) = s.path.clone() else { return Ok(()) };
            if s.fresh.is_empty() { return Ok(()); }
            s.writing = std::mem::take(&mut s.fresh);
            path
        };
        let written = self.write(&path);
        let mut s = self.state.lock().unwrap();
        let writing = std::mem::take(&mut s.writing);
        match written {
            Ok(saved) => { s.saved = saved; Ok(()) }
            Err(e) => {
                let newer = std::mem::replace(&mut s.fresh, writing);
                s.fresh.add(&newer);
                Err(e)
            }
        }
    }

    /// Reads the file again, adds what is new and writes it, all under a lock file that other Nova
    /// programs respect.
    fn write(&self, path: &Path) -> Result<Saved> {
        if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
        let lock = std::fs::File::create(path.with_extension("lock"))?;
        lock.lock()?;
        let on_disk = read(path)?;
        let mut all = {
            let s = self.state.lock().unwrap();
            // If the file has gone or was damaged since it was read, the copy in memory is still good.
            let mut all = on_disk.unwrap_or_else(|| s.saved.clone());
            all.add(&s.writing);
            all
        };
        let old = now().saturating_sub(KEEP_S);
        all.recent.retain(|slot, _| *slot >= old);
        crate::mumble::write_private(path, &serde_json::to_vec(&all)?)?;
        Ok(all)
    }

    fn view(&self, day_start: u64) -> Value {
        let s = self.state.lock().unwrap();
        let mut all = s.saved.clone();
        all.add(&s.writing);
        all.add(&s.fresh);
        json!({
            "session": s.session.view(Some(s.since)),
            "today": all.since_time(day_start).view(Some(day_start)),
            "all": all.all.view(all.since),
        })
    }

    /// The last known balance. Asks the provider again in the background, at most once a minute
    /// and only when someone looks.
    fn balance(&'static self) -> Value {
        let mut b = self.balance.lock().unwrap();
        if let Some(fetch) = b.fetch.clone().filter(|_| b.asked.is_none_or(|t| t.elapsed() >= BALANCE_EVERY)) {
            b.asked = Some(Instant::now());
            tokio::spawn(async move {
                let got = fetch().await;
                let mut b = self.balance.lock().unwrap();
                match got {
                    Ok(v) => { b.last = v; b.last["at"] = json!(now()); }
                    // The last good figure stays, with its time.
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if msg.contains("does not expose /credits") {
                            b.fetch = None;
                            b.last = json!({"unsupported": true});
                        } else {
                            eprintln!("Could not read the provider's balance: {msg}");
                            if !b.last.is_object() { b.last = json!({}); }
                            b.last["error"] = json!("The provider did not give a balance");
                        }
                    }
                }
            });
        }
        b.last.clone()
    }
}

fn price_name(host: &str, model: &str) -> String { format!("{host} {model}") }

/// None when there is no file yet. A file that cannot be understood is set aside, not overwritten.
fn read(path: &Path) -> Result<Option<Saved>> {
    let raw = match std::fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        raw => raw.with_context(|| format!("reading {}", path.display()))?,
    };
    match serde_json::from_slice(&raw) {
        Ok(saved) => Ok(Some(saved)),
        Err(e) => {
            let aside = path.with_extension(format!("damaged-{}", now()));
            std::fs::rename(path, &aside).with_context(|| format!("setting {} aside", path.display()))?;
            eprintln!("Usage totals were damaged ({e}). Kept as {}, counting again from zero", aside.display());
            Ok(None)
        }
    }
}

/// Saves the last counts when Nova stops.
pub struct Saver(());
impl Drop for Saver { fn drop(&mut self) { save(); } }

/// Keeps totals in `path` from now on. `earlier` is the session handed over by `handover`.
#[must_use]
pub fn open(path: &str, earlier: Option<String>) -> Saver {
    METER.open(Path::new(path), earlier.as_deref());
    let saver = std::thread::Builder::new().name("usage".into()).spawn(|| loop {
        std::thread::sleep(SAVE_EVERY);
        save();
    });
    if let Err(e) = saver { eprintln!("Usage is saved only when Nova stops: {e}"); }
    Saver(())
}

/// Saves now. A failure is printed once, not every five seconds.
pub fn save() {
    static FAILING: AtomicBool = AtomicBool::new(false);
    let saved = METER.save();
    let failed_before = FAILING.swap(saved.is_err(), Ordering::Relaxed);
    if let Err(e) = saved && !failed_before { eprintln!("Could not save the usage totals, trying again every few seconds: {e:#}"); }
}

/// This session's counts, for a restart that carries the session on.
pub fn handover() -> String {
    let s = METER.state.lock().unwrap();
    serde_json::to_string(&(s.since, &s.session)).unwrap_or_default()
}

/// GET /usage?day_start=SECONDS, the reader's midnight as Unix time (default: midnight UTC).
pub async fn page(axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> axum::Json<Value> {
    let day_start = q.get("day_start").and_then(|v| v.parse().ok()).unwrap_or_else(|| now() / 86400 * 86400);
    let mut v = METER.view(day_start);
    v["balance"] = METER.balance();
    axum::Json(v)
}

/// Sets how the provider's balance is asked for. It is only asked when someone opens the page.
pub fn watch_balance(fetch: impl Fn() -> BoxFuture<'static, Result<Value>> + Send + Sync + 'static) {
    METER.balance.lock().unwrap().fetch = Some(Arc::new(fetch));
}

/// Takes the list price of `model` from a GET /models answer, if it has one.
pub fn learn_price(base_url: &str, model: &str, list: &Value) {
    if let Some(price) = Price::from_models(list, model) { METER.price(&host_of(base_url), model, price); }
}

// ---------------- what a call reported ----------------

/// The figures of one call. `None` is "not reported".
#[derive(Debug, Clone, Default, PartialEq)]
struct Figures {
    input: Option<u64>,
    cached: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cost: Option<f64>,
}

impl Figures {
    /// Reads the `usage` object of an answer, in the forms that OpenAI-compatible, Responses
    /// style and Anthropic style providers use. None when it holds no figures.
    fn read(u: &Value) -> Option<Self> {
        let n = |v: &Value| v.as_u64();
        let first = |names: &[&Value]| names.iter().find_map(|v| n(v));
        let (ind, outd) = (
            if u["prompt_tokens_details"].is_object() { &u["prompt_tokens_details"] } else { &u["input_tokens_details"] },
            if u["completion_tokens_details"].is_object() { &u["completion_tokens_details"] } else { &u["output_tokens_details"] },
        );
        let cached = first(&[&ind["cached_tokens"], &u["prompt_cache_hit_tokens"], &u["cache_read_input_tokens"]]);
        let cache_write = first(&[&ind["created_cache_tokens"], &ind["cache_write_tokens"], &u["cache_creation_input_tokens"]]);
        let mut input = first(&[&u["prompt_tokens"], &u["input_tokens"]]);
        // Anthropic counts cached input beside input_tokens. Everyone else counts it inside.
        let beside = u["prompt_tokens"].is_null() && !ind.is_object()
            && (!u["cache_read_input_tokens"].is_null() || !u["cache_creation_input_tokens"].is_null());
        if beside { input = input.map(|i| i + cached.unwrap_or(0) + cache_write.unwrap_or(0)); }
        let output = first(&[&u["completion_tokens"], &u["output_tokens"]]);
        // Some servers send a usage object of zeros with every piece of a stream. No call uses nothing.
        if input.unwrap_or(0) == 0 && output.unwrap_or(0) == 0 { return None; }
        Some(Self {
            input, cached, cache_write, output, reasoning: n(&outd["reasoning_tokens"]),
            cost: u["cost"].as_f64().or_else(|| u["cost_usd"].as_f64()).filter(|c| c.is_finite() && *c >= 0.0),
        })
    }
}

/// How a call ended. `NotRun` calls are not counted at all.
#[derive(Clone, Copy, PartialEq)]
enum End { Cancelled, Failed, Done, NotRun }

/// One call to a model. It is counted when dropped, so a call that is cut off counts too.
#[must_use]
pub struct Call {
    meter: &'static Meter,
    key: Key,
    /// Characters or seconds sent. 0 for a model that counts tokens.
    amount: f64,
    figures: Option<Figures>,
    billed: Option<u64>,
    end: End,
}

tokio::task_local! { static JOB: &'static str; }

/// Runs `f` with its model calls counted under `job`.
pub async fn as_job<F: Future>(job: &'static str, f: F) -> F::Output { JOB.scope(job, f).await }

/// The job that model calls made here are counted under.
pub fn job_now() -> &'static str { JOB.try_with(|j| *j).unwrap_or(OTHER) }

/// Host and port only: an address can hold a password or a key.
fn host_of(url: &str) -> String {
    let Ok(u) = reqwest::Url::parse(url.trim()) else { return "unknown".into() };
    let host = u.host_str().unwrap_or("unknown");
    u.port().map_or_else(|| host.to_string(), |p| format!("{host}:{p}"))
}

impl Call {
    fn new(host: String, model: &str, unit: &str, amount: f64) -> Self {
        let job = job_now();
        Self {
            meter: &METER, amount, figures: None, billed: None, end: End::Cancelled,
            key: Key { host, model: model.into(), job: job.into(), unit: unit.into() },
        }
    }

    /// A language model behind a web address.
    pub fn tokens(base_url: &str, model: &str) -> Self { Self::new(host_of(base_url), model, "tokens", 0.0) }

    /// A voice model that bills by character.
    pub fn characters(url: &str, model: &str, text: &str) -> Self {
        Self::new(host_of(url), model, "characters", text.chars().count() as f64)
    }

    /// For callers that always do the same job. Others get theirs from `as_job` or `tagged`.
    pub fn job(mut self, job: &str) -> Self { self.key.job = job.into(); self }

    /// Counts sound given to a speech model on this computer.
    pub fn heard(model_path: &str, seconds: f64, ok: bool) {
        let model = Path::new(model_path).file_stem().map_or(model_path.into(), |s| s.to_string_lossy());
        let mut call = Self::new(HERE.into(), &model, "seconds", seconds).job(HEARING);
        call.end = if ok { End::Done } else { End::Failed };
    }

    /// Takes the figures from an answer, or from one event of a stream.
    fn read(&mut self, answer: &[u8]) {
        if self.key.unit != "tokens" { return; }
        let Ok(v) = serde_json::from_slice::<Value>(answer) else { return };
        // A stream can report a running total: the last one stands.
        if let Some(f) = Figures::read(&v["usage"]) { self.figures = Some(f); }
    }

    /// The answer came to its end.
    fn done(&mut self) { if self.end == End::Cancelled { self.end = End::Done; } }
}

impl Drop for Call {
    fn drop(&mut self) {
        if self.end == End::NotRun { return; }
        let mut t = Totals {
            calls: 1, failed: (self.end == End::Failed) as u64, cancelled: (self.end == End::Cancelled) as u64,
            unknown: (self.key.unit == "tokens" && self.figures.is_none()) as u64,
            amount: self.amount, ..Default::default()
        };
        t.billed.note(self.billed);
        if let Some(f) = &self.figures {
            t.input.note(f.input);
            t.cached.note(f.cached);
            if f.cached.is_some() { t.cached_of = f.input.unwrap_or(0); }
            t.cache_write.note(f.cache_write);
            t.output.note(f.output);
            t.reasoning.note(f.reasoning);
            t.cost.note(f.cost);
        }
        self.meter.note(self.key.clone(), t);
    }
}

/// Counts a model that runs as a program and reports no usage.
pub async fn program<T>(name: &str, model: &str, run: impl Future<Output = Result<T>>) -> Result<T> {
    let mut call = Call::new(name.into(), model, "tokens", 0.0);
    let r = run.await;
    call.end = if r.is_ok() { End::Done } else { End::Failed };
    r
}

/// Sends a request to a model and counts it.
pub async fn send(mut call: Call, req: reqwest::RequestBuilder) -> reqwest::Result<Reply> {
    match req.send().await {
        Ok(resp) => {
            if !resp.status().is_success() {
                call.end = End::Failed;
                call.amount = 0.0;
            } else if call.key.unit == "characters" {
                // ElevenLabs documents both names.
                call.billed = ["character-cost", "x-character-count"].iter()
                    .find_map(|h| resp.headers().get(*h)?.to_str().ok()?.trim().parse().ok());
            }
            Ok(Reply { resp, call, line: vec![] })
        }
        Err(e) => {
            call.end = End::Failed;
            if e.is_connect() { call.amount = 0.0; }
            Err(e)
        }
    }
}

/// Sends a request that runs no model and costs nothing, such as a list of models.
pub async fn send_free(req: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> { req.send().await }

/// A model's answer. Reading it to the end completes the count.
pub struct Reply { resp: reqwest::Response, call: Call, line: Vec<u8> }

impl Reply {
    /// The HTTP status. An error status is counted as a failed call already.
    pub fn status(&self) -> reqwest::StatusCode { self.resp.status() }

    /// The server turned the request away before any model ran, and it will be sent again.
    pub fn not_run(mut self) { self.call.end = End::NotRun; }

    /// The whole answer. This completes the count.
    pub async fn bytes(self) -> reqwest::Result<Vec<u8>> {
        let Self { resp, mut call, .. } = self;
        match resp.bytes().await {
            Ok(b) => { call.done(); call.read(&b); Ok(b.into()) }
            Err(e) => { call.end = End::Failed; Err(e) }
        }
    }

    /// The whole answer, read as JSON. An answer that is not JSON still counts as a call that ran.
    pub async fn json<T: serde::de::DeserializeOwned>(self) -> Result<T> { Ok(serde_json::from_slice(&self.bytes().await?)?) }

    /// The whole answer as text. Broken UTF-8 is replaced, not refused.
    pub async fn text(self) -> reqwest::Result<String> { Ok(String::from_utf8_lossy(&self.bytes().await?).into_owned()) }

    /// The next piece of a stream.
    pub async fn chunk(&mut self) -> reqwest::Result<Option<impl std::ops::Deref<Target = [u8]> + use<>>> {
        let got = self.resp.chunk().await;
        match &got {
            Ok(Some(b)) if self.call.key.unit == "tokens" => self.watch(b),
            Ok(Some(_)) => {}
            Ok(None) => { self.watch(b"\n"); self.call.done(); }
            Err(_) => self.call.end = End::Failed,
        }
        got
    }

    /// Looks for the figures in a stream while it passes by. Lines can be cut anywhere.
    fn watch(&mut self, piece: &[u8]) {
        for part in piece.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if part.last() != Some(&b'\n') { return; }
            let line = std::mem::take(&mut self.line);
            let Some(data) = line.trim_ascii().strip_prefix(b"data:").map(|d| d.trim_ascii()) else { continue };
            if data == b"[DONE]" { self.call.done(); }
            else if data.windows(7).any(|w| w == b"\"usage\"") { self.call.read(data); }
        }
    }
}

/// `llm`, with its calls counted under `job`.
pub fn tagged(llm: Arc<dyn Llm>, job: &'static str) -> Arc<dyn Llm> { Arc::new(Tagged { llm, job }) }

/// Every method of `Llm` must be passed on here, also those with a default.
struct Tagged { llm: Arc<dyn Llm>, job: &'static str }

impl Llm for Tagged {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(as_job(self.job, self.llm.chat(messages, json)))
    }
    fn chat_stream(&self, messages: Vec<Msg>, json: bool, on_delta: Box<dyn FnMut(&str) + Send>) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(as_job(self.job, self.llm.chat_stream(messages, json, on_delta)))
    }
    fn sees(&self) -> BoxFuture<'_, Result<(), String>> { self.llm.sees() }
    fn idle(&self) -> Option<Duration> { self.llm.idle() }
    fn warm(&self, messages: Vec<Msg>) -> BoxFuture<'_, Result<()>> { Box::pin(as_job(WARMING, self.llm.warm(messages))) }
}

#[cfg(test)]
#[path = "usage/tests.rs"]
mod tests;
