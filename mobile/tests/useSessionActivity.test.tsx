import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  useSessionActivity,
  type SessionActivity,
} from "@/features/sessions/activity/useSessionActivity";
const app = vi.hoisted(() => ({
  command: vi.fn(),
  offline: false,
  focused: true,
}));
vi.mock("expo-router", () => ({ useIsFocused: () => app.focused }));
vi.mock("@/features/connection/ConnectionNotice", () => ({
  useOffline: () => app.offline,
}));
vi.mock("@/features/connection/ConnectionProvider", () => ({
  useCapability: () => true,
  useConnection: () => ({
    command: app.command,
    pairing: { desktop: { fingerprint: "desktop" } },
  }),
}));
const activity = (revision = 1, busy = false): SessionActivity => ({
  revision: `activity-${revision}`,
  busy,
  plan: { available: false, reason: "No plan" },
  background: { available: false, tasks: [] },
  queue: {
    available: true,
    revision,
    paused: false,
    userPaused: false,
    sendingId: null,
    preference: "queue",
    next: { label: "Queue", alternate: "Steer", canSteer: true },
    items: [],
  },
});
let result: ReturnType<typeof useSessionActivity>;
function Read({
  id = "session",
  open = false,
}: {
  id?: string;
  open?: boolean;
}) {
  result = useSessionActivity(id, open);
  return null;
}
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.useFakeTimers();
  app.offline = false;
  app.focused = true;
  app.command.mockReset();
  app.command.mockResolvedValue(activity());
  root = createRoot(document.createElement("div"));
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.useRealTimers();
});
const render = async (props: { id?: string; open?: boolean } = {}) => {
  await act(async () => root.render(<Read {...props} />));
};
it("polls busy sessions with since and stops when the screen loses focus", async () => {
  app.command
    .mockResolvedValueOnce(activity(1, true))
    .mockResolvedValue({ unchanged: true, revision: "activity-1" });
  await render();
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  expect(app.command).toHaveBeenLastCalledWith("session.activity", {
    conversationId: "session",
    since: "activity-1",
  });
  expect(result.activity.busy).toBe(true);
  app.focused = false;
  await render();
  await act(async () => vi.advanceTimersByTimeAsync(10_000));
  expect(app.command).toHaveBeenCalledTimes(2);
  expect(result.ready).toBe(false);
});
it("reads an idle closed session once, and an open sheet every five seconds", async () => {
  await render();
  await act(async () => vi.advanceTimersByTimeAsync(10_000));
  expect(app.command).toHaveBeenCalledTimes(1);
  await render({ open: true });
  await act(async () => vi.advanceTimersByTimeAsync(5000));
  expect(app.command).toHaveBeenCalledTimes(2);
});
it("retries a loading desktop view without publishing an incomplete snapshot", async () => {
  app.command
    .mockResolvedValueOnce({ loading: true })
    .mockResolvedValue(activity());
  await render();
  expect(result.ready).toBe(false);
  expect(result.activity.queue.available).toBe(false);
  await act(async () => vi.advanceTimersByTimeAsync(500));
  expect(result.ready).toBe(true);
});
it("keeps one queue command ID after a lost reply", async () => {
  let failed = false;
  app.command.mockImplementation(async (method: string) => {
    if (method === "session.activity") return activity();
    if (!failed) {
      failed = true;
      throw new Error("Connection lost");
    }
    return {};
  });
  await render();
  await act(async () => {
    await expect(result.act("session.queue.pause", {})).rejects.toThrow(
      "Connection lost",
    );
  });
  await act(async () => result.act("session.queue.pause", {}));
  const mutations = app.command.mock.calls.filter(
    (call) => call[0] === "session.queue.pause",
  );
  expect(mutations[0][2]).toBe(mutations[1][2]);
  expect(mutations[0][1].expectedRevision).toBe(1);
});
it("refreshes a queue conflict without automatically repeating the edit", async () => {
  app.command
    .mockResolvedValueOnce(activity(1))
    .mockRejectedValueOnce(new Error("conflict: Queue changed"))
    .mockResolvedValue(activity(2));
  await render();
  await act(async () => {
    await expect(
      result.act("session.queue.edit", { id: "item", text: "My draft" }),
    ).rejects.toThrow("conflict");
  });
  expect(result.activity.queue.revision).toBe(2);
  expect(
    app.command.mock.calls.filter((call) => call[0] === "session.queue.edit"),
  ).toHaveLength(1);
});
it("requires a new snapshot after reconnect before enabling mutations", async () => {
  await render();
  app.offline = true;
  await render();
  await expect(result.act("session.queue.pause", {})).rejects.toThrow(
    "Reconnect",
  );
  let finish!: (value: SessionActivity) => void;
  app.command.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  app.offline = false;
  await render();
  expect(result.ready).toBe(false);
  await expect(result.act("session.queue.pause", {})).rejects.toThrow(
    "refresh",
  );
  await act(async () => finish(activity(2)));
  expect(result.ready).toBe(true);
});
