// Nova's events, put into the messages and the log that the Studio shows. It does not touch the
// page. `past()` is the view that history.js needs to join the saved conversation to the live one.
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

function savedMessage(turn) {
  const nova = turn.role === "nova", source = inputSource({ channel: turn.channel });
  return { eventType: "saved", id: turn.id, wall: turn.wall, t: null, role: nova ? "assistant" : "user",
    source: nova ? "nova" : source, ...(nova ? { answers: turn.to == null || source === "unknown" ? null : source } : {}),
    author: nova ? "Nova" : turn.name || null, text: turn.lines.map(line => line.text).join("\n") || turn.text, timings: {} };
}

function messageFrom(event, data) {
  const common = { eventType: event.type, wall: numberOrNull(event.wall), t: numberOrNull(event.t) };
  switch (event.type) {
    case "final_text": {
      if (typeof data.text !== "string" || !data.text) return null;
      const speaker = data.speaker && typeof data.speaker === "object" ? data.speaker : {};
      return { ...common, role: "user", source: inputSource(speaker),
        author: typeof speaker.name === "string" && speaker.name ? speaker.name : null,
        text: data.text, timings: timingFields(data, ["asr_s", "wait_s", "audio_s", "rtf"]),
        ...(typeof data.vocal_tone === "string" && data.vocal_tone ? { vocalTone: data.vocal_tone } : {}) };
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
  if (event.type === "avatar_state") {
    const cmd = data.cmd && typeof data.cmd === "object" && !Array.isArray(data.cmd) ? data.cmd : null;
    if (data.allowed === false || !cmd) return null;
    let message = "";
    if (cmd.op === "expression" && typeof cmd.emotion === "string" && cmd.emotion) {
      message = `Expression: ${cmd.emotion}`;
    } else if (cmd.op === "gesture" && typeof cmd.name === "string" && cmd.name) {
      message = `Gesture: ${cmd.name}`;
    } else if (cmd.op === "turn" && typeof cmd.deg === "number" && Number.isFinite(cmd.deg)) {
      message = `Turn: ${cmd.deg}°`;
    } else if (cmd.op === "camera" && typeof cmd.shot === "string" && cmd.shot) {
      const movement = typeof cmd.movement === "string" && cmd.movement && cmd.movement !== "none" ? ` (${cmd.movement})` : "";
      message = `Camera: ${cmd.shot}${movement}`;
    } else {
      return null;
    }
    return { eventType: event.type, wall: numberOrNull(event.wall), t: numberOrNull(event.t), metrics: {}, message };
  }
  if (event.type === "body_move") {
    const label = typeof data.about === "string" && data.about ? data.about
      : typeof data.emote === "string" && data.emote ? data.emote
      : typeof data.name === "string" && data.name ? data.name
      : "Custom move";
    return { eventType: event.type, wall: numberOrNull(event.wall), t: numberOrNull(event.t),
      metrics: timingFields(data, ["thought_of_s"]), message: label };
  }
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
  if (event.type === "reply" && Array.isArray(data.cues)) {
    const cues = data.cues.filter(cue => typeof cue === "string" && cue);
    if (cues.length) entry.message = `Cues: ${cues.join(", ")}`;
  }
  if (event.type === "avatar_telemetry") {
    const sample = data.sample && typeof data.sample === "object" && !Array.isArray(data.sample) ? data.sample : {};
    if (typeof sample.phase === "string") entry.phase = sample.phase;
    if (typeof sample.rig_tier === "string") entry.rig_tier = sample.rig_tier;
    if (typeof sample.emotion === "string" && sample.emotion) entry.emotion = sample.emotion;
    if (typeof sample.active_vrma === "string" && sample.active_vrma) entry.active_vrma = sample.active_vrma;
    if (Array.isArray(sample.active_gestures)) {
      const g = sample.active_gestures.filter(item => typeof item === "string" && item);
      if (g.length) entry.active_gestures = g;
    }
    const summary = [
      entry.active_vrma ? `Clip: ${entry.active_vrma}` : "",
      entry.active_gestures?.length ? `Gestures: ${entry.active_gestures.join(", ")}` : "",
      entry.emotion && entry.emotion !== "neutral" ? `Face: ${entry.emotion}` : "",
    ].filter(Boolean).join(" · ");
    if (summary) entry.message = summary;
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
  let keys = 0;
  let answering = null; // The source of the turn she is working on. Her reply goes with it.

  function has(id) { return conversation.some(message => message.id === id); }
  function keep(message, at = conversation.length) {
    message.key = ++keys; // Stays the same when older messages come before it.
    conversation.splice(at, 0, message);
    if (conversation.length > maxMessages) conversation.shift();
  }

  function ingest(event) {
    if (!event || typeof event !== "object" || typeof event.type !== "string") return { message: null, log: null };
    const data = event.data && typeof event.data === "object" && !Array.isArray(event.data) ? event.data : {};
    if (event.type === "user_turn") { const source = inputSource(data.speaker); answering = source === "unknown" ? null : source; }
    let message = messageFrom(event, data);
    const log = logFrom(event, data);
    if (message && event.type === "reply") {
      message.answers = data.proactive === true ? null : answering;
      if (Number.isSafeInteger(data.turn_id)) message.id = data.turn_id;
      if (message.id !== undefined && has(message.id)) message = null; // The saved conversation was faster.
    }
    if (message) keep(message);
    if (log) {
      log.key = ++keys;
      performance.push(log);
      if (performance.length > maxLogs) performance.shift();
    }
    return { message, log };
  }

  function messages(filter = "all") {
    if (!SOURCE_FILTERS.has(filter)) return [];
    // Problems, and replies that answer nobody in particular, belong to every source.
    const everywhere = message => message.source === "system" || (message.source === "nova" && !message.answers);
    const oneSource = !["all", "nova", "system"].includes(filter);
    return conversation.filter(message => filter === "all" || message.source === filter ||
      (oneSource && (message.answers === filter || everywhere(message))))
      .map(message => ({ ...message, timings: { ...message.timings } }));
  }

  function logs() {
    return performance.map(entry => ({ ...entry, metrics: { ...entry.metrics },
      ...(entry.warnings ? { warnings: [...entry.warnings] } : {}),
      ...(entry.active_gestures ? { active_gestures: [...entry.active_gestures] } : {}) }));
  }
  function clear() { conversation.length = 0; performance.length = 0; answering = null; }

  /** The view for createHistory. `changed` runs after each change, `show` gets { busy, failed, more }. */
  function past(changed, show) {
    return {
      live: () => conversation.filter(message => message.id === undefined && message.role !== "system")
        .map(message => ({ role: message.role === "assistant" ? "nova" : "user", who: message.author ?? "", text: message.text, wall: message.wall ?? 0, message })),
      own({ message }, turn) { message.id = turn.id; },
      add(turn) {
        if (has(turn.id)) return;
        let at = conversation.length;
        while (at && !(conversation[at - 1].id !== undefined ? conversation[at - 1].id < turn.id : (conversation[at - 1].wall ?? 0) <= turn.wall)) at--;
        keep(savedMessage(turn), at);
      },
      update() {},
      drop({ message }) { conversation.splice(conversation.indexOf(message), 1); },
      clear() { conversation.splice(0, conversation.length, ...conversation.filter(message => message.id === undefined)); },
      steady(change) { change(); changed(); },
      session() {},
      show,
    };
  }
  return { ingest, messages, logs, clear, past };
}
