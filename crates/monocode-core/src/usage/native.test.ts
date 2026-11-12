import { afterEach, expect, test } from "bun:test";
import { Database } from "bun:sqlite";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { probe, scopedReport, storedCredential, usageCredential, usageFetch } from "./native.mjs";

const dirs: string[] = [];
const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function database(path = ":memory:") {
  const db = new Database(path);
  db.run("CREATE TABLE auth_credentials(id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT, data TEXT, disabled_cause TEXT)");
  db.run("CREATE TABLE cache(key TEXT PRIMARY KEY, value TEXT, expires_at INTEGER)");
  return db;
}
const oauth = (accountId: string) => ({ type: "oauth", access: `fixture-access-${accountId}`, refresh: "fixture-refresh-never-pass", expires: Date.now() + 3600000, accountId });
function insert(db: Database, id: number, provider = "anthropic", raw = oauth(String(id))) {
  db.run("INSERT INTO auth_credentials VALUES(?,?,?,?,NULL)", [id, provider, raw.type, JSON.stringify(raw)]);
}

test("multiaccount selection requires an exact row or the selected session's pin", () => {
  const db = database();
  insert(db, 1); insert(db, 2); insert(db, 3, "openai-codex");
  expect(() => storedCredential(db, "anthropic")).toThrow("account_ambiguous");
  expect(storedCredential(db, "anthropic", 2).accountId).toBe("2");
  expect(() => storedCredential(db, "anthropic", 3)).toThrow("account_missing");
  db.run("INSERT INTO cache VALUES(?,?,?)", ["session:sticky:anthropic:session-b", JSON.stringify({ credentialId: 2 }), Math.floor(Date.now() / 1000) + 3600]);
  expect(storedCredential(db, "anthropic", undefined, "session-b").accountId).toBe("2");
  expect(storedCredential(db, "anthropic", 1, "session-b").accountId).toBe("1");
  db.run("UPDATE auth_credentials SET disabled_cause='signed out' WHERE id=2");
  expect(() => storedCredential(db, "anthropic", undefined, "session-b")).toThrow("account_missing");
  db.run("UPDATE cache SET expires_at=0");
  expect(() => storedCredential(db, "anthropic", undefined, "session-b")).toThrow("account_missing");
  db.close();
});

test("expired selected credentials never rotate or pass a refresh token", () => {
  const credential = usageCredential(oauth("account"));
  expect(credential.accountId).toBe("account");
  expect(credential.refreshToken).toBeUndefined();
  expect(() => usageCredential({ ...oauth("expired"), expires: 1 })).toThrow("expired");
  expect(() => usageCredential({ type: "api_key", key: "!execute-command" })).toThrow("custom_auth");
  expect(usageCredential({ type: "api_key", key: "TEST_KEY" }, { TEST_KEY: "fixture-bound-key" }).apiKey).toBe("fixture-bound-key");
});

test("native ranking selects the current model's meter rather than another family", () => {
  const report = { provider: "google-antigravity", fetchedAt: 1800000000000, raw: { secret: "fixture" }, metadata: { email: "fixture@example.invalid", token: "never-copy" }, limits: [
    { id: "claude:daily", scope: { modelId: "claude" }, amount: { remainingFraction: 0.25 } },
    { id: "gemini:daily", scope: { modelId: "gemini" }, amount: { remainingFraction: 0.75 } },
  ] };
  const result = scopedReport(report, { scopeLimits: (r, c) => r.limits.filter(l => l.id.startsWith(c.modelId)) }, "gemini");
  expect(result.limits.map(l => l.id)).toEqual(["gemini:daily"]);
  expect(result.limits[0].amount.remainingFraction).toBe(0.75);
  expect(result.raw).toBeUndefined();
  expect(result.metadata.token).toBeUndefined();
  expect(result.modelId).toBe("gemini");
  expect(result.allLimits.map(l => l.appliesToCurrentModel)).toEqual([false, true]);
});

