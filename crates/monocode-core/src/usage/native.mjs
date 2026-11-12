// Read-only bridge to the *installed* OMP usage implementation. Deliberately
// does not instantiate AuthStorage, ModelRegistry, a session, or an RPC agent.
import { Database } from "bun:sqlite";
import { existsSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

class ProbeError extends Error {
  constructor(code) { super(code); this.code = code; }
}
const stop = code => { throw new ProbeError(code); };
const load = file => import(pathToFileURL(file).href);

function readConfig(file) {
  if (!existsSync(file)) return undefined;
  if (statSync(file).size > 1024 * 1024) stop("configuration");
  const text = readFileSync(file, "utf8");
  return file.endsWith(".json") ? JSON.parse(text) : Bun.YAML.parse(text);
}

function customAuth(value) {
  if (!value || typeof value !== "object") return false;
  if (["apiKey", "baseUrl", "headers", "authHeader", "transport"].some(k => k in value)) return true;
  return Object.values(value).some(v => typeof v === "object" && customAuth(v));
}

async function environmentCredential(input) {
  if (input.credentialId != null || input.sessionId) return;
  // Native catalog declarations supply the env names; do not borrow another
  // provider's credential store or implement a hard-coded provider list.
  let policy, entry;
  try {
    const auth = await load(Bun.resolveSync("@oh-my-pi/pi-catalog/compat/auth", input.registry));
    const catalog = await load(Bun.resolveSync("@oh-my-pi/pi-catalog/compat/providers", input.registry));
    policy = auth.authPolicyFor(input.provider);
    entry = catalog.providerEntries()[input.provider];
  } catch { return; }
  const oauthNames = policy?.oauthTokenEnv;
  const names = oauthNames ?? entry?.envVars ?? [];
  const utils = await load(Bun.resolveSync("@oh-my-pi/pi-utils", input.registry));
  for (const name of names) {
    // An explicit home may only use a credential env override explicitly
    // supplied by that session. Missing auth in that home never uses ambient auth.
    if (input.agentDir && !input.environmentNames?.includes(name)) continue;
    const value = utils.$envExact(name);
    if (typeof value === "string" && value.trim())
      return oauthNames ? { type: "oauth", access: value } : { type: "api_key", key: value };
  }
}

// Select metadata first. Only read the credential payload for the selected row.
// Never guess which rotating account owns a session and never try a second row.
export function storedCredential(db, provider, credentialId, sessionId) {
  if (credentialId == null && sessionId) {
    const hasCache = db.query("SELECT 1 FROM sqlite_master WHERE type='table' AND name='cache'").get();
    const sticky = hasCache && db.query("SELECT value, expires_at FROM cache WHERE key=?")
      .get(`session:sticky:${provider}:${sessionId}`);
    if (sticky) {
      if (sticky.expires_at <= Math.floor(Date.now() / 1000)) stop("account_missing");
      credentialId = JSON.parse(sticky.value).credentialId;
      if (!Number.isSafeInteger(credentialId)) stop("account_missing");
    }
  }
  const rows = db.query("SELECT id FROM auth_credentials WHERE provider=? AND disabled_cause IS NULL ORDER BY id")
    .all(provider);
  const selected = credentialId != null ? rows.find(r => r.id === credentialId) : rows.length === 1 ? rows[0] : undefined;
  if (!selected) stop(credentialId != null ? "account_missing" : rows.length ? "account_ambiguous" : "signed_out");
  const row = db.query("SELECT credential_type, data FROM auth_credentials WHERE provider=? AND id=? AND disabled_cause IS NULL")
    .get(provider, selected.id);
  if (!row) stop("account_missing");
  const data = JSON.parse(row.data);
  if (data.type && data.type !== row.credential_type) stop("credential_invalid");
  return { ...data, type: row.credential_type };
}

export function usageCredential(raw, environment = process.env) {
  if (raw?.type === "oauth") {
    if (typeof raw.access !== "string" || !raw.access.trim()) stop("credential_invalid");
    if (raw.expires != null && (!Number.isFinite(raw.expires) || raw.expires <= Date.now())) stop("expired");
    const credential = { type: "oauth", accessToken: raw.access, expiresAt: raw.expires };
    // Refresh tokens are intentionally never passed to a provider implementation.
    for (const key of ["accountId", "projectId", "email", "orgId", "orgName", "enterpriseUrl", "apiEndpoint", "region", "inferenceRegion", "activeOrganizationId"])
      if (typeof raw[key] === "string") credential[key] = raw[key];
    return credential;
  }
  if (raw?.type === "api_key" && typeof raw.key === "string" && raw.key.trim()) {
    // OMP keys may be env references or commands. Never execute key commands.
    if (raw.key.startsWith("!")) stop("custom_auth");
    return { type: "api_key", apiKey: environment[raw.key] || raw.key };
  }
  stop("credential_invalid");
}

// Display data crosses a process boundary. Copy only documented primitives;
// never forward arbitrary amount/window/scope objects, metadata, or raw data.
function display(value, max = 160) {
  if (typeof value !== "string") return undefined;
  const clean = Array.from(value.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, "").trim()).slice(0, max).join("");
  return clean || undefined;
}
const notes = value => Array.isArray(value) ? value.slice(0, 16).map(v => display(v, 256)).filter(Boolean) : [];
const finite = value => typeof value === "number" && Number.isFinite(value) ? value : undefined;
const positiveInteger = value => Number.isSafeInteger(value) && value > 0 ? value : undefined;

