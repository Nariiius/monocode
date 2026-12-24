import type { Catalog } from "@/features/connection/ConnectionProvider";
import {
  selectedWorkspace,
  type MobileSelection,
} from "@/features/connection/selection";
import type { FinishedSession } from "@/features/sessions/activityStore";
import type { SessionSummary } from "@/features/workspace/types";

const MAX_ROWS = 4;
const RECENT_MS = 15 * 60_000;

function clip(text: string, limit: number) {
  return text.length > limit ? [...text].slice(0, limit).join("") : text;
}

export function liveActivitySnapshot(
  desktopID: string | null,
  connected: boolean,
  catalog: Catalog,
  selection: MobileSelection | null,
  working: readonly SessionSummary[],
  recentlyEnded: readonly FinishedSession[],
  now = Date.now(),
) {
  const empty = { desktopID, connected, current: null, activeSessionIDs: [], visibleSessionIDs: [] };
  if (!desktopID) return empty;

  const { projects, sessions } = selectedWorkspace(catalog, selection);
  const visibleSessionIDs = sessions.map((session) => session.id);
  if (!connected) return { ...empty, visibleSessionIDs };

  const byID = new Map(sessions.map((session) => [session.id, session]));
  const active = working.filter((session) => byID.has(session.id));
  const attentionCount = active.filter((session) => session.waiting).length;
  const ended = recentlyEnded.flatMap(({ session, at }) => {
    const latest = byID.get(session.id);
    return latest && !latest.busy && !latest.waiting && now - at < RECENT_MS ? [latest] : [];
  });
  const ordered = [
    ...active.filter((session) => session.waiting === "approval"),
    ...active.filter((session) => session.waiting === "question"),
    ...active.filter((session) => !session.waiting),
    ...ended,
  ];
  const activeSessionIDs = active.map((session) => session.id);
  const activeIDs = new Set(activeSessionIDs);
  const rows = ordered.slice(0, MAX_ROWS).map((session) => {
    const latest = byID.get(session.id) ?? session;
    const project = catalog.projects.find((entry) => entry.id === session.projectId);
    const projectId = encodeURIComponent(session.projectId);
    const sessionID = encodeURIComponent(session.id);
    const url = projects.some((entry) => entry.id === session.projectId)
      ? `monocode:///project/${projectId}/session/${sessionID}`
      : `monocode:///session?projectId=${projectId}&sessionId=${sessionID}`;
    return {
      sessionID: session.id,
      title: clip(latest.title || "Session", 100),
      project: clip(project?.name ?? "", 36),
      phase: activeIDs.has(session.id) ? session.waiting ?? "running" : "ended",
      url,
    };
  });
  return {
    desktopID,
    connected,
    activeSessionIDs,
    visibleSessionIDs,
    current: rows.length ? { rows, activeCount: active.length, attentionCount } : null,
  };
}
