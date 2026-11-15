import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  useCompletions,
  type CompletionReply,
} from "@/features/sessions/completions/useCompletions";
const app = vi.hoisted(() => ({ command: vi.fn(), offline: false }));
vi.mock("@/features/connection/ConnectionProvider", () => ({
  useCapability: () => true,
  useConnection: () => ({ command: app.command }),
}));
vi.mock("@/features/connection/ConnectionNotice", () => ({
  useOffline: () => app.offline,
}));
let reply: CompletionReply;
function Read({ text }: { text: string }) {
  reply = useCompletions({ projectId: "project" }, text, text.length);
  return null;
}
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.useFakeTimers();
  app.command.mockReset();
  app.offline = false;
  host = document.createElement("div");
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.useRealTimers();
});
const result = (revision: string, loading = false) => ({
  token: { trigger: "/", query: "", start: 0, end: 1 },
  items: [],
  revision,
  truncated: false,
  loading,
});
it("collects Pi/Omp commands once asynchronous discovery finishes", async () => {
  app.command
    .mockResolvedValueOnce(result("loading", true))
    .mockResolvedValue(result("ready"));
  await act(async () => root.render(<Read text="/" />));
  await act(async () => vi.advanceTimersByTimeAsync(150));
  expect(reply.revision).toBe("loading");
  await act(async () => vi.advanceTimersByTimeAsync(500));
  expect(reply.revision).toBe("ready");
  await act(async () => vi.advanceTimersByTimeAsync(1000));
  expect(app.command).toHaveBeenCalledTimes(2);
});
it("drops a slow response when the caret's token changes", async () => {
  let finish!: (value: ReturnType<typeof result>) => void;
  app.command
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    )
    .mockResolvedValue(result("new"));
  await act(async () => root.render(<Read text="/" />));
  await act(async () => vi.advanceTimersByTimeAsync(150));
  await act(async () => root.render(<Read text="/new" />));
  await act(async () => vi.advanceTimersByTimeAsync(150));
  await act(async () => finish(result("stale", true)));
  expect(reply.revision).toBe("new");
  await act(async () => vi.advanceTimersByTimeAsync(1000));
  expect(app.command).toHaveBeenCalledTimes(2);
});
it("cancels command polling on disconnect", async () => {
  app.command.mockResolvedValue(result("loading", true));
  await act(async () => root.render(<Read text="/" />));
  await act(async () => vi.advanceTimersByTimeAsync(150));
  app.offline = true;
  await act(async () => root.render(<Read text="/" />));
  await act(async () => vi.advanceTimersByTimeAsync(1000));
  expect(app.command).toHaveBeenCalledTimes(1);
  expect(reply.items).toEqual([]);
});
