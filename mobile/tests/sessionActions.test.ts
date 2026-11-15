import { describe, expect, it } from "vitest";
import { demoRequest } from "@/features/connection/demo/workspace";
import type { Conversation } from "@/features/connection/ConnectionProvider";
import type { SessionActions } from "@/features/sessions/SessionMessageActions";

const actions = (id: string) =>
  demoRequest<SessionActions>("session.actions", { conversationId: id });
const create = async () =>
  (
    await demoRequest<{ sessionId: string }>("session.start", {
      projectId: "demo-monocode",
      text: "Original prompt",
    })
  ).sessionId;

describe("demo history actions", () => {
  it("offers edit for user messages and fork for answers", async () => {
    const state = await actions("demo-sidebar");
    expect(state.fork.allowed).toBe(true);
    expect(state.messages.find((m) => m.role === "user")?.edit.allowed).toBe(
      true,
    );
    expect(state.messages.find((m) => m.role === "agent")?.fork.allowed).toBe(
      true,
    );
    expect(state.retry.allowed).toBe(false);
  });
  it("forks once on a repeated delivery and preserves source history", async () => {
    const id = await create();
    const before = await demoRequest<Conversation>("conversation.read", {
      conversationId: id,
    });
    const state = await actions(id);
    const params = { conversationId: id, expectedRevision: state.revision };
    const first = await demoRequest<{ sessionId: string }>(
      "session.fork",
      params,
      "fork-once",
    );
    expect(await demoRequest("session.fork", params, "fork-once")).toEqual(
      first,
    );
    await demoRequest("conversation.send", {
      conversationId: first.sessionId,
      text: "Child only",
    });
    expect(
      await demoRequest("conversation.read", { conversationId: id }),
    ).toEqual(before);
  });
  it("replaces the selected user message, removes later turns and rejects stale actions", async () => {
    const id = await create();
    await demoRequest("conversation.send", {
      conversationId: id,
      text: "Later message",
    });
    const state = await actions(id);
    const target = state.messages.find((m) => m.role === "user")!;
    const params = {
      conversationId: id,
      expectedRevision: state.revision,
      messageId: target.messageId,
      userIndex: target.userIndex,
      hash: target.hash,
      userCount: state.userCount,
      text: "Replacement 👋",
    };
    expect(await demoRequest("session.edit", params, "edit-once")).toEqual({
      sessionId: id,
      result: "rewound",
    });
    const after = await demoRequest<Conversation>("conversation.read", {
      conversationId: id,
    });
    expect(
      after.messages.filter((m) => m.role === "user").map((m) => m.text),
    ).toEqual(["Replacement 👋"]);
    expect(after.turns).toHaveLength(1);
    await expect(demoRequest("session.edit", params)).rejects.toThrow(
      "conflict",
    );
    expect(await demoRequest("session.edit", params, "edit-once")).toEqual({
      sessionId: id,
      result: "rewound",
    });
  });
  it("refuses a stale message hash even when the row ID and revision match", async () => {
    const id = await create();
    const state = await actions(id);
    const target = state.messages[0]!;
    await expect(
      demoRequest("session.edit", {
        conversationId: id,
        expectedRevision: state.revision,
        messageId: target.messageId,
        hash: "wrong",
        userCount: state.userCount,
        userIndex: target.userIndex,
        text: "Wrong",
      }),
    ).rejects.toThrow("conflict");
  });
});
