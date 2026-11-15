import { DEMO_PDF, DEMO_VIDEO } from "./media";
import type { Catalog, Conversation } from "../ConnectionProvider";
import type { Pairing } from "../nativeLink";
import type { MobileSelection } from "../selection";
import type { ModelCatalog } from "@/features/models/types";
import type { Message, SessionSummary, Turn } from "@/features/workspace/types";

const now = Date.now();
export const demoPairing: Pairing = {
  desktop: { name: "Sai’s MacBook Pro · Demo", deviceId: "demo-desktop",
    fingerprint: "monocode-local-demo", addresses: [] },
  // Never passed to the native transport.
  identity: { certificate: "", privateKey: "" },
};
// Only what this build answers; a capability is advertised once its methods
// are dispatched, so a screen never asks for one that is not there yet.
export const demoCapabilities = [
  "usage.v1",
  "limits.v1",
  "files.preview.v1",
  "composer.completions.v1",
  "session.activity.v1",
  "session.queue.v1",
  "session.actions.v1",
];

export const demoCatalog: Catalog = {
  monoTools: false, monoFiles: false, push: false, capabilities: demoCapabilities,
  projects: [
    { id: "demo-monocode", name: "Monocode", path: "/Projects/monocode", machine: "MacBook Pro",
      branch: "mobile-polish", color: "#9c8cff", mascot: "cat", additions: 42, deletions: 12,
      defaultHarness: "claude", defaultModel: "claude:sonnet", defaultModelName: "Sonnet",
      defaultRuntimeMode: "supervised" },
    { id: "demo-website", name: "Personal website", path: "/Projects/website", machine: "MacBook Pro",
      branch: "main", color: "#69bca3", additions: 18, deletions: 4,
      defaultHarness: "codex", defaultModel: "gpt-5", defaultModelName: "GPT-5" },
    { id: "demo-notes", name: "Notes", path: "/Projects/notes", machine: "MacBook Pro",
      branch: "main", color: "#e8b765", additions: 0, deletions: 0 },
  ],
  monos: [{ id: "demo-atlas", name: "Atlas", mascot: "cat", color: "#9c8cff",
    projectIds: ["demo-monocode", "demo-website"], unread: 0, status: "idle",
    lastMessage: "The mobile layout review is ready.", lastActiveAt: now - 60_000,
    harness: "claude", model: "claude:sonnet" }],
  sessions: [
    { id: "demo-mobile", projectId: "demo-monocode", title: "Polish the mobile workspace",
      harness: "claude", model: "claude:sonnet", modelName: "Sonnet", branch: "mobile-polish",
      updatedAt: now - 60_000, runtimeMode: "supervised" },
    { id: "demo-sidebar", projectId: "demo-monocode", title: "Simplify project navigation",
      harness: "codex", model: "gpt-5", modelName: "GPT-5", branch: "mobile-polish",
      updatedAt: now - 45 * 60_000, runtimeMode: "supervised" },
    { id: "demo-tests", projectId: "demo-monocode", title: "Review connection tests",
      harness: "claude", model: "claude:sonnet", modelName: "Sonnet", branch: "main",
      updatedAt: now - 3 * 3_600_000 },
    { id: "demo-files", projectId: "demo-monocode", title: "Surface the file explorer",
      harness: "claude", model: "claude:sonnet", modelName: "Sonnet", branch: "mobile-polish",
      updatedAt: now - 5 * 3_600_000 },
    { id: "demo-usage", projectId: "demo-monocode", title: "Add usage and provider limits",
      harness: "codex", model: "gpt-5", modelName: "GPT-5", branch: "usage",
      updatedAt: now - 26 * 3_600_000 },
    { id: "demo-keyboard", projectId: "demo-monocode", title: "Keep the composer above the keyboard",
      harness: "claude", model: "claude:sonnet", modelName: "Sonnet", branch: "main",
      updatedAt: now - 50 * 3_600_000 },
    { id: "demo-homepage", projectId: "demo-website", title: "Refresh the homepage",
      harness: "codex", model: "gpt-5", modelName: "GPT-5", branch: "main",
      updatedAt: now - 2 * 3_600_000 },
    { id: "demo-notebook", projectId: "demo-notes", title: "Organize project notes",
      harness: "claude", model: "claude:sonnet", modelName: "Sonnet", branch: "main",
      updatedAt: now - 86_400_000 },
  ],
};
export const demoSelection: MobileSelection = {
  projectIds: demoCatalog.projects.map(p => p.id), monoIds: demoCatalog.monos.map(m => m.id),
};
const conversations: Record<string, Conversation> = {};
function addTurn(id: string, prompt: string, answer: string) {
  const conversation = conversations[id] ??= { id, messages: [], turns: [], busy: false };
  const turnId = `${id}-${conversation.messages.length}`;
  const messages: Message[] = [
    { id: turnId + "-user", role: "user", text: prompt },
    { id: turnId + "-reply", role: "assistant", text: answer },
  ];
  const turn: Turn = { id: turnId, stampAt: now, completedAt: now, footer: true,
    copyText: answer, durationMs: 12_400, metrics: { inputTokens: 1240, outputTokens: 368 },
    items: [
      { type: "user", id: messages[0].id, text: prompt, at: now },
      { type: "header", id: turnId + "-work", live: false, label: "Reviewed 3 files",
        durationMs: 12_400, harness: "claude", model: "Sonnet",
        entries: [{ type: "phase", id: turnId + "-phase", kind: "research", title: "Review the workspace",
          steps: [{ id: "read-layout", label: "Read the mobile layout and navigation" },
            { id: "read-composer", label: "Checked the conversation composer" }] }] },
      { type: "text", id: messages[1].id, text: answer },
    ],
  };
  conversation.messages.push(...messages);
  conversation.turns!.push(turn);
}
addTurn("demo-mobile", "Can you review the mobile workspace and suggest improvements?",
  "I reviewed the project drawer, recent sessions, and conversation screen.\n\n- Keep the current project visible while switching sessions.\n- Give the composer a little more breathing room.\n- Make connection status easier to check from Settings.\n\nThe existing layout already supports narrow iPhone screens and wider iPad windows.");