// The installed summary parser builds ids as provider:counter:default:bucketId.
// Match that complete identity, including bucketIds containing colons. Similar
// names, suffix matches, duplicate raw ids and legacy model entries are unsafe.
function antigravityBucket(report, limit) {
  if (report.provider !== "google-antigravity") return undefined;
  const match = /^google-antigravity:(?:google|anthropic|openai|default):default:(.+)$/.exec(limit.id);
  if (!match) return undefined;
  const buckets = [
    ...(Array.isArray(report.raw?.buckets) ? report.raw.buckets : []),
    ...(Array.isArray(report.raw?.groups) ? report.raw.groups.flatMap(g => Array.isArray(g?.buckets) ? g.buckets : []) : []),
  ].filter(b => b?.bucketId === match[1]);
  return buckets.length === 1 ? buckets[0] : undefined;
}

function safeLimit(report, limit, appliesToCurrentModel) {
  if (!limit || typeof limit !== "object") stop("response");
  const bucket = antigravityBucket(report, limit);
  const amount = limit.amount ?? {};
  const window = limit.window;
  return {
    id: display(limit.id, 512),
    label: display(bucket?.displayName) ?? display(limit.label),
    description: display(bucket?.description, 512) ?? display(limit.description, 512),
    amount: {
      unit: display(amount.unit, 32),
      ...Object.fromEntries(["used", "limit", "remaining", "usedFraction", "remainingFraction"].map(k => [k, finite(amount[k])])),
    },
    window: window ? {
      id: display(window.id, 512), label: display(window.label),
      durationMs: positiveInteger(window.durationMs), resetsAt: positiveInteger(window.resetsAt),
      resetLabel: display(window.resetLabel, 80),
    } : undefined,
    scope: {
      modelId: display(limit.scope?.modelId, 512), tier: display(limit.scope?.tier),
      shared: limit.scope?.shared === true, sharedGroup: display(limit.scope?.sharedGroup, 512),
      windowId: display(limit.scope?.windowId, 512),
    },
    status: ["ok", "warning", "exhausted", "unknown"].includes(limit.status) ? limit.status : undefined,
    notes: notes(limit.notes),
    appliesToCurrentModel,
  };
}

export function scopedReport(report, strategy, modelId) {
  if (!report || !Array.isArray(report.limits) || report.limits.length > 512) stop("response");
  const context = { modelId };
  const scope = strategy?.scopeLimitsForReserve ?? strategy?.scopeLimits;
  const scoped = scope ? scope(report, context) : report.limits;
  if (!Array.isArray(scoped)) stop("response");
  const limits = scoped.filter(l => l && (!l.scope?.modelId || l.scope.modelId === modelId));
  const selectedIds = new Set(limits.map(l => l.id).filter(id => typeof id === "string" && id));
  return {
    provider: display(report.provider, 512),
    modelId: display(modelId, 512),
    fetchedAt: positiveInteger(report.fetchedAt),
    limits: limits.map(l => safeLimit(report, l, true)),
    allLimits: report.limits.map(l => safeLimit(report, l, limits.includes(l) || selectedIds.has(l?.id))),
    notes: notes(report.notes),
    metadata: Object.fromEntries(["email", "planType", "orgName"].map(k => [k, display(report.metadata?.[k], 256)]).filter(([, v]) => v !== undefined)),
  };
}

