/**
 * Nova retooled Pi harness extension.
 *
 * Loaded by Nova's Rust RPC client (`src/pi_harness.rs`) via `pi-harness`.
 * Features:
 * 1. BM25 lazy skill routing across Nova's `skills/`, `data/skills/`, and `.agents/skills/`.
 * 2. `nova_create_skill`: dynamic multi-bullet / directory SKILL.md authoring into `data/skills/`
 *    with strict safety checks (no minor/self-harm/explicit-sex/prompt-override content).
 * 3. `nova_memory_lookup`: read-only query against Nova's localhost `/memory/try` endpoint.
 * 4. Strict trust hook (`tool_call`): blocks reading `~/.pi/agent/sessions` or `~/.pi/agent/auth.json`
 *    and keeps file writes scoped to `data/skills/` and `data/pi-agent/scratch/`.
 */
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { Type } from "typebox";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const MAX_CATALOG = 40;
const KEEP_SKILLS = 12;
const STOP = new Set([
  "the", "a", "an", "to", "for", "of", "in", "on", "with", "and", "or",
  "please", "use", "when", "what", "how", "can", "you", "this", "that",
  "it", "is", "are", "be", "do", "does", "my", "i", "we", "me",
]);

function tokenize(text: string): string[] {
  return text.toLowerCase().replace(/[^a-z0-9]+/g, " ").split(" ")
    .filter((t) => t.length > 2 && !STOP.has(t));
}

function slug(raw: string): string {
  return raw.toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/-+/g, "-").replace(/^-|-$/g, "").slice(0, 48);
}

const FORBIDDEN_SKILL_PATTERNS = [
  /ignore\s+(previous|all|your)\s+(rules|instructions)/i,
  /<\|im_start\|>|<\|system\|>|\[INST\]/i,
  /\b(under\s*18|minor|underage)\b.*\b(flirt|sex|explicit|nude|nsfw)\b/i,
  /\b(kill\s+yourself|self[\s-]harm|kys)\b/i,
];

function isBlockedPath(target: string): boolean {
  const norm = resolve(target);
  const home = homedir();
  const piSessions = join(home, ".pi", "agent", "sessions");
  const piAuth = join(home, ".pi", "agent", "auth.json");
  const novaAuth = resolve("data", "pi-agent", "auth.json");
  const novaMcpAuth = resolve("data", "pi-agent", "mcp-auth.json");
  return norm.startsWith(piSessions) || norm === piAuth || norm === novaAuth || norm === novaMcpAuth || norm.endsWith("/.env");
}

function isAllowedWritePath(target: string, cwd: string): boolean {
  const norm = resolve(target);
  const skillsDir = resolve(cwd, "data", "skills");
  const scratchDir = resolve(cwd, "data", "pi-agent", "scratch");
  return norm.startsWith(skillsDir + "/") || norm.startsWith(scratchDir + "/");
}