test("full provider report retains details while reserve strategy alone selects current windows", () => {
  const report = {
    provider: "anthropic", fetchedAt: 1800000000000,
    notes: ["Provider-wide quota caveat"], metadata: { email: "fixture@example.invalid", planType: "Max", orgName: "Example" },
    limits: [
      { id: "shared", label: "Shared 5h", scope: { shared: true }, amount: { unit: "requests", used: 10, remaining: 90, limit: 100 }, window: { id: "5h", label: "5 Hour", durationMs: 18000000, resetsAt: 1800000600000, resetLabel: "resets" }, status: "ok", notes: ["All models"] },
      { id: "opus", label: "Opus weekly", scope: { tier: "opus" }, amount: { unit: "tokens", usedFraction: 0.2 }, window: { label: "Weekly" } },
      { id: "sonnet", label: "Sonnet weekly", scope: { tier: "sonnet", modelId: "sonnet" }, amount: { unit: "tokens", usedFraction: 1 }, status: "exhausted" },
      { id: "extra", label: "Extra usage", scope: {}, amount: { unit: "usd", remaining: 12.5 }, notes: ["Amount only"] },
    ],
  };
  let context;
  const result = scopedReport(report, {
    scopeLimits: () => { throw Error("reserve scope takes precedence"); },
    scopeLimitsForReserve: (r, c) => { context = c; return r.limits.filter(l => l.scope.shared || l.scope.tier === "opus"); },
  }, "claude-opus");
  expect(context).toEqual({ modelId: "claude-opus" });
  expect(result.modelId).toBe("claude-opus");
  expect(result.limits.map(l => l.id)).toEqual(["shared", "opus"]);
  expect(result.allLimits.map(l => l.id)).toEqual(["shared", "opus", "sonnet", "extra"]);
  expect(result.allLimits.map(l => l.appliesToCurrentModel)).toEqual([true, true, false, false]);
  expect(result.allLimits[0]).toMatchObject({
    label: "Shared 5h", status: "ok", notes: ["All models"], scope: { shared: true },
    amount: { unit: "requests", used: 10, limit: 100, remaining: 90 },
    window: { label: "5 Hour", resetsAt: 1800000600000, resetLabel: "resets" },
  });
  expect(result.allLimits[2].scope).toMatchObject({ modelId: "sonnet", tier: "sonnet" });
  expect(result.allLimits[3].amount).toMatchObject({ unit: "usd", remaining: 12.5 });
  expect(result.allLimits[3].amount.used).toBeUndefined();
  expect(result.notes).toEqual(["Provider-wide quota caveat"]);
  expect(result.metadata).toEqual(report.metadata);
});

const bucketLimit = (bucketId: string, counter = "google", extra = {}) => ({
  id: `google-antigravity:${counter}:default:${bucketId}`, label: counter === "google" ? "Gemini" : "Claude & GPT (shared)",
  scope: {}, amount: { unit: "percent", remainingFraction: 0.4 }, window: { id: "5h", label: "5 Hour", durationMs: 18000000 }, ...extra,
});

test("Antigravity recovers only exact uniquely identified top-level and grouped bucket display text", () => {
  const report = { provider: "google-antigravity", fetchedAt: 1800000000000, limits: [
    bucketLimit("gemini-pro"), bucketLimit("gemini-flash"), bucketLimit("gemini-pro:weekly"), bucketLimit("gemini-unmatched"),
  ], raw: {
    buckets: [
      { bucketId: "gemini-pro", displayName: "Gemini Pro", description: "Shared Pro model quota", accessToken: "never-copy-bucket-secret" },
      { bucketId: "prefix-gemini-unmatched", displayName: "Must not suffix match" },
    ],
    groups: [{ displayName: "Do not use group title", description: "Do not use group description", buckets: [
      { bucketId: "gemini-flash", displayName: "Gemini Flash", description: "Fast model pool" },
      { bucketId: "gemini-pro:weekly", displayName: "Gemini Pro weekly", description: "Exact colon identity" },
    ] }],
    description: "Never copy raw provider description", secret: "never-copy-raw-secret",
  } };
  const result = scopedReport(report, undefined, "gemini-3.5-pro");
  expect(result.allLimits.map(l => l.label)).toEqual(["Gemini Pro", "Gemini Flash", "Gemini Pro weekly", "Gemini"]);
  expect(result.allLimits.map(l => l.description)).toEqual(["Shared Pro model quota", "Fast model pool", "Exact colon identity", undefined]);
  expect(result.allLimits[0].scope.modelId).toBeUndefined();
  expect(result.limits[0].label).toBe("Gemini Pro");
  const serialized = JSON.stringify(result);
  expect(serialized).not.toContain("never-copy");
  expect(serialized).not.toContain("Do not use group");
  expect(serialized).not.toContain("raw provider description");
});

