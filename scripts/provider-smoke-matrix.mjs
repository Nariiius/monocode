#!/usr/bin/env node
// Provider lifecycle smoke matrix (NFR-016): for every supported CLI,
// report whether the binary exists on PATH and whether `--version`
// answers within a timeout. This is a report, not a gate: missing CLIs are
// honest rows, and only `--strict` turns incompleteness into exit code 1.
// It never starts an inference session or touches credentials.
import { spawnSync } from "node:child_process";
import { accessSync, constants } from "node:fs";
import { delimiter, join } from "node:path";

const PROVIDERS = [
  { id: "codex", label: "Codex", binaries: ["codex"], versionArgs: ["--version"] },
  { id: "claude", label: "Claude Code", binaries: ["claude"], versionArgs: ["--version"] },
  { id: "cursor", label: "Cursor", binaries: ["cursor-agent", "agent"], versionArgs: ["--version"] },
  { id: "antigravity", label: "Antigravity", binaries: ["agy"], versionArgs: ["--version"] },
  { id: "kiro", label: "Kiro", binaries: ["kiro-cli"], versionArgs: ["--version"] },
  { id: "omp", label: "Oh My Pi", binaries: ["omp"], versionArgs: ["--version"] },
  { id: "opencode", label: "OpenCode", binaries: ["opencode"], versionArgs: ["--version"] },
  { id: "pi", label: "Pi", binaries: ["pi"], versionArgs: ["--version"] },
  { id: "grok", label: "Grok Build", binaries: ["grok"], versionArgs: ["--version"] },
];

const TIMEOUT_MS = 6000;

function findOnPath(name) {
  const pathEnv = process.env.PATH ?? "";
  const candidates = process.platform === "win32" ? [name, `${name}.exe`, `${name}.cmd`] : [name];
  for (const dir of pathEnv.split(delimiter)) {
    if (!dir) continue;
    for (const candidate of candidates) {
      const full = join(dir, candidate);
      try {
        accessSync(full, constants.X_OK);
        return full;
      } catch {
        // keep searching
      }
    }
  }
  return null;
}

function probe(provider) {
  for (const binary of provider.binaries) {
    const resolved = findOnPath(binary);
    if (!resolved) continue;
    const result = spawnSync(resolved, provider.versionArgs, {
      timeout: TIMEOUT_MS,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    if (result.error?.code === "ETIMEDOUT") {
      return { id: provider.id, label: provider.label, binary, path: resolved, status: "timeout", version: null };
    }
    const firstLine = `${result.stdout ?? ""}\n${result.stderr ?? ""}`
      .split("\n")
      .map((line) => line.trim())
      .find(Boolean);
    return {
      id: provider.id,
      label: provider.label,
      binary,
      path: resolved,
      status: firstLine ? "ok" : "present-no-version-output",
      version: firstLine ?? null,
    };
  }
  return { id: provider.id, label: provider.label, binary: provider.binaries[0], path: null, status: "missing", version: null };
}

const strict = process.argv.includes("--strict");
const rows = PROVIDERS.map(probe);
const summary = {
  total: rows.length,
  ok: rows.filter((r) => r.status === "ok").length,
  present: rows.filter((r) => r.status.startsWith("present")).length,
  missing: rows.filter((r) => r.status === "missing").length,
  timeout: rows.filter((r) => r.status === "timeout").length,
};
console.log(JSON.stringify({ generated: new Date().toISOString(), providers: rows, summary }, null, 2));
if (strict && summary.missing > 0) {
  process.exit(1);
}