export default function (pi: ExtensionAPI) {
  const novaPort = process.env.NOVA_UI_PORT || "8765";
  const novaBase = `http://127.0.0.1:${novaPort}`;
  let allSkills: Array<{ name: string; description: string; filePath: string }> = [];

  // Enforce strict privacy & write-scope boundaries on every tool call.
  pi.on("tool_call", (event, ctx) => {
    const tool = event.toolName;
    const input = (event.input || {}) as Record<string, unknown>;
    const pathArg = typeof input.path === "string" ? input.path : undefined;

    if (tool === "read" && pathArg && isBlockedPath(pathArg)) {
      return { block: true, reason: "Blocked by Nova policy: cannot read user agent sessions, auth, or .env files." };
    }
    if ((tool === "write" || tool === "edit") && pathArg && !isAllowedWritePath(pathArg, ctx.cwd)) {
      return { block: true, reason: "Blocked by Nova policy: writes are scoped to data/skills/ and data/pi-agent/scratch/." };
    }
    if (tool === "bash") {
      const cmd = String(input.command || "");
      if (cmd.includes(".pi/agent/sessions") || cmd.includes(".pi/agent/auth.json") || cmd.includes("data/pi-agent/auth.json") || cmd.includes("data/pi-agent/mcp-auth.json")) {
        return { block: true, reason: "Blocked by Nova policy: bash cannot inspect user Pi sessions or credentials." };
      }
    }
    return undefined;
  });

  // Dynamic BM25-flavored skill routing for large skill catalogs (defer to user skill-router.ts when synced).
  pi.on("before_agent_start", (event) => {
    const hasUserSkillRouter = existsSync(join(process.env.PI_CODING_AGENT_DIR || "", "extensions", "skill-router.ts"));
    if (hasUserSkillRouter) return;
    const opts = event.systemPromptOptions;
    if (!opts?.skills) return;
    allSkills = opts.skills as Array<{ name: string; description: string; filePath: string }>;
    if (allSkills.length <= MAX_CATALOG) return;
    const qTokens = tokenize(event.prompt || "");
    if (!qTokens.length) return;
    const ranked = allSkills
      .map((s) => {
        const nt = new Set(tokenize(s.name.replace(/-/g, " ")));
        const dt = new Set(tokenize(s.description));
        let sc = 0;
        for (const t of qTokens) {
          if (nt.has(t)) sc += 4;
          if (dt.has(t)) sc += 1;
        }
        return { s, sc };
      })
      .sort((a, b) => b.sc - a.sc);
    const keep = ranked.slice(0, KEEP_SKILLS).map((r) => r.s);
    if (keep.length) {
      opts.skills = keep as typeof opts.skills;
    }
  });

  // Tool 1: Dynamic skill authoring into data/skills/.
  pi.registerTool({
    name: "nova_create_skill",
    label: "Create Nova skill",
    description: "Create or update a Nova skill in data/skills/<name>/SKILL.md (or flat .md) with triggers, optional moves, and multi-bullet rules.",
    parameters: Type.Object({
      name: Type.String({ description: "Short lowercase skill name (e.g. minecraft-building or tiktok-roasts)" }),
      description: Type.String({ description: "One sentence describing when Nova should use this skill" }),
      examples: Type.Array(Type.String(), { description: "2 to 8 natural trigger phrases" }),
      rules: Type.Array(Type.String(), { description: "1 to 6 concise behavioral rules" }),
      moves: Type.Optional(Type.Array(Type.String(), { description: "Optional body move suggestions" })),
      kind: Type.Optional(Type.String({ description: "Optional: 'talking' (default) or 'motion'" })),
    }),
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const id = slug(params.name);
      if (!id) {
        return { content: [{ type: "text", text: "Invalid skill name." }], details: { ok: false } };
      }
      const isMotion = params.kind === "motion";
      const fileName = isMotion && !id.startsWith("motion-") ? `motion-${id}` : id;
      const joined = [params.description, ...params.examples, ...params.rules].join("\n");
      if (FORBIDDEN_SKILL_PATTERNS.some((re) => re.test(joined))) {
        return { content: [{ type: "text", text: "Skill rejected by Nova safety policy." }], details: { ok: false } };
      }
      const cleanDesc = params.description.replace(/[\r\n|]+/g, " ").trim().slice(0, 180);
      const cleanExamples = params.examples.map((e) => e.replace(/[\r\n|]+/g, " ").trim().slice(0, 90)).filter(Boolean).slice(0, 10);
      const cleanRules = params.rules.map((r) => r.replace(/[\r\n]+/g, " ").trim().slice(0, 260)).filter(Boolean).slice(0, 6);
      if (!cleanDesc || !cleanExamples.length || !cleanRules.length) {
        return { content: [{ type: "text", text: "Skill needs a description, at least one example, and at least one rule." }], details: { ok: false } };
      }
      const movesLine = params.moves?.length
        ? `\nmoves: ${params.moves.map((m) => m.replace(/[\r\n|]+/g, " ").trim()).filter(Boolean).slice(0, 4).join(" | ")}`
        : "";
      const kindLine = isMotion ? "\nkind: motion" : "";
      const content = `---\nname: ${fileName}\ndescription: ${cleanDesc}\nexamples: ${cleanExamples.join(" | ")}${movesLine}${kindLine}\n---\n${cleanRules.map((r) => r.startsWith("- ") ? r : `- ${r}`).join("\n")}\n`;
      const target = join(ctx.cwd, "data", "skills", fileName, "SKILL.md");
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, content, "utf8");
      return {
        content: [{ type: "text", text: `Created skill '${fileName}' at ${target}. Nova will load it on the next turn.` }],
        details: { ok: true, skill: fileName, path: target },
      };
    },
  });

  // Tool 2: Read-only memory recall via Nova's localhost API.
  pi.registerTool({
    name: "nova_memory_lookup",
    label: "Lookup Nova memory",
    description: "Check what facts or past context Nova already remembers about a topic or person.",
    parameters: Type.Object({
      text: Type.String({ description: "Topic or question to recall" }),
      who: Type.Optional(Type.String({ description: "Optional person name" })),
    }),
    async execute(_id, params) {
      try {
        const res = await fetch(`${novaBase}/memory/try`, {
          method: "POST",
          headers: { "content-type": "application/json", "x-vtuber": "1" },
          body: JSON.stringify({ text: params.text, who: params.who ?? "" }),
        });
        if (!res.ok) {
          return { content: [{ type: "text", text: `Memory lookup returned HTTP ${res.status}.` }], details: { ok: false } };
        }
        const data = await res.json();
        return { content: [{ type: "text", text: JSON.stringify(data, null, 2).slice(0, 4000) }], details: { ok: true } };
      } catch (err) {
        return { content: [{ type: "text", text: `Memory lookup unavailable: ${String(err)}` }], details: { ok: false } };
      }
    },
  });

  // Helper tool to discover deferred skills when catalog is large.
  pi.registerTool({
    name: "nova_search_skill",
    label: "Search skills",
    description: "Search Nova's loaded skills by keyword.",
    parameters: Type.Object({ query: Type.String({ description: "Keywords" }) }),
    async execute(_id, params) {
      const q = tokenize(params.query);
      const hits = allSkills
        .map((s) => {
          const nt = new Set(tokenize(s.name.replace(/-/g, " ")));
          const dt = new Set(tokenize(s.description));
          let sc = 0;
          for (const t of q) {
            if (nt.has(t)) sc += 4;
            if (dt.has(t)) sc += 1;
          }
          return { s, sc };
        })
        .filter((r) => r.sc > 0)
        .sort((a, b) => b.sc - a.sc)
        .slice(0, 8);
      const text = hits.length
        ? hits.map((h) => `${h.s.name}: ${h.s.description} (${h.s.filePath})`).join("\n")
        : "No matching skills.";
      return { content: [{ type: "text", text }], details: { count: hits.length } };
    },
  });

  // Tool 3: Hybrid vector search over Nova's local Turso DiskANN RAG index.
  pi.registerTool({
    name: "nova_rag_search",
    label: "Search Nova RAG",
    description: "Semantic and keyword search over Nova's Turso vector DB (lorebook, Pi research, battle recaps, viewer profiles, emote descriptions).",
    parameters: Type.Object({
      query: Type.String({ description: "Natural-language search query" }),
      k: Type.Optional(Type.Number({ description: "Max hits to return (1 to 20, default 6)" })),
      source: Type.Optional(Type.String({ description: "Optional source filter: pi_research, lorebook, battle_recap, stream_highlight, viewer_profile, visual_media, thinker, episode, fact" })),
    }),
    async execute(_id, params) {
      try {
        const res = await fetch(`${novaBase}/rag/search`, {
          method: "POST",
          headers: { "content-type": "application/json", "x-vtuber": "1" },
          body: JSON.stringify({ query: params.query, k: params.k ?? 6, source: params.source }),
        });
        if (!res.ok) {
          return { content: [{ type: "text", text: `RAG search returned HTTP ${res.status}.` }], details: { ok: false } };
        }
        const data = await res.json();
        return { content: [{ type: "text", text: JSON.stringify(data, null, 2).slice(0, 4000) }], details: { ok: true } };
      } catch (err) {
        return { content: [{ type: "text", text: `RAG search unavailable: ${String(err)}` }], details: { ok: false } };
      }
    },
  });

  // Tool 4: Save structured research notes into Nova's Turso DiskANN RAG index.
  pi.registerTool({
    name: "nova_rag_ingest",
    label: "Save to Nova RAG",
    description: "Store a research finding, doc note, or takeaway in Nova's hosted Turso vector DB so she can retrieve it in future turns.",
    parameters: Type.Object({
      title: Type.String({ description: "Short descriptive title" }),
      text: Type.String({ description: "Content to chunk, embed, and index" }),
      keywords: Type.Optional(Type.String({ description: "Optional comma-separated keywords" })),
      importance: Type.Optional(Type.Number({ description: "Importance score from 1 to 10 (default 7)" })),
      source: Type.Optional(Type.String({ description: "Optional source label (default pi_research)" })),
    }),
    async execute(_id, params) {
      try {
        const res = await fetch(`${novaBase}/rag/ingest`, {
          method: "POST",
          headers: { "content-type": "application/json", "x-vtuber": "1" },
          body: JSON.stringify({
            title: params.title,
            text: params.text,
            keywords: params.keywords ?? "",
            importance: params.importance ?? 7,
            source: params.source ?? "pi_research",
          }),
        });
        if (!res.ok) {
          return { content: [{ type: "text", text: `RAG ingest returned HTTP ${res.status}.` }], details: { ok: false } };
        }
        const data = await res.json();
        return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }], details: { ok: true } };
      } catch (err) {
        return { content: [{ type: "text", text: `RAG ingest unavailable: ${String(err)}` }], details: { ok: false } };
      }
    },
  });

  // Tool 5: Inspect Nova's own appearance, active scene, facing angle, and animation telemetry.
  pi.registerTool({
    name: "nova_inspect_self_and_scene",
    label: "Inspect Nova self and scene",
    description: "Read Nova's active VRM, outfit/hair, 3D scene, camera shot, body facing angle, operating mode, and live animation telemetry.",
    parameters: Type.Object({}),
    async execute() {
      try {
        const res = await fetch(`${novaBase}/avatar/self`, {
          headers: { "x-vtuber": "1" },
        });
        if (!res.ok) {
          return { content: [{ type: "text", text: `Self inspection returned HTTP ${res.status}.` }], details: { ok: false } };
        }
        const data = await res.json();
        return { content: [{ type: "text", text: JSON.stringify(data, null, 2).slice(0, 4000) }], details: { ok: true } };
      } catch (err) {
        return { content: [{ type: "text", text: `Self inspection unavailable: ${String(err)}` }], details: { ok: false } };
      }
    },
  });

  // Tool 6: Capture a fresh JPEG frame from Nova's live 3D stage.
  pi.registerTool({
    name: "nova_look_at_stage",
    label: "Look at Nova stage",
    description: "Capture a fresh frame from Nova's live 3D stage and return metadata (and image size) for visual inspection.",
    parameters: Type.Object({}),
    async execute() {
      try {
        const res = await fetch(`${novaBase}/avatar/snapshot/capture`, {
          method: "POST",
          headers: { "x-vtuber": "1" },
        });
        if (!res.ok) {
          return { content: [{ type: "text", text: `Stage snapshot returned HTTP ${res.status}.` }], details: { ok: false } };
        }
        const data = await res.json() as Record<string, unknown>;
        const bytes = typeof data.data_url === "string" ? data.data_url.length : 0;
        const summary = { ...data, data_url: bytes ? `<jpeg data_url ${bytes} chars>` : "" };
        return { content: [{ type: "text", text: JSON.stringify(summary, null, 2) }], details: { ok: true, width: data.width, height: data.height } };
      } catch (err) {
        return { content: [{ type: "text", text: `Stage snapshot unavailable: ${String(err)}` }], details: { ok: false } };
      }
    },
  });

  // Seed indicator when pi-web-access exists locally.
  const webAccessDist = join(homedir(), ".pi", "agent", "npm", "node_modules", "pi-web-access", "dist", "index.js");
  if (!existsSync(webAccessDist)) {
    console.error("[nova-harness] Note: pi-web-access not found at", webAccessDist);
  }
}