addTurn("demo-mobile", "Start with the composer spacing.",
  "The composer now has consistent padding above the keyboard and a larger attachment target.\n\n```tsx\n<View style={{ paddingHorizontal: 16, paddingBottom: 12 }}>\n  <Composer />\n</View>\n```\n\nThe draft stays in place when navigating between sessions. Ready for a visual review.");
addTurn("demo-sidebar", "Help me simplify project navigation.",
  "I grouped recent sessions by project and kept project switching in the drawer. Each row shows its model, branch, and most recent activity.\n\nTry opening another session from the project’s recent list.");
addTurn("demo-tests", "Check the connection test coverage.",
  "The existing tests cover reconnecting, preserving a failed-send draft, and changing the selected workspace. I’d also cover switching desktops while a conversation request is in flight.");
addTurn("demo-files", "Show the working copy's files beside the sessions.",
  "The Files page is now a folder tree in one card, searched from the field over the composer. Folders open in place and files open in a sheet.");
addTurn("demo-usage", "Add usage and the providers' limits.",
  "Usage opens from the project's header: account capacity first, then each provider's own limits, with the reset time under each bar.");
addTurn("demo-keyboard", "Keep the composer above the keyboard.",
  "The composer rides up with the keyboard and its top edge is tracked, so anything resting on it, like the sessions search field, moves with it.");
addTurn("demo-homepage", "Make the homepage feel quieter and more personal.",
  "I shortened the introduction, increased the space between projects, and kept one clear contact link. The layout uses the existing type scale and adapts to smaller screens.");
addTurn("demo-notebook", "Organize my notes into a useful outline.",
  "## Project notes\n\n1. Current work\n2. Decisions and context\n3. Ideas to revisit\n4. Links and references\n\nEach project can keep a short index with its next action at the top.");
addTurn("mono:demo-atlas", "What should I review on mobile?",
  "Start with Monocode’s recent sessions, open the composer, and try the project drawer. There are also sample file changes and model choices to explore.");

const models: ModelCatalog = {
  harnesses: [{ id: "claude", label: "Claude Code" }, { id: "codex", label: "Codex" }],
  models: [
    { id: "claude:sonnet", harness: "claude", name: "Sonnet", settings: [] },
    { id: "claude:opus", harness: "claude", name: "Opus", settings: [] },
    { id: "gpt-5", harness: "codex", name: "GPT-5", settings: [] },
  ],
  runtimeModes: [{ id: "supervised", label: "Ask for approval", hint: "Review changes before they run" },
    { id: "auto-accept-edits", label: "Accept edits", hint: "Allow file edits" }],
  accounts: [{ id: "demo-claude", provider: "claude", label: "Personal · Demo", isDefault: true },
    { id: "demo-codex", provider: "codex", label: "Personal · Demo", isDefault: true }],
  current: { harness: "claude", model: "claude:sonnet", modelSettings: {}, runtimeMode: "supervised" },
};
const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value));

/** A small, plausible ledger: days of Claude and Codex work, priced as API
 *  estimates. The demo answers `usage.report` with this, filtered the way the
 *  desktop's ledger filter would. */
