// Adapt Nova's live event stream for the studio views. This module intentionally
// does not touch the DOM or attempt to reconstruct history before subscription.
const SOURCE_FILTERS = new Set(["all", "mic", "typed", "mumble", "discord", "chat", "unknown", "nova", "system"]);

function limitOr(value, fallback) {
  return Number.isSafeInteger(value) && value > 0 ? value : fallback;
}

function numberOrNull(value) {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function timingFields(data, fields) {
  const result = {};
  for (const field of fields) {
    const value = numberOrNull(data[field]);
    if (value !== null) result[field] = value;
  }
  return result;
}

function inputSource(speaker) {
  switch (speaker?.channel) {
    case "mic": return "mic";
    case "mumble": return "mumble";
    case "discord": return "discord";
    case "typed": return "typed";
    case "stream_chat": return "chat";
    default: return "unknown";
  }
}

function messageFrom(event, data) {
  const common = { eventType: event.type, wall: numberOrNull(event.wall), t: numberOrNull(event.t) };
  switch (event.type) {
    case "final_text": {
      if (typeof data.text !== "string" || !data.text) return null;
      const speaker = data.speaker && typeof data.speaker === "object" ? data.speaker : {};
      return { ...common, role: "user", source: inputSource(speaker),
        author: typeof speaker.name === "string" && speaker.name ? speaker.name : null,
        text: data.text, timings: timingFields(data, ["asr_s", "wait_s", "audio_s", "rtf"]) };
    }
    case "typed_text":
      return typeof data.text === "string" && data.text ?
        { ...common, role: "user", source: "typed", author: null, text: data.text, timings: {} } : null;
    case "chat_message":
      return typeof data.text === "string" && data.text ?
        { ...common, role: "user", source: "chat", author: typeof data.author === "string" ? data.author : null,
          platform: typeof data.platform === "string" ? data.platform : null, text: data.text, timings: {} } : null;
    case "reply": {
      const lines = Array.isArray(data.lines) ? data.lines.filter(line => typeof line?.text === "string").map(line => line.text) : [];
      const text = lines.length ? lines.join("\n") : (typeof data.text === "string" ? data.text : "");
      if (!text) return null;
      return { ...common, role: "assistant", source: "nova", author: "Nova", text,
        proactive: data.proactive === true, timings: timingFields(data.timings || {}, ["speaker_s", "total_s"]) };
    }
    case "error":
    case "llm_error": {
      const message = event.type === "error" ? data.message : data.error;
      if (typeof message !== "string" || !message) return null;
      return { ...common, role: "system", source: "system", author: null, text: message,
        stage: typeof (data.where ?? data.stage) === "string" ? (data.where ?? data.stage) : null, timings: {} };
    }
    default: return null;
  }
}

function logFrom(event, data) {
  const fields = {
    perf: ["frames", "vad_us_avg", "vad_us_max", "backlog_ms_max"],
    final_text: ["audio_s", "asr_s", "wait_s", "rtf"],
    operator_decision: ["latency_ms"],
    speech_end: ["ttfa_ms", "playback_s"],
  };
  let metrics = {};
  if (event.type === "avatar_telemetry") {
    const sample = data.sample && typeof data.sample === "object" && !Array.isArray(data.sample) ? data.sample : {};
    metrics = timingFields(sample, [
      "fps", "dt_avg_ms", "dt_max_ms", "hitches", "vrma_weight", "head_span_deg",
      "torso_span_deg", "arms_span_deg", "fingers_span_deg", "hips_legs_span_deg",
      "hips_shift_cm", "max_step_deg", "peak_vel_deg_s", "snap_count", "min_hand_mouth_cm",
      "face_occluded_frames", "jaw_open_max", "visemes_ok", "visemes_dropped_stale",
      "visemes_dropped_not_speaking",
    ]);
  } else if (event.type === "reply") metrics = timingFields(data.timings || {}, ["speaker_s", "total_s"]);
  else if (fields[event.type]) metrics = timingFields(data, fields[event.type]);
  else if (!["error", "llm_error", "turn_cancel"].includes(event.type)) return null;
  const entry = { eventType: event.type, wall: numberOrNull(event.wall), t: numberOrNull(event.t), metrics };
  if (event.type === "avatar_telemetry") {
    const sample = data.sample && typeof data.sample === "object" && !Array.isArray(data.sample) ? data.sample : {};
    if (typeof sample.phase === "string") entry.phase = sample.phase;
    if (typeof sample.rig_tier === "string") entry.rig_tier = sample.rig_tier;
    if (Array.isArray(data.warnings)) entry.warnings = data.warnings.filter(warning => typeof warning === "string");
  }
  if (event.type === "error" || event.type === "llm_error") {
    const message = event.type === "error" ? data.message : data.error;
    if (typeof message === "string") entry.message = message;
    if (typeof (data.where ?? data.stage) === "string") entry.stage = data.where ?? data.stage;
  }
  if (event.type === "turn_cancel" && typeof data.reason === "string") entry.reason = data.reason;
  if (event.type === "speech_end") {
    if (typeof data.filler === "boolean") entry.filler = data.filler;
    if (typeof data.interrupted === "boolean") entry.interrupted = data.interrupted;
    if (typeof data.muted === "boolean") entry.muted = data.muted;
  }
  return entry;
}

export function createStudioEvents({ messageLimit = 500, logLimit = 500 } = {}) {
  const maxMessages = limitOr(messageLimit, 500);
  const maxLogs = limitOr(logLimit, 500);
  const conversation = [];
  const performance = [];

  function ingest(event) {
    if (!event || typeof event !== "object" || typeof event.type !== "string") return { message: null, log: null };
    const data = event.data && typeof event.data === "object" && !Array.isArray(event.data) ? event.data : {};
    const message = messageFrom(event, data);
    const log = logFrom(event, data);
    if (message) { conversation.push(message); if (conversation.length > maxMessages) conversation.shift(); }
    if (log) { performance.push(log); if (performance.length > maxLogs) performance.shift(); }
    return { message, log };
  }

  function messages(filter = "all") {
    if (!SOURCE_FILTERS.has(filter)) return [];
    // Replies have no reliable source linkage in the live payload. Include them
    // and system messages in each source view rather than inventing a linkage.
    const shared = !["all", "nova", "system"].includes(filter);
    return conversation.filter(message => filter === "all" || message.source === filter ||
      (shared && (message.source === "nova" || message.source === "system")))
      .map(message => ({ ...message, timings: { ...message.timings } }));
  }

  function logs() {
    return performance.map(entry => ({ ...entry, metrics: { ...entry.metrics },
      ...(entry.warnings ? { warnings: [...entry.warnings] } : {}) }));
  }
  function clear() { conversation.length = 0; performance.length = 0; }
  return { ingest, messages, logs, clear };
}
