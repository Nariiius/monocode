import { afterEach, describe, expect, it, vi } from "vitest";
import type { Catalog, Conversation } from "../src/features/connection/ConnectionProvider";

afterEach(() => { vi.unstubAllEnvs(); vi.resetModules(); });
describe("local mobile demo", () => {
  it("cannot enable demo mode in a release bundle", async () => {
    vi.stubEnv("EXPO_PUBLIC_DEMO_MODE", "1");
    expect((await import("../src/features/connection/demo/config")).DEMO_MODE).toBe(false);
  });
  it("provides projects, sessions and a conversation without a network address", async () => {
    const { demoRequest, demoPairing } = await import("../src/features/connection/demo/workspace");
    const catalog = await demoRequest<Catalog>("workspace.list");
    expect(demoPairing.desktop.addresses).toEqual([]);
    expect(catalog.projects.length).toBeGreaterThan(1);
    for (const session of catalog.sessions) {
      expect(catalog.projects.some(p => p.id === session.projectId)).toBe(true);
      const chat = await demoRequest<Conversation>("conversation.read", { conversationId: session.id });
      expect(chat.turns?.length).toBeGreaterThan(0);
      expect(chat.messages.some(m => m.role === "assistant")).toBe(true);
    }
    catalog.projects.length = 0;
    expect((await demoRequest<Catalog>("workspace.list")).projects.length).toBeGreaterThan(1);
  });
  it("lets a reviewer create a session and send a demo message", async () => {
    const { demoRequest } = await import("../src/features/connection/demo/workspace");
    const { sessionId } = await demoRequest<{ sessionId: string }>("session.start",
      { projectId: "demo-monocode", text: "Try a new chat" });
    await demoRequest("conversation.send", { conversationId: sessionId, text: "Hello" });
    const chat = await demoRequest<Conversation>("conversation.read", { conversationId: sessionId });
    expect(chat.messages.some(m => m.role === "user" && m.text === "Hello")).toBe(true);
    expect(chat.messages.at(-1)?.text).toContain("No request was sent");
  });
  it("advertises every capability and answers usage, limits and previews", async () => {
    const { demoRequest, demoCapabilities } = await import("../src/features/connection/demo/workspace");
    const catalog = await demoRequest<Catalog & { capabilities?: string[] }>("workspace.list");
    expect(catalog.capabilities).toEqual(demoCapabilities);
    const usage = await demoRequest<{
      summary: { totalTokens: number };
      days: unknown[];
      options: { projects: { projectId: string | null }[] };
      cost: { kind: string };
    }>("usage.report", { period: "7d" });
    expect(usage.summary.totalTokens).toBeGreaterThan(0);
    expect(usage.days).toHaveLength(7);
    expect(usage.options.projects.length).toBeGreaterThan(0);
    expect(usage.cost.kind).toBe("api-equivalent-estimate");
    const limits = await demoRequest<{ rows: { tone: string; meters: unknown[] }[] }>("limits.list");
    expect(limits.rows.map((row) => row.tone)).toEqual(["ready", "low", "unsupported"]);
    expect(limits.rows[2]!.meters).toEqual([]);
    const preview = await demoRequest<{ kind: string; supported: boolean; rendered?: { svg: string } | null }>(
      "project.preview",
      { projectId: "demo-monocode", path: "previews/diagram.mmd" },
    );
    expect(preview.kind).toBe("mermaid");
    expect(preview.supported).toBe(true);
    expect(preview.rendered?.svg).toContain("<svg");
    const chunk = await demoRequest<{ data: string; total: number; offset: number }>("project.fileChunk", {
      projectId: "demo-monocode", path: "previews/table.csv", offset: 0, length: 4096, etag: "x",
    });
    expect(chunk.total).toBeGreaterThan(0);
    expect(atob(chunk.data)).toContain("name,tokens,cost");
  });
  it("refuses unsupported desktop actions", async () => {
    const { demoRequest } = await import("../src/features/connection/demo/workspace");
    await expect(demoRequest("project.push")).rejects.toThrow("unavailable in the local demo");
  });
});