function demoSummary(tokens: number, cost: number | null) {
  return {
    receipts: Math.max(1, Math.round(tokens / 12_000)),
    durationMs: tokens * 12,
    inputTokens: Math.round(tokens * 0.62),
    outputTokens: Math.round(tokens * 0.16),
    cacheReadTokens: Math.round(tokens * 0.19),
    cacheWriteTokens: Math.round(tokens * 0.02),
    otherTokens: Math.round(tokens * 0.01),
    totalTokens: tokens,
    estimatedCostUsd: cost,
    recordedCostUsd: null,
    totalCostUsd: cost,
    unknownPricingCount: 0,
    knownPricingCount: Math.max(1, Math.round(tokens / 12_000)),
    cacheHitRatio: tokens > 0 ? 0.19 / 0.83 : null,
  };
}
const demoDays = 30;
const dayTokens = (index: number) => Math.max(0, Math.round(420_000 + Math.sin(index / 2.2) * 260_000 + (index % 7 === 0 ? 380_000 : 0)));
const dayCost = (tokens: number) => Math.round(tokens * 0.0000032 * 1000) / 1000;

function demoUsage(params: Record<string, unknown>) {
  const period = String(params.period ?? "7d");
  const span = period === "today" ? 1 : period === "7d" ? 7 : period === "30d" ? demoDays : demoDays;
  const all = Array.from({ length: demoDays }, (_, index) => {
    const date = new Date(now - (demoDays - 1 - index) * 86_400_000);
    const tokens = dayTokens(index);
    return {
      date: date.toISOString().slice(0, 10),
      weekday: (date.getDay() + 6) % 7,
      summary: demoSummary(tokens, dayCost(tokens)),
    };
  });
  const days = all.slice(-span);
  const totals = days.reduce(
    (sum, day) => ({
      tokens: sum.tokens + day.summary.totalTokens,
      cost: sum.cost + (day.summary.estimatedCostUsd ?? 0),
      receipts: sum.receipts + day.summary.receipts,
    }),
    { tokens: 0, cost: 0, receipts: 0 },
  );
  const summary = demoSummary(totals.tokens, Math.round(totals.cost * 1000) / 1000);
  summary.receipts = totals.receipts;
  const project = params.projectId ? demoCatalog.projects.find(p => p.id === params.projectId) : null;
  const share = project ? 0.58 : 1;
  return {
    generatedAt: now,
    period,
    filter: params,
    summary: demoSummary(Math.round(totals.tokens * share), Math.round(totals.cost * share * 1000) / 1000),
    days: days.map(day => ({ ...day, summary: demoSummary(Math.round(day.summary.totalTokens * share), day.summary.estimatedCostUsd ? Math.round(day.summary.estimatedCostUsd * share * 1000) / 1000 : null) })),
    trendLimited: period === "all",
    firstReceiptMs: now - demoDays * 86_400_000,
    lastReceiptMs: now - 3_600_000,
    providers: [
      { provider: "claude", totalTokens: Math.round(totals.tokens * share * 0.71), costUsd: Math.round(totals.cost * share * 0.71 * 1000) / 1000, receipts: Math.round(totals.receipts * 0.71), inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, otherTokens: 0, unknownPricingCount: 0, knownPricingCount: 0 },
      { provider: "codex", totalTokens: Math.round(totals.tokens * share * 0.29), costUsd: Math.round(totals.cost * share * 0.29 * 1000) / 1000, receipts: Math.round(totals.receipts * 0.29), inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, otherTokens: 0, unknownPricingCount: 0, knownPricingCount: 0 },
    ],
    accounts: [],
    models: [
      { provider: "claude", model: "claude:sonnet", totalTokens: Math.round(totals.tokens * share * 0.48), costUsd: null, receipts: 20, inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, otherTokens: 0, unknownPricing: false, unknownPricingCount: 0, knownPricingCount: 20 },
      { provider: "claude", model: "claude:opus", totalTokens: Math.round(totals.tokens * share * 0.23), costUsd: null, receipts: 12, inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, otherTokens: 0, unknownPricing: false, unknownPricingCount: 0, knownPricingCount: 12 },
      { provider: "codex", model: "gpt-5", totalTokens: Math.round(totals.tokens * share * 0.29), costUsd: null, receipts: 8, inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, otherTokens: 0, unknownPricing: false, unknownPricingCount: 0, knownPricingCount: 8 },
    ],
    projects: demoCatalog.projects.slice(0, 3).map((row, index) => ({
      path: row.path,
      label: row.name,
      projectId: row.id,
      totalTokens: Math.round(totals.tokens * [0.58, 0.27, 0.15][index]!),
      costUsd: null,
      receipts: 10,
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      otherTokens: 0,
      unknownPricingCount: 0,
      knownPricingCount: 10,
    })),
    truncated: false,
    options: {
      providers: ["claude", "codex"],
      accounts: ["demo-claude", "demo-codex"],
      models: ["claude:sonnet", "claude:opus", "gpt-5"],
      projects: demoCatalog.projects.map(row => ({ path: row.path, label: row.name, projectId: row.id })),
    },
    cost: { kind: "api-equivalent-estimate", note: "API estimates. Subscription bills are separate." },
    freshness: { importedAt: now - 240_000, scanning: false },
  };
}

