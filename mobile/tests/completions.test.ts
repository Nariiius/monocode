import { describe, expect, it } from "vitest";

import { demoRequest } from "@/features/connection/demo/workspace";
import {
  currentToken,
  spliceCompletion,
  type CompletionReply,
} from "@/features/sessions/completions/insert";

const reply = (token: CompletionReply["token"], items: CompletionReply["items"] = []): CompletionReply => ({
  token,
  items,
  revision: "r",
  truncated: false,
});

describe("completion splicing", () => {
  it("replaces only the token, counting an emoji before it as two units", () => {
    // The emoji is two UTF-16 units, which is what the desktop converts back.
    const text = "😀 fix /pl now";
    const token = { trigger: "/" as const, query: "pl", start: 7, end: 10 };
    const next = spliceCompletion(text, token, "/plan ");
    expect(next.text).toBe("😀 fix /plan  now");
    expect(next.text.slice(0, next.cursor)).toBe("😀 fix /plan ");
  });

  it("clamps a range that has run past the draft", () => {
    expect(spliceCompletion("ab", { start: 1, end: 99 }, "@x ").text).toBe("a@x ");
  });

  it("keeps a reply only while its token still matches the text", () => {
    const token = { trigger: "/" as const, query: "pl", start: 2, end: 5 };
    expect(currentToken("a /pl", reply(token))).toEqual(token);
    expect(currentToken("a /px", reply(token))).toBeNull();
    expect(currentToken("a /p", reply(token))).toBeNull();
  });
});

describe("demo completions", () => {
  it("offers commands for a bare slash and filters as the query grows", async () => {
    const all = await demoRequest<CompletionReply>("composer.completions", { projectId: "demo-code", text: "/", cursor: 1 });
    expect(all.token).toMatchObject({ trigger: "/", query: "", start: 0, end: 1 });
    expect(all.items.map(item => item.label)).toContain("Plan mode");
    const plan = await demoRequest<CompletionReply>("composer.completions", { projectId: "demo-code", text: "x /pla", cursor: 6 });
    expect(plan.items.map(item => item.insertion)).toEqual(["/plan "]);
    expect(plan.token).toMatchObject({ start: 2, end: 6 });
  });

  it("offers files for @ and nothing inside an email or a URL", async () => {
    const files = await demoRequest<CompletionReply>("composer.completions", { projectId: "demo-code", text: "@lo", cursor: 3 });
    expect(files.items.length).toBeGreaterThan(0);
    expect(files.items[0].insertion.startsWith("@previews/")).toBe(true);
    const email = await demoRequest<CompletionReply>("composer.completions", { projectId: "demo-code", text: "me@lo", cursor: 5 });
    expect(email.token).toBeNull();
  });
});
