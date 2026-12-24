import { expect, it } from "vitest";

import type { Catalog } from "@/features/connection/ConnectionProvider";
import { liveActivitySnapshot } from "@/features/notifications/liveActivitySnapshot";
import type { SessionSummary } from "@/features/workspace/types";

function session(id: string, fields: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id, projectId: "repo", title: id, harness: "codex", model: "",
    branch: "", updatedAt: 1, busy: true, ...fields,
  };
}

const selection = { projectIds: ["repo"], monoIds: ["assistant"] };
const catalog = (...sessions: SessionSummary[]): Catalog => ({
  projects: [
    {
      id: "repo", name: "Monocode", path: "/repo", machine: "Desktop",
      branch: "", color: "", additions: 0, deletions: 0,
    },
    {
      id: "other/repo", name: "Other repo", path: "/other", machine: "Desktop",
      branch: "", color: "", additions: 0, deletions: 0,
    },
  ],
  monos: [],
  sessions,
});

it("shows approval, input, working and recently ended rows together", () => {
  const working = session("running");
  const input = session("needs input", { projectId: "other/repo", monoId: "assistant", waiting: "question" });
  const approval = session("review", { busy: false, waiting: "approval" });
  const hidden = session("hidden", { projectId: "private", waiting: "approval" });
  const ended = session("ended", { busy: false });
  const old = session("old", { busy: false });
  const snapshot = liveActivitySnapshot(
    "desktop", true, catalog(working, input, approval, hidden, ended, old), selection,
    [working, input, approval, hidden],
    [{ session: ended, at: 999_000 }, { session: old, at: 10_000 }],
    1_000_000,
  );

  expect(snapshot.current).toEqual({
    activeCount: 3,
    attentionCount: 2,
    rows: [
      { sessionID: "review", title: "review", phase: "approval", project: "Monocode", url: "monocode:///project/repo/session/review" },
      { sessionID: "needs input", title: "needs input", phase: "question", project: "Other repo", url: "monocode:///session?projectId=other%2Frepo&sessionId=needs%20input" },
      { sessionID: "running", title: "running", phase: "running", project: "Monocode", url: "monocode:///project/repo/session/running" },
      { sessionID: "ended", title: "ended", phase: "ended", project: "Monocode", url: "monocode:///project/repo/session/ended" },
    ],
  });
  expect(snapshot.activeSessionIDs).toEqual(["running", "needs input", "review"]);
});

it("caps the card at four rows while counting every active session", () => {
  const active = Array.from({ length: 6 }, (_, i) =>
    session(`session-${i}`, i === 5 ? { waiting: "question" } : {}),
  );
  const snapshot = liveActivitySnapshot("desktop", true, catalog(...active), selection, active, []);

  expect(snapshot.current?.activeCount).toBe(6);
  expect(snapshot.current?.attentionCount).toBe(1);
  expect(snapshot.current?.rows.map((row) => row.sessionID)).toEqual([
    "session-5", "session-0", "session-1", "session-2",
  ]);
});

it("can finish with known ended rows while excluding deselected sessions", () => {
  const ended = session("visible", { busy: false });
  const hidden = session("hidden", { projectId: "private", busy: false });
  const snapshot = liveActivitySnapshot(
    "desktop", true, catalog(ended, hidden), selection, [],
    [{ session: ended, at: 1000 }, { session: hidden, at: 1000 }], 1001,
  );
  expect(snapshot.activeSessionIDs).toEqual([]);
  expect(snapshot.current?.activeCount).toBe(0);
  expect(snapshot.current?.rows.map((row) => row.sessionID)).toEqual(["visible"]);
});

it("does not start from a cached catalog and can distinguish inactivity from removal", () => {
  const visible = session("visible");
  const hidden = session("hidden", { projectId: "private" });
  const sessions = catalog(visible, hidden);
  expect(liveActivitySnapshot("desktop", false, sessions, selection, [visible, hidden], [])).toMatchObject({
    current: null,
    visibleSessionIDs: ["visible"],
  });
  expect(liveActivitySnapshot("desktop", true, sessions, selection, [], [])).toMatchObject({
    current: null,
    visibleSessionIDs: ["visible"],
  });
  expect(liveActivitySnapshot(null, false, sessions, selection, [visible], []).visibleSessionIDs).toEqual([]);
});

it("waits for the activity tracker to publish a completed turn before ending the card", () => {
  const working = session("visible");
  const ended = { ...working, busy: false };
  const previous = liveActivitySnapshot("desktop", true, catalog(ended), selection, [working], []);
  expect(previous.current?.rows[0]?.phase).toBe("running");

  const current = liveActivitySnapshot(
    "desktop", true, catalog(ended), selection, [], [{ session: ended, at: 1 }], 2,
  );
  expect(current.current?.rows[0]?.phase).toBe("ended");
  expect(current.activeSessionIDs).toEqual([]);
});

it("preserves Unicode when shortening a session title for ActivityKit", () => {
  const title = "a".repeat(99) + "🛠";
  const active = session("long-title", { title: title + " extra text" });
  const snapshot = liveActivitySnapshot("desktop", true, catalog(active), selection, [active], []);
  expect(snapshot.current?.rows[0]?.title).toBe(title);
});