// A few preview fixtures, so every reader the phone has can be opened in the
// demo: an image, a diagram (already rendered), a table, a notebook, HTML and
// audio, PDF and video. These fixtures contain no external resources.
const DEMO_PNG =
  "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAKUlEQVR42u3NMQEAAAgDoJnc6BpjDyQgdd3dCQAAAAAAAAAAAAAAAAAA4G8GkwABAV/e0AAAAABJRU5ErkJggg==";

const demoPreviewText: Record<string, string> = {
  "diagram.mmd": "graph TD\n  A[Phone] --> B[Desktop]\n  B --> C[Ledger]\n",
  "table.csv": 'name,tokens,cost\n"Sonnet, fast",420000,0.42\nOpus,"1,200,000",2.10\nGPT-5,760000,1.36\n',
  "data.tsv": "day\ttokens\nMon\t420000\nTue\t610000\n",
  "page.html": "<!doctype html><html><body><h1>Monocode</h1><p>Static sample.</p></body></html>\n",
  "logo.svg":
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><rect width="120" height="120" rx="24" fill="#9c8cff"/><circle cx="60" cy="60" r="28" fill="#ffffff"/></svg>',
  "notes.ipynb": JSON.stringify({
    cells: [
      { cell_type: "markdown", source: ["# Demo notebook\n", "A markdown cell, rendered."] },
      {
        cell_type: "code",
        source: ["tokens = 420000\n", "tokens / 1000"],
        outputs: [{ output_type: "stream", text: "420.0\n" }],
      },
    ],
    metadata: { language_info: { name: "python" } },
    nbformat: 4,
    nbformat_minor: 5,
  }),
};
const DEMO_MERMAID_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120"><rect x="10" y="10" width="90" height="40" rx="8" fill="#ededed"/><text x="55" y="36" text-anchor="middle" font-size="14">Phone</text><rect x="140" y="10" width="90" height="40" rx="8" fill="#ededed"/><text x="185" y="36" text-anchor="middle" font-size="14">Desktop</text><path d="M100 30 H140" stroke="#888" stroke-width="2"/></svg>';

function wavBase64() {
  const samples = 1600;
  const bytes = new Uint8Array(44 + samples);
  const write = (at: number, text: string) => [...text].forEach((c, i) => (bytes[at + i] = c.charCodeAt(0)));
  write(0, "RIFF");
  new DataView(bytes.buffer).setUint32(4, 36 + samples, true);
  write(8, "WAVEfmt ");
  new DataView(bytes.buffer).setUint32(16, 16, true);
  new DataView(bytes.buffer).setUint16(20, 1, true);
  new DataView(bytes.buffer).setUint16(22, 1, true);
  new DataView(bytes.buffer).setUint32(24, 8000, true);
  new DataView(bytes.buffer).setUint32(28, 8000, true);
  new DataView(bytes.buffer).setUint16(32, 1, true);
  new DataView(bytes.buffer).setUint16(34, 8, true);
  write(36, "data");
  new DataView(bytes.buffer).setUint32(40, samples, true);
  bytes.fill(128, 44);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}
const DEMO_WAV = wavBase64();
const demoFileNames = [
  "logo.png",
  "logo.svg",
  "diagram.mmd",
  "table.csv",
  "data.tsv",
  "notes.ipynb",
  "page.html",
  "tone.wav",
  "report.pdf",
  "clip.mp4",
];

function demoBytes(path: string): Uint8Array {
  if (path.endsWith("logo.png")) return Uint8Array.from(atob(DEMO_PNG), (c) => c.charCodeAt(0));
  if (path.endsWith("tone.wav")) return Uint8Array.from(atob(DEMO_WAV), (c) => c.charCodeAt(0));
  if (path.endsWith("report.pdf")) return Uint8Array.from(atob(DEMO_PDF), (c) => c.charCodeAt(0));
  if (path.endsWith("clip.mp4")) return Uint8Array.from(atob(DEMO_VIDEO), (c) => c.charCodeAt(0));
  return new TextEncoder().encode(demoPreviewText[path.split("/").pop() ?? ""] ?? "");
}

