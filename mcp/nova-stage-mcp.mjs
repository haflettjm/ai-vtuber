#!/usr/bin/env node
/**
 * Nova Stage MCP Server (stdio JSON-RPC 2.0).
 * Supports both Content-Length framed messages and newline-delimited JSON-RPC.
 * Exposes Nova's appearance, scene, animation telemetry, live WebGL snapshots,
 * and stage controls to MCP-capable agents.
 */

const PRIMARY_BASE = (process.env.NOVA_BASE_URL || "http://127.0.0.1:8766").replace(/\/+$/, "");
const FALLBACK_BASE = PRIMARY_BASE === "http://127.0.0.1:8765" ? "http://127.0.0.1:8766" : "http://127.0.0.1:8765";
const VISION_URL = "https://api.openuncensored.com/v1/chat/completions";
const VISION_MODEL = "qwen4-35b-a3b-uncensored";

let useContentLength = false;

const TOOLS = [
  {
    name: "nova_get_self_and_scene",
    description: "Read Nova's active VRM avatar, outfit/wardrobe items, hair/colors, 3D scene, time of day, lighting, wind, camera shot, body facing angle, live body posture/stance (crouch depth, foot stance, weight shift, torso lean, hand zones), and operating mode.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "nova_get_animation_telemetry",
    description: "Inspect Nova's live animation health and body proprioception: active VRMA emote, procedural gestures, emotion, posture_summary and structured posture (stance, crouch depth, foot width/lift, weight shift, torso lean, facing, hand zones), joint degree spans (head, torso, arms, fingers, hips/legs), FPS, hitches, pose snaps, hand-mouth clearance, viseme drops, and learned moves.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "nova_look_at_stage",
    description: "Capture a fresh JPEG snapshot of Nova's live 3D stage. Returns the image plus structured state, and optionally asks a vision model to describe how she looks and what is happening in the scene when OU_API_KEY is available.",
    inputSchema: {
      type: "object",
      properties: {
        vision_describe: {
          type: "boolean",
          description: "If true (default) and OU_API_KEY is set, ask qwen4-35b-a3b-uncensored to describe the snapshot in words.",
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "nova_stage_control",
    description: "Control Nova's 3D stage: change scene, camera shot, body facing angle (turn_deg -180..180), expression, gesture, or scripted clip.",
    inputSchema: {
      type: "object",
      properties: {
        scene: { type: "string", description: "Optional scene id: light, dark, beach3d, bowroom, void" },
        time: { type: "string", description: "Optional time of day: auto, dawn, noon, sunset, night" },
        shot: { type: "string", description: "Optional camera shot: default, close_up, medium, full, wide, dramatic_low" },
        turn_deg: { type: "number", description: "Optional body facing angle in degrees (-180 to 180)" },
        expression: { type: "string", description: "Optional facial expression name" },
        gesture: { type: "string", description: "Optional procedural gesture name" },
        clip: { type: "string", description: "Optional VRMA clip name (e.g. handHeart, rumbaDance, waving)" },
      },
      additionalProperties: false,
    },
  },
];

async function novaFetch(path, options = {}) {
  const headers = { "x-vtuber": "1", ...(options.headers || {}) };
  let lastErr;
  for (const base of [PRIMARY_BASE, FALLBACK_BASE]) {
    try {
      const res = await fetch(`${base}${path}`, { ...options, headers });
      return res;
    } catch (err) {
      lastErr = err;
    }
  }
  throw lastErr || new Error("Could not reach Nova backend");
}

async function describeImageWithVision(dataUrl, selfJson) {
  const apiKey = process.env.OU_API_KEY || "";
  if (!apiKey) return null;
  try {
    const promptText = [
      "Describe Nova's current appearance, outfit, pose, expression, body angle, and 3D scene in 3 to 4 crisp sentences.",
      "Call out anything awkward (clipping, weird framing, hand blocking face, or odd posture) if visible.",
      selfJson?.stage?.scene ? `Reported scene: ${selfJson.stage.scene}, facing: ${selfJson?.animation?.latest?.facing_deg ?? 0} deg.` : "",
    ].filter(Boolean).join(" ");
    const res = await fetch(VISION_URL, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${apiKey}`,
      },
      body: JSON.stringify({
        model: VISION_MODEL,
        max_tokens: 220,
        temperature: 0.2,
        routing: { compliance: ["zdr"] },
        messages: [
          {
            role: "user",
            content: [
              { type: "text", text: promptText },
              { type: "image_url", image_url: { url: dataUrl } },
            ],
          },
        ],
      }),
    });
    if (!res.ok) return `Vision describe failed (HTTP ${res.status}).`;
    const body = await res.json();
    const content = body?.choices?.[0]?.message?.content;
    return typeof content === "string" && content.trim() ? content.trim() : null;
  } catch (err) {
    return `Vision describe unavailable: ${String(err)}`;
  }
}

async function callTool(name, args = {}) {
  if (name === "nova_get_self_and_scene") {
    const res = await novaFetch("/avatar/self");
    if (!res.ok) {
      return { isError: true, content: [{ type: "text", text: `HTTP ${res.status} from /avatar/self` }] };
    }
    const data = await res.json();
    return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }] };
  }

  if (name === "nova_get_animation_telemetry") {
    const [selfRes, telRes] = await Promise.all([
      novaFetch("/avatar/self"),
      novaFetch("/avatar/telemetry"),
    ]);
    const selfData = selfRes.ok ? await selfRes.json() : null;
    const telData = telRes.ok ? await telRes.json() : null;
    return {
      content: [{
        type: "text",
        text: JSON.stringify({
          animation: selfData?.animation ?? null,
          telemetry: telData ?? null,
        }, null, 2),
      }],
    };
  }

  if (name === "nova_look_at_stage") {
    let snapRes = await novaFetch("/avatar/snapshot/capture", { method: "POST" });
    if (!snapRes.ok) {
      snapRes = await novaFetch("/avatar/snapshot");
    }
    if (!snapRes.ok) {
      return {
        isError: true,
        content: [{
          type: "text",
          text: `No live stage snapshot available yet (HTTP ${snapRes.status}). Make sure a Studio or Avatar stage page is open.`,
        }],
      };
    }
    const snap = await snapRes.json();
    const dataUrl = typeof snap?.data_url === "string" ? snap.data_url : "";
    const prefix = "data:image/jpeg;base64,";
    if (!dataUrl.startsWith(prefix)) {
      return {
        isError: true,
        content: [{ type: "text", text: "Snapshot payload did not contain a JPEG data URL." }],
      };
    }
    const b64 = dataUrl.slice(prefix.length);
    const selfRes = await novaFetch("/avatar/self").catch(() => null);
    const selfData = selfRes && selfRes.ok ? await selfRes.json() : null;
    const visionText = args.vision_describe === false ? null : await describeImageWithVision(dataUrl, selfData);
    const meta = {
      width: snap.width,
      height: snap.height,
      scene: snap.scene,
      facing_deg: snap.facing_deg,
      camera_shot: snap.camera_shot,
      wall: snap.wall,
      vision_description: visionText,
      appearance: selfData?.appearance ?? null,
    };
    return {
      content: [
        { type: "image", data: b64, mimeType: "image/jpeg" },
        { type: "text", text: JSON.stringify(meta, null, 2) },
      ],
    };
  }

  if (name === "nova_stage_control") {
    const set = {};
    const act = {};
    if (typeof args.scene === "string" && args.scene) set.scene = args.scene;
    if (typeof args.time === "string" && args.time) set.time = args.time;
    if (typeof args.shot === "string" && args.shot) set.shot = args.shot;
    if (typeof args.turn_deg === "number" && Number.isFinite(args.turn_deg)) act.turn_deg = Math.round(args.turn_deg);
    if (typeof args.expression === "string" && args.expression) act.expression = args.expression;
    if (typeof args.gesture === "string" && args.gesture) act.gesture = args.gesture;
    if (typeof args.clip === "string" && args.clip) act.clip = args.clip;
    const res = await novaFetch("/avatar/stage", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ set, do: act }),
    });
    const text = await res.text();
    return { isError: !res.ok, content: [{ type: "text", text }] };
  }

  return { isError: true, content: [{ type: "text", text: `Unknown tool: ${name}` }] };
}

function sendMessage(msg) {
  const json = JSON.stringify(msg);
  if (useContentLength) {
    const bytes = Buffer.byteLength(json, "utf8");
    process.stdout.write(`Content-Length: ${bytes}\r\n\r\n${json}`);
  } else {
    process.stdout.write(`${json}\n`);
  }
}

async function handleRequest(msg) {
  if (!msg || typeof msg !== "object") return;
  const { id, method, params } = msg;
  if (method === "notifications/initialized" || id === undefined) return;
  try {
    if (method === "initialize") {
      sendMessage({
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: params?.protocolVersion || "2024-11-05",
          capabilities: { tools: {} },
          serverInfo: { name: "nova-stage", version: "0.1.0" },
        },
      });
      return;
    }
    if (method === "ping") {
      sendMessage({ jsonrpc: "2.0", id, result: {} });
      return;
    }
    if (method === "tools/list") {
      sendMessage({ jsonrpc: "2.0", id, result: { tools: TOOLS } });
      return;
    }
    if (method === "tools/call") {
      const result = await callTool(params?.name, params?.arguments || {});
      sendMessage({ jsonrpc: "2.0", id, result });
      return;
    }
    sendMessage({
      jsonrpc: "2.0",
      id,
      error: { code: -32601, message: `Method not found: ${method}` },
    });
  } catch (err) {
    sendMessage({
      jsonrpc: "2.0",
      id,
      error: { code: -32000, message: String(err) },
    });
  }
}

let buffer = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  while (buffer.length > 0) {
    const headerStr = buffer.toString("utf8", 0, Math.min(buffer.length, 64));
    if (headerStr.startsWith("Content-Length:")) {
      useContentLength = true;
      const sepIdx = buffer.indexOf("\r\n\r\n");
      if (sepIdx === -1) break;
      const header = buffer.toString("utf8", 0, sepIdx);
      const m = header.match(/Content-Length:\s*(\d+)/i);
      if (!m) {
        buffer = buffer.subarray(sepIdx + 4);
        continue;
      }
      const len = Number(m[1]);
      if (buffer.length < sepIdx + 4 + len) break;
      const body = buffer.toString("utf8", sepIdx + 4, sepIdx + 4 + len);
      buffer = buffer.subarray(sepIdx + 4 + len);
      try {
        void handleRequest(JSON.parse(body));
      } catch (err) {
        process.stderr.write(`[nova-stage-mcp] bad JSON: ${String(err)}\n`);
      }
    } else {
      const nlIdx = buffer.indexOf("\n");
      if (nlIdx === -1) break;
      const line = buffer.toString("utf8", 0, nlIdx).trim();
      buffer = buffer.subarray(nlIdx + 1);
      if (!line) continue;
      try {
        void handleRequest(JSON.parse(line));
      } catch (err) {
        process.stderr.write(`[nova-stage-mcp] bad line: ${String(err)}\n`);
      }
    }
  }
});