// Usage readers sometimes use POST (Antigravity, Devin). Block inference and
// credential/reset mutations even if a future native implementation adds one.
export function usageFetch(fetchImpl, state) {
  return async (input, init = {}) => {
    const url = new URL(typeof input === "string" || input instanceof URL ? input : input.url);
    if (/\/(?:oauth(?:2)?\/token|token|messages|responses|chat\/completions|completions)(?:\/|$)/i.test(url.pathname)
      || /(?:generateContent|streamGenerateContent|generateMessage|:predict|redeem|consume|reset\/apply)/i.test(url.pathname)) stop("unsafe_request");
    if (!["GET", "HEAD", "POST"].includes((init.method ?? "GET").toUpperCase())) stop("unsafe_request");
    // A redirect must not forward the selected account's bearer to another host.
    const response = await fetchImpl(input, { ...init, redirect: "error" });
    if (!response.ok) state.http = response.status;
    return response;
  };
}

export async function probe(input) {
  const registry = await load(input.registry);
  const implementation = registry.defaultUsageProvider(input.provider);
  if (!implementation) stop("unsupported");
  let dir;
  let dbPath;
  if (input.kind === "omp") {
    const dirs = await load(Bun.resolveSync("@oh-my-pi/pi-utils/dirs", input.registry));
    // The dirs module's import-time safe resolver silently ignores invalid
    // profiles; validate explicitly before using its path.
    dirs.resolveProfileEnv(process.env.OMP_PROFILE, process.env.PI_PROFILE);
    dir = input.agentDir ?? dirs.getAgentDir();
    dbPath = input.agentDir ? join(dir, "agent.db") : dirs.getAgentDbPath();
    if (process.env.OMP_AUTH_BROKER_URL?.trim() || process.env.PI_CONFIG_FILES?.trim()) stop("remote_source");
  } else {
    dir = input.agentDir;
  }
  if (!dir) stop("source_missing");
  for (const name of ["models.yml", "models.yaml", "models.json"]) {
    const config = readConfig(join(dir, name));
    if (customAuth(config?.providers?.[input.provider])) stop("custom_auth");
  }
  // Auth-broker/gateway routing must be queried through that selected source,
  // never through a stale local credential pool. This bridge is local-only.
  if (input.kind === "omp") {
    for (const name of ["config.yml", "config.yaml"]) {
      const config = readConfig(join(dir, name));
      if (config?.auth?.broker || config?.authBroker || config?.gateway) stop("remote_source");
    }
  }
  let raw;
  const selectedId = input.credentialId;
  let fromEnvironment = false;
  if (input.kind === "omp") {
    if (existsSync(dbPath)) {
      const db = new Database(dbPath, { readonly: true, strict: true });
      try { raw = storedCredential(db, input.provider, input.credentialId, input.sessionId); }
      catch (error) { if (!(error instanceof ProbeError) || error.code !== "signed_out") throw error; }
      finally { db.close(); }
    }
  } else {
    if (input.credentialId != null) stop("account_missing");
    const config = readConfig(join(dir, "auth.json"));
    raw = config?.[input.provider];
  }
  if (!raw) { raw = await environmentCredential(input); fromEnvironment = !!raw; }
  if (!raw) stop(input.credentialId != null ? "account_missing" : "signed_out");
  const credential = usageCredential(raw);
  const params = { provider: input.provider, credential, signal: AbortSignal.timeout(15000) };
  if (implementation.supports && !implementation.supports(params)) stop("unsupported_auth");
  const state = {};
  const report = await implementation.fetchUsage(params, { fetch: usageFetch(fetch, state) });
  if (!report) {
    if ([401, 403].includes(state.http)) stop("signed_out");
    if (state.http) stop("network");
    stop("no_usage");
  }
  if (report.provider !== input.provider) stop("response");
  // Auth changes during a slow probe invalidate the result. Do not paint the
  // old account after sign-out, session rotation or a replaced auth file.
  let current;
  if (fromEnvironment) {
    current = await environmentCredential(input);
  } else if (input.kind === "omp") {
    const db = new Database(dbPath, { readonly: true, strict: true });
    try { current = storedCredential(db, input.provider, selectedId, input.sessionId); }
    finally { db.close(); }
  } else {
    current = readConfig(join(dir, "auth.json"))?.[input.provider];
  }
  if (JSON.stringify(raw) !== JSON.stringify(current)) stop("account_changed");
  return scopedReport(report, registry.defaultRankingStrategy(input.provider), input.modelId);
}

if (import.meta.main) {
  let result;
  try { result = { status: "ok", report: await probe(await Bun.stdin.json()) }; }
  catch (error) { result = { status: "error", code: error instanceof ProbeError ? error.code : "probe_failed" }; }
  // Never echo exceptions, credentials, arbitrary provider metadata or raw data.
  process.stdout.write(JSON.stringify(result));
}
