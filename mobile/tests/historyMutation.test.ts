import { describe, expect, it, vi } from "vitest";
import { createHistoryMutator } from "@/features/sessions/historyMutation";

describe("history operation delivery", () => {
  it("keeps one command ID while the desktop job is pending", async () => {
    const command = vi
      .fn()
      .mockResolvedValueOnce({ pending: true })
      .mockResolvedValueOnce({ pending: true })
      .mockResolvedValue({ sessionId: "child", result: "branched" });
    const next = vi.fn(() => "one-id");
    const mutate = createHistoryMutator(command, next);
    expect(await mutate("session.edit", { text: "replacement" })).toEqual({
      sessionId: "child",
      result: "branched",
    });
    expect(command.mock.calls.map((call) => call[2])).toEqual([
      "one-id",
      "one-id",
      "one-id",
    ]);
    expect(next).toHaveBeenCalledTimes(1);
  });
  it("reuses the command after a lost reply and retires it after success", async () => {
    const command = vi
      .fn()
      .mockRejectedValueOnce(new Error("Connection lost"))
      .mockResolvedValue({ sessionId: "child" });
    const next = vi
      .fn()
      .mockReturnValueOnce("first")
      .mockReturnValueOnce("second");
    const mutate = createHistoryMutator(command, next);
    await expect(mutate("session.fork", {})).rejects.toThrow("Connection lost");
    await mutate("session.fork", {});
    await mutate("session.fork", {});
    expect(command.mock.calls.map((call) => call[2])).toEqual([
      "first",
      "first",
      "second",
    ]);
  });
});