test("Antigravity duplicate raw bucket identities and fuzzy names never supply display text", () => {
  const report = { provider: "google-antigravity", limits: [
    bucketLimit("gemini-ambiguous"), bucketLimit("gemini-case"), bucketLimit("gemini-short"),
  ], raw: {
    buckets: [{ bucketId: "gemini-ambiguous", displayName: "First ambiguous", description: "Wrong description" }],
    groups: [{ buckets: [
      { bucketId: "gemini-ambiguous", displayName: "Second ambiguous", description: "Another wrong description" },
      { bucketId: "Gemini-case", displayName: "Wrong case" },
      { bucketId: "gemini-short-extra", displayName: "Wrong prefix" },
    ] }],
  } };
  const result = scopedReport(report, undefined, "gemini-pro");
  expect(result.allLimits.map(l => l.label)).toEqual(["Gemini", "Gemini", "Gemini"]);
  expect(result.allLimits.every(l => l.description === undefined)).toBe(true);
  const unrelated = scopedReport({ ...report, provider: "unrelated" }, undefined, "model");
  expect(unrelated.allLimits.every(l => l.description === undefined)).toBe(true);
});

test("shared routing copies carry exact group identity and selection without inventing per-model quota", () => {
  const group = "3p-shared:5h";
  const report = { provider: "google-antigravity", limits: [
    bucketLimit("gemini-pro"),
    bucketLimit("3p-shared", "anthropic", { scope: { shared: true, sharedGroup: group } }),
    bucketLimit("3p-shared", "openai", { scope: { shared: true, sharedGroup: group } }),
  ], raw: { groups: [{ buckets: [{ bucketId: "3p-shared", displayName: "Claude & GPT", description: "One shared third-party pool" }] }] } };
  const strategy = { scopeLimits: r => r.limits.filter(l => l.id.startsWith("google-antigravity:openai:")) };
  const result = scopedReport(report, strategy, "gpt-5");
  expect(result.limits).toHaveLength(1);
  expect(result.allLimits.map(l => l.appliesToCurrentModel)).toEqual([false, false, true]);
  for (const limit of result.allLimits.slice(1)) {
    expect(limit.scope).toMatchObject({ shared: true, sharedGroup: group });
    expect(limit.scope.modelId).toBeUndefined();
    expect(limit.label).toBe("Claude & GPT");
    expect(limit.description).toBe("One shared third-party pool");
  }
});

test("bridge allowlists every nested field, bounds display data, and excludes arbitrary secrets", () => {
  const secret = { accessToken: "fixture-access-never-copy", refreshToken: "fixture-refresh-never-copy", apiKey: "fixture-key-never-copy", headers: { Authorization: "Bearer fixture-never-copy" } };
  const result = scopedReport({ provider: "fixture", fetchedAt: 1800000000000, ...secret,
    metadata: { ...secret, email: "\u202efixture@example.invalid\n", planType: { ...secret }, orgName: "Org", accountId: "fixture-never-copy" },
    raw: { ...secret }, notes: ["\tQuota caveat\u202e", ...Array(30).fill("x".repeat(500))],
    limits: [{ id: "quota", label: "\u202e" + "L".repeat(300), ...secret, description: "d".repeat(900),
      amount: { unit: "credits", used: 2, remaining: 8, limit: 10, ...secret, usedFraction: NaN, remainingFraction: Infinity },
      scope: { ...secret, modelId: "model", tier: "paid", shared: true, accountId: "fixture-never-copy", projectId: "fixture-never-copy", orgId: "fixture-never-copy" },
      window: { ...secret, id: "5h", label: "Rolling", durationMs: 18000000, resetsAt: 1800000600000, resetLabel: "regen" },
      notes: ["\tAmount note\n", secret], status: "warning",
    }],
  }, undefined, "model");
  const serialized = JSON.stringify(result);
  expect(serialized).not.toContain("never-copy");
  for (const key of ["raw", "accessToken", "refreshToken", "apiKey", "headers", "accountId", "projectId", "orgId"])
    expect(serialized).not.toContain(`"${key}"`);
  expect(result.metadata).toEqual({ email: "fixture@example.invalid", orgName: "Org" });
  expect(result.notes).toHaveLength(16);
  expect(result.notes[0]).toBe("Quota caveat");
  expect(result.notes[1]).toHaveLength(256);
  expect(result.limits[0].label).toHaveLength(160);
  expect(result.limits[0].description).toHaveLength(512);
  expect(result.limits[0].notes).toEqual(["Amount note"]);
  expect(result.limits[0].amount.usedFraction).toBeUndefined();
  expect(result.limits[0].amount.remainingFraction).toBeUndefined();
  expect(result.limits[0].window).toMatchObject({ label: "Rolling", resetLabel: "regen", resetsAt: 1800000600000 });
});