function demoPreviewKind(path: string) {
  const extension = path.split(".").pop()?.toLowerCase();
  if (extension === "png") return { kind: "image", mime: "image/png" };
  if (extension === "svg") return { kind: "svg", mime: "image/svg+xml" };
  if (extension === "csv") return { kind: "csv", mime: "text/csv" };
  if (extension === "tsv") return { kind: "tsv", mime: "text/tab-separated-values" };
  if (extension === "ipynb") return { kind: "notebook", mime: "application/x-ipynb+json" };
  if (extension === "html") return { kind: "html", mime: "text/html" };
  if (extension === "mmd") return { kind: "mermaid", mime: "text/vnd.mermaid" };
  if (extension === "wav") return { kind: "audio", mime: "audio/wav" };
  if (extension === "mp4") return { kind: "video", mime: "video/mp4" };
  if (extension === "pdf") return { kind: "pdf", mime: "application/pdf" };
  return { kind: "text", mime: "text/plain" };
}

function demoPreview(path: string) {
  const bytes = demoBytes(path);
  const { kind, mime } = demoPreviewKind(path);
  const reply: Record<string, unknown> = {
    path,
    name: path.split("/").pop(),
    size: bytes.length,
    modifiedAt: now - 3_600_000,
    etag: `${bytes.length}-${now - 3_600_000}`,
    kind,
    mime,
    supported: true,
    reason: null,
    width: kind === "image" ? 16 : null,
    height: kind === "image" ? 16 : null,
    chunkBytes: 3 * 1024 * 1024,
    maxPreviewBytes: 32 * 1024 * 1024,
  };
  if (kind === "mermaid") reply.rendered = { svg: DEMO_MERMAID_SVG };
  return reply;
}

function demoChunk(params: Record<string, unknown>) {
  const bytes = demoBytes(String(params.path));
  const offset = Math.max(0, Number(params.offset ?? 0));
  const length = Math.min(Number(params.length ?? bytes.length), bytes.length - offset);
  let binary = "";
  for (const byte of bytes.slice(offset, offset + length)) binary += String.fromCharCode(byte);
  return {
    offset,
    length,
    total: bytes.length,
    etag: `${bytes.length}-${now - 3_600_000}`,
    data: btoa(binary),
  };
}

function demoLimits() {
  const meter = (id: string, label: string, used: number, reset: string) => ({
    id, label, windowLabel: label, unit: "%", used, limit: 100, remaining: 100 - used,
    usedPercent: used, remainingPercent: 100 - used, resetsAt: now + 3_600_000, resetLabel: reset,
    shared: false, tier: null,
  });
  return [
    { provider: "claude", providerLabel: "Claude Code", accountId: "demo-claude", accountLabel: "Personal",
      tone: "ready", statusLabel: "Ready", detail: null, fetching: false, error: null, updatedAt: now - 120_000,
      identity: { email: "demo@example.com", plan: "Max 20x" }, showRemaining: false,
      meters: [meter("0", "5h", 41, "Resets in 2h"), meter("1", "wk", 73, "Resets in 4d")],
      local: { tokens: 1_840_000, requests: 96, costUsd: 5.9, periodDays: 7 } },
    { provider: "codex", providerLabel: "Codex", accountId: "demo-codex", accountLabel: "Personal",
      tone: "low", statusLabel: "Low", detail: null, fetching: false, error: null, updatedAt: now - 60_000,
      identity: { email: "demo@example.com", plan: "Plus" }, showRemaining: false,
      meters: [meter("0", "5h", 88, "Resets in 40m")],
      local: { tokens: 760_000, requests: 41, costUsd: 2.1, periodDays: 7 } },
    { provider: "pi", providerLabel: "Pi", accountId: "default", accountLabel: "CLI login",
      tone: "unsupported", statusLabel: "No quota", detail: null, fetching: false, error: null, updatedAt: 0,
      identity: { email: null, plan: null }, showRemaining: false, meters: [],
      local: { tokens: 120_000, requests: 9, costUsd: null, periodDays: 7 } },
  ];
}


const DEMO_COMMANDS = [
  { label: "Plan mode", detail: "Review a plan before building", insertion: "/plan ", mode: "plan" },
  { label: "Orchestrator", detail: "Plan and coordinate agent work", insertion: "/orchestrator ", mode: "orchestrator" },
  { label: "Operator", detail: "Give this thread access to MonoCode", insertion: "/operator ", mode: "operator" },
  { label: "Compact context", detail: "Summarize older conversation context to free space", insertion: "/compact ", mode: null },
  { label: "Retry last turn", detail: "Retry the original request through backend history rewind", insertion: "/retry ", mode: null },
];

function demoCompletions(params: Record<string, unknown>) {
  const text = String(params.text ?? "");
  const cursor = Math.max(0, Math.min(Number(params.cursor ?? text.length), text.length));
  const before = text.slice(0, cursor);
  const match = /([/@])([\w./-]*)$/.exec(before);
  if (!match || (match.index > 0 && /[\w/]/.test(before[match.index - 1]))) {
    return { token: null, items: [], revision: "none", truncated: false };
  }
  const trigger = match[1] as "/" | "@";
  const query = match[2];
  const start = cursor - match[0].length;
  if (trigger === "@") {
    const files = demoFileNames
      .filter(name => name.toLowerCase().includes(query.toLowerCase()))
      .slice(0, 20)
      .map(name => ({ kind: "file" as const, label: name, detail: `previews/${name}`, insertion: `@previews/${name} `, mode: null }));
    return { token: { trigger, query, start, end: cursor }, items: files, revision: "demo", truncated: false };
  }
  const items = DEMO_COMMANDS
    .filter(command => `${command.insertion} ${command.label}`.toLowerCase().includes(query.toLowerCase()))
    .map(command => ({ kind: "command" as const, ...command }));
  return { token: { trigger, query, start, end: cursor }, items, revision: "demo", truncated: false };
}


const DEMO_PLAN = {
  available: true as const,
  editable: false,
  explanation: "Add the sheet, then wire the queue controls.",
  currentPhase: null,
  currentTask: "Wire the queue controls",
  items: [
    { id: null, text: "Read the design handoff", status: "completed" as const, blocker: null, details: null, phase: null },
    { id: null, text: "Build the Activity sheet", status: "completed" as const, blocker: null, details: null, phase: null },
    { id: null, text: "Wire the queue controls", status: "in_progress" as const, blocker: null, details: null, phase: null },
    { id: null, text: "Check on a phone", status: "pending" as const, blocker: null, details: null, phase: null },
  ],
  phases: [],
  counts: { done: 2, total: 4 },
};

let demoQueue = [
  { id: "demo-queue-1", text: "Then run the tests", attachments: 0, mode: null, steer: true,
    sentAt: null, error: null, canEdit: true, canRemove: true, canReorder: true },
  { id: "demo-queue-2", text: "Then update the handoff notes", attachments: 0, mode: null, steer: false,
    sentAt: null, error: null, canEdit: true, canRemove: true, canReorder: true },
];
let demoQueueRevision = 3;
let demoQueuePaused = false;

function demoActivity(params: Record<string, unknown>) {
  const revision = `demo-${demoQueueRevision}-${demoQueuePaused}`;
  if (params.since === revision) return { unchanged: true, revision };
  return {
    revision,
    busy: true,
    plan: DEMO_PLAN,
    background: {
      available: true,
      tasks: [{ id: "bg-1", description: "Expo dev server", agent: false,
        command: "npx expo start", startedAt: Date.now() - 240_000 }],
      cancelNote: "Stopping the session stops all background work.",
    },
    queue: {
      available: true,
      revision: demoQueueRevision,
      paused: demoQueuePaused,
      userPaused: demoQueuePaused,
      sendingId: null,
      next: { label: "Steer", canSteer: true, alternate: "Queue" },
      preference: "steer" as const,
      items: demoQueue,
    },
  };
}

function demoActions(id: string) {
  const conversation = conversations[id];
  let userIndex = 0;
  const messages = (conversation?.messages ?? []).map((message) => {
    const index = userIndex;
    if (message.role === "user") userIndex++;
    return { ...message, messageId: message.id, role: message.role === "user" ? "user" : "agent",
      userIndex: index, hash: JSON.stringify([message.id, message.text]),
      edit: { allowed: message.role === "user" && !conversation.busy, mode: "rewind" },
      fork: { allowed: message.role === "assistant" && !conversation.busy },
    };
  });
  return {
    revision: JSON.stringify([messages, conversation?.busy]), userCount: userIndex,
    fork: { allowed: !!conversation && !conversation.busy, native: true },
    retry: { allowed: false, reason: "This demo has no failed turn to retry" },
    edit: { allowed: !!conversation && !conversation.busy, mode: "rewind" },
    messages, messagesTruncated: false,
  };
}

const demoReceipts = new Map<string, { signature: string; result: Promise<unknown> }>();
export async function demoRequest<T>(method: string, input: object = {}, commandId?: string): Promise<T> {
  if (!commandId || !["session.edit", "session.fork", "session.retry"].includes(method)) return demoDispatch<T>(method, input);
  const signature = JSON.stringify([method, input]);
  const previous = demoReceipts.get(commandId);
  if (previous) {
    if (previous.signature !== signature) throw new Error("Command ID was already used with different input");
    return clone(await previous.result) as T;
  }
  const result = demoDispatch<T>(method, input);
  demoReceipts.set(commandId, { signature, result });
  return clone(await result) as T;
}