test("explicit model scope still protects selected windows even when a strategy returns the full report", () => {
  const result = scopedReport({ provider: "fixture", limits: [
    { id: "selected", scope: { modelId: "current" }, amount: { usedFraction: 0.1 } },
    { id: "other", scope: { modelId: "other" }, amount: { usedFraction: 1 } },
  ] }, { scopeLimits: r => r.limits.map(l => ({ ...l })) }, "current");
  expect(result.limits.map(l => l.id)).toEqual(["selected"]);
  expect(result.allLimits.map(l => l.appliesToCurrentModel)).toEqual([true, false]);
});

test("quota fetch permits read-only POST, rejects inference/rotation and prevents redirects", async () => {
  const calls: string[] = [];
  const fetcher = usageFetch(async (url, init) => {
    calls.push(String(url));
    expect(init.redirect).toBe("error");
    return new Response("{}", { status: 200 });
  }, {});
  await fetcher("https://fixture.invalid/v1internal:fetchAvailableModels", { method: "POST" });
  for (const path of ["/oauth/token", "/v1/messages", "/v1/responses", "/chat/completions", "/models/a:generateContent", "/credits/consume", "/resets/redeem"])
    await expect(fetcher(`https://fixture.invalid${path}`, { method: "POST" })).rejects.toThrow("unsafe_request");
  expect(calls).toHaveLength(1);
});

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "monocode-native-usage-"));
  dirs.push(dir);
  const registry = join(dir, "registry.mjs");
  const utils = join(dir, "node_modules/@oh-my-pi/pi-utils");
  mkdirSync(utils, { recursive: true });
  writeFileSync(join(utils, "package.json"), JSON.stringify({ name: "@oh-my-pi/pi-utils", exports: { "./dirs": "./dirs.mjs", ".": "./env.mjs" } }));
  writeFileSync(join(utils, "env.mjs"), "export const $envExact = name => process.env[name];");
  const catalog = join(dir, "node_modules/@oh-my-pi/pi-catalog");
  mkdirSync(catalog, { recursive: true });
  writeFileSync(join(catalog, "package.json"), JSON.stringify({ name: "@oh-my-pi/pi-catalog", exports: { "./compat/auth": "./auth.mjs", "./compat/providers": "./providers.mjs" } }));
  writeFileSync(join(catalog, "auth.mjs"), "export const authPolicyFor = () => ({oauthTokenEnv:['MONOCODE_QUOTA_FIXTURE_TOKEN']});");
  writeFileSync(join(catalog, "providers.mjs"), "export const providerEntries = () => ({});");
  writeFileSync(join(utils, "dirs.mjs"), `export const resolveProfileEnv = () => {}; export const getAgentDir = () => ${JSON.stringify(dir)}; export const getAgentDbPath = () => ${JSON.stringify(join(dir, "agent.db"))};`);
  writeFileSync(registry, `export function defaultUsageProvider(provider) {
    if (provider === 'unsupported') return;
    return { supports: p => p.credential.type === 'oauth', async fetchUsage(p, ctx) {
      if ('refreshToken' in p.credential) throw Error('refresh token leaked');
      const r = await ctx.fetch('https://fixture.invalid/usage', {headers:{Authorization:'Bearer '+p.credential.accessToken}});
      return r.ok ? await r.json() : null;
    }};
  }
  export const defaultRankingStrategy = () => ({scopeLimits: (r,c) => r.limits.filter(l => !l.scope.modelId || l.scope.modelId === c.modelId)});`);
  return { dir, registry, input: { kind: "omp", registry, agentDir: dir, provider: "anthropic", modelId: "opus", credentialId: 2 } };
}
const nativeReport = () => ({ provider: "anthropic", fetchedAt: 1800000000000, limits: [
  { id: "5h", label: "5 Hour", scope: {}, amount: { usedFraction: 0.2 }, window: { durationMs: 18000000, resetsAt: 1800000600000 } },
  { id: "sonnet", label: "Sonnet", scope: { modelId: "sonnet" }, amount: { usedFraction: 0.9 } },
] });