async function demoDispatch<T>(method: string, input: object = {}): Promise<T> {
  const params = input as Record<string, unknown>;
  const id = String(params.conversationId ?? "");
  let result: unknown;
  switch (method) {
    case "workspace.list": result = demoCatalog; break;
    case "conversation.read": result = conversations[id] ?? { id, messages: [], turns: [], busy: false }; break;
    case "conversation.older": result = { turns: [], older: false }; break;
    case "sessions.list": {
      const matches = demoCatalog.sessions.filter(s => s.projectId === params.projectId &&
        s.title.toLowerCase().includes(String(params.query ?? "").toLowerCase()));
      result = { sessions: matches.slice(Number(params.offset ?? 0), Number(params.offset ?? 0) + 30), hasMore: false };
      break;
    }
    case "models.list": {
      const session = demoCatalog.sessions.find(s => s.id === id);
      result = { ...models, current: { ...models.current, ...(session ? {
        harness: session.harness, model: session.model, runtimeMode: session.runtimeMode ?? "supervised",
      } : {}) } };
      break;
    }
    case "usage.report": result = demoUsage(params); break;
    case "limits.list": result = { generatedAt: now, rows: demoLimits() }; break;
    case "accounts.usage": result = { accounts: Object.fromEntries(["demo-claude","demo-codex"].map(key => [key, {
      status: { tone: "ready", label: "Ready", detail: "Sample usage" }, updatedAt: now, stale: false,
      meters: [{ title: "Session", usedPercent: 24, percent: 24, label: "24% used", reset: "Resets in 3h" }],
    }])) }; break;
    case "conversation.send":
      addTurn(id, String(params.text), "Message received in this local demo. You can inspect the conversation, switch projects, and try the composer. No request was sent to a desktop or model.");
      result = {}; break;
    case "session.start": {
      const sessionId = `demo-session-${Date.now()}`;
      const projectId = String(params.projectId);
      const session: SessionSummary = { id: sessionId, projectId,
        title: String(params.text).slice(0, 60), harness: "claude", model: "claude:sonnet",
        modelName: "Sonnet", branch: demoCatalog.projects.find(p => p.id === projectId)?.branch ?? "main",
        updatedAt: Date.now(), runtimeMode: "supervised" };
      demoCatalog.sessions.unshift(session);
      addTurn(sessionId, String(params.text), "This is a sample session running entirely on your phone. Try changing the model, adding an attachment, or opening the project drawer.");
      result = { sessionId }; break;
    }
    case "session.rename": {
      const session = demoCatalog.sessions.find(s => s.id === id);
      if (session) session.title = String(params.title);
      result = {}; break;
    }
    case "session.delete": case "session.archive":
      demoCatalog.sessions = demoCatalog.sessions.filter(s => s.id !== id); result = {}; break;
    case "session.configure": {
      const session = demoCatalog.sessions.find(s => s.id === id);
      if (session) Object.assign(session, params);
      result = {}; break;
    }
    case "session.cancel": case "device.leave": result = {}; break;
    case "project.changes": result = {
      branch: demoCatalog.projects.find(p => p.id === params.projectId)?.branch ?? "main",
      files: params.projectId === "demo-notes" ? [] : [
        { relative: "src/components/Composer.tsx", status: "modified", additions: 8, deletions: 2,
          staged: false, unstaged: true, lines: [
            { kind: "hunk", text: "@@ -12,2 +12,3 @@", oldNumber: null, newNumber: null },
            { kind: "del", text: "  paddingHorizontal: 12,", oldNumber: 12, newNumber: null },
            { kind: "add", text: "  paddingHorizontal: 16,", oldNumber: null, newNumber: 12 },
            { kind: "add", text: "  paddingBottom: 12,", oldNumber: null, newNumber: 13 },
          ] },
        { relative: "README.md", status: "modified", additions: 3, deletions: 0, lines: [
          { kind: "add", text: "Mobile workspace improvements", oldNumber: null, newNumber: 24 },
        ] },
      ],
    }; break;
    case "project.files": case "project.tree": case "project.directory":
      result = { entries: !params.path ? [
        { name: "src", isDir: true, ignored: false }, { name: "README.md", isDir: false, ignored: false },
        { name: "previews", isDir: true, ignored: false },
      ] : params.path === "src" ? [{ name: "components", isDir: true, ignored: false }]
        : params.path === "src/components" ? [{ name: "Composer.tsx", isDir: false, ignored: false }]
        : params.path === "previews" ? demoFileNames.map(name => ({ name, isDir: false, ignored: false })) : [] }; break;
    case "project.preview": result = demoPreview(String(params.path)); break;
    case "project.fileChunk": result = demoChunk(params); break;
    case "project.worktrees": result = { worktrees: [] }; break;
    // The same built-in list the desktop ranks, so the demo composer's slash
    // menu behaves like a paired one.
    case "composer.completions": result = demoCompletions(params); break;
    case "session.activity": result = demoActivity(params); break;
    case "session.actions": result = demoActions(id); break;
    case "session.edit":
    case "session.fork":
    case "session.retry": {
      const actions = demoActions(id);
      if (params.expectedRevision !== actions.revision) throw new Error("conflict: Conversation changed. Refresh before trying again.");
      const conversation = conversations[id];
      const target = params.messageId == null ? null : actions.messages.find((m) => m.messageId === params.messageId);
      if (params.messageId != null && (!target || target.hash !== params.hash || target.userIndex !== params.userIndex || actions.userCount !== params.userCount))
        throw new Error("conflict: That message changed. Refresh before trying again.");
      if (method === "session.retry") throw new Error("unavailable: This demo has no failed turn to retry.");
      if (method === "session.edit") {
        if (!target?.edit.allowed || !String(params.text ?? "").trim()) throw new Error("invalid: Select a user message and enter a replacement.");
        const index = conversation.messages.findIndex((m) => m.id === target.messageId);
        conversation.messages = conversation.messages.slice(0, index);
        const turn = conversation.turns?.findIndex((t) => t.items.some((i) => i.id === target.messageId)) ?? -1;
        conversation.turns = conversation.turns?.slice(0, Math.max(0, turn));
        addTurn(id, String(params.text), "Demo replacement submitted. No request was sent to a model.");
        result = { sessionId: id, result: "rewound" };
      } else {
        if (target && !target.fork.allowed) throw new Error("invalid: Fork from an answer.");
        const source = demoCatalog.sessions.find((s) => s.id === id);
        const sessionId = `demo-fork-${Date.now()}-${Math.random().toString(36).slice(2)}`;
        if (source) demoCatalog.sessions.unshift({ ...source, id: sessionId, title: `${source.title} (fork)`, updatedAt: Date.now() });
        if (conversation) {
          const copy = clone(conversation);
          if (target) {
            const index = copy.messages.findIndex((m) => m.id === target.messageId);
            copy.messages = copy.messages.slice(0, index + 1);
            const turn = copy.turns?.findIndex((t) => t.items.some((i) => i.id === target.messageId)) ?? -1;
            copy.turns = copy.turns?.slice(0, turn + 1);
          }
          conversations[sessionId] = { ...copy, id: sessionId };
        }
        result = { sessionId, sourceSessionId: id, portable: true, result: "forked" };
      }
      break;
    }
    case "session.queue.remove": {
      demoQueue = demoQueue.filter((item) => item.id !== params.id);
      demoQueueRevision += 1;
      result = { queueRevision: demoQueueRevision, paused: demoQueuePaused };
      break;
    }
    case "session.queue.edit": {
      demoQueue = demoQueue.map((item) =>
        item.id === params.id ? { ...item, text: String(params.text) } : item,
      );
      demoQueueRevision += 1;
      result = { queueRevision: demoQueueRevision, paused: demoQueuePaused };
      break;
    }
    case "session.queue.reorder": {
      const at = demoQueue.findIndex((item) => item.id === params.id);
      if (at >= 0) {
        const [moved] = demoQueue.splice(at, 1);
        const before = demoQueue.findIndex((item) => item.id === params.beforeId);
        demoQueue.splice(before < 0 ? demoQueue.length : before, 0, moved);
        demoQueueRevision += 1;
      }
      result = { queueRevision: demoQueueRevision, paused: demoQueuePaused };
      break;
    }
    case "session.queue.sendNext": {
      demoQueue = demoQueue.filter((item) => item.id !== params.id);
      demoQueueRevision += 1;
      result = { queueRevision: demoQueueRevision, paused: demoQueuePaused };
      break;
    }
    case "session.queue.pause": case "session.queue.resume":
      demoQueuePaused = method.endsWith("pause");
      demoQueueRevision += 1;
      result = { queueRevision: demoQueueRevision, paused: demoQueuePaused };
      break;
    case "project.file": result = {
      text: String(params.path).endsWith(".tsx")
        ? 'import { View } from "react-native";\n\nexport function Composer() {\n  return <View style={{ paddingHorizontal: 16, paddingBottom: 12 }} />;\n}\n'
        : "# Demo project\n\nSample workspace for reviewing the mobile app.\n",
      truncated: false,
    }; break;
    default: throw new Error("This action is unavailable in the local demo.");
  }
  return clone(result) as T;
}