test("native bridge queries only the selected account and leaves its database unchanged", async () => {
  const { dir, input } = fixture();
  const db = database(join(dir, "agent.db"));
  insert(db, 1); insert(db, 2); db.close();
  const before = readFileSync(join(dir, "agent.db"));
  let calls = 0;
  globalThis.fetch = async (_url, init) => {
    calls++;
    expect(init.headers.Authorization).toBe("Bearer fixture-access-2");
    return Response.json(nativeReport());
  };
  const result = await probe(input);
  expect(calls).toBe(1);
  expect(result.limits).toHaveLength(1);
  expect(result.limits[0].window.durationMs).toBe(18000000);
  expect(result.limits[0].window.resetsAt).toBe(1800000600000);
  expect(readFileSync(join(dir, "agent.db"))).toEqual(before);
});

test("failed/expired/unsupported sources never try another account", async () => {
  const { dir, input } = fixture();
  const db = database(join(dir, "agent.db"));
  insert(db, 1); insert(db, 2, "anthropic", { ...oauth("2"), expires: 1 }); db.close();
  let calls = 0;
  globalThis.fetch = async () => { calls++; return new Response("", { status: 401 }); };
  await expect(probe(input)).rejects.toThrow("expired");
  await expect(probe({ ...input, credentialId: 99 })).rejects.toThrow("account_missing");
  await expect(probe({ ...input, provider: "unsupported" })).rejects.toThrow("unsupported");
  expect(calls).toBe(0);
  await expect(probe({ ...input, credentialId: 1 })).rejects.toThrow("signed_out");
  expect(calls).toBe(1);
});

test("account changes while fetching discard the response", async () => {
  const { dir, input } = fixture();
  const db = database(join(dir, "agent.db"));
  insert(db, 2);
  globalThis.fetch = async () => {
    db.run("UPDATE auth_credentials SET data=? WHERE id=2", [JSON.stringify(oauth("replaced"))]);
    return Response.json(nativeReport());
  };
  await expect(probe(input)).rejects.toThrow("account_changed");
  db.close();
});

test("Pi uses only its selected auth home through the same native adapter", async () => {
  const { dir, input } = fixture();
  writeFileSync(join(dir, "auth.json"), JSON.stringify({ anthropic: oauth("pi-home") }));
  globalThis.fetch = async (_url, init) => {
    expect(init.headers.Authorization).toBe("Bearer fixture-access-pi-home");
    return Response.json(nativeReport());
  };
  expect((await probe({ ...input, kind: "pi", credentialId: undefined })).limits).toHaveLength(1);
  await expect(probe({ ...input, kind: "pi", credentialId: undefined, agentDir: join(dir, "missing") })).rejects.toThrow("signed_out");
});

test("custom endpoint bindings and malformed responses do not become zero quota", async () => {
  const { dir, input } = fixture();
  const db = database(join(dir, "agent.db")); insert(db, 2); db.close();
  let calls = 0;
  globalThis.fetch = async () => { calls++; return Response.json({ provider: "anthropic" }); };
  await expect(probe(input)).rejects.toThrow("response");
  expect(calls).toBe(1);
  writeFileSync(join(dir, "models.yml"), "providers:\n  anthropic:\n    baseUrl: https://custom.example.invalid\n");
  await expect(probe(input)).rejects.toThrow("custom_auth");
  expect(calls).toBe(1);
});

test("explicit homes require explicitly bound environment credentials and never borrow ambient auth", async () => {
  const { input } = fixture();
  const previous = process.env.MONOCODE_QUOTA_FIXTURE_TOKEN;
  process.env.MONOCODE_QUOTA_FIXTURE_TOKEN = "fixture-env-token";
  let calls = 0;
  globalThis.fetch = async (_url, init) => {
    calls++;
    expect(init.headers.Authorization).toBe("Bearer fixture-env-token");
    return Response.json(nativeReport());
  };
  try {
    const unbound = { ...input, credentialId: undefined };
    await expect(probe(unbound)).rejects.toThrow("signed_out");
    expect(calls).toBe(0);
    expect((await probe({ ...unbound, environmentNames: ["MONOCODE_QUOTA_FIXTURE_TOKEN"] })).limits).toHaveLength(1);
    await expect(probe({ ...unbound, credentialId: 99, environmentNames: ["MONOCODE_QUOTA_FIXTURE_TOKEN"] })).rejects.toThrow("account_missing");
    expect(calls).toBe(1);
  } finally {
    if (previous === undefined) delete process.env.MONOCODE_QUOTA_FIXTURE_TOKEN;
    else process.env.MONOCODE_QUOTA_FIXTURE_TOKEN = previous;
  }
});
