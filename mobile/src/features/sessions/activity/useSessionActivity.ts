import { useIsFocused } from "expo-router";
import { useOffline } from "@/features/connection/ConnectionNotice";
import { makeCommandId } from "@/features/connection/commandId";
import { useCallback, useEffect, useRef, useState } from "react";

import {
  useCapability,
  useConnection,
} from "@/features/connection/ConnectionProvider";

export type ActivityTask = {
  id: string | null;
  text: string;
  status:
    | "pending"
    | "in_progress"
    | "completed"
    | "blocked"
    | "abandoned"
    | "cancelled";
  blocker: string | null;
  details: string | null;
  phase: string | null;
};

export type ActivityPlan =
  | {
      available: false;
      reason: string;
    }
  | {
      available: true;
      editable: boolean;
      explanation: string;
      currentPhase: string | null;
      currentTask: string | null;
      items: ActivityTask[];
      phases: { name: string; tasks: ActivityTask[] }[];
      counts: { done: number; total: number };
    };

export type ActivityBackground = {
  available: boolean;
  reason?: string;
  tasks: {
    id: string;
    description: string;
    agent: boolean;
    command: string | null;
    startedAt: number;
  }[];
  cancelNote?: string;
};

export type QueuedMessage = {
  id: string;
  text: string;
  attachments: number;
  mode: string | null;
  steer: boolean;
  sentAt: number | null;
  error: string | null;
  canEdit: boolean;
  canRemove: boolean;
  canReorder: boolean;
};

export type ActivityQueue = {
  available: boolean;
  reason?: string;
  revision: number;
  paused: boolean;
  userPaused: boolean;
  sendingId: string | null;
  next: { label: string; canSteer: boolean; alternate: string };
  preference: "steer" | "queue";
  items: QueuedMessage[];
};

export type SessionActivity = {
  revision: string;
  busy: boolean;
  plan: ActivityPlan;
  background: ActivityBackground;
  queue: ActivityQueue;
};

const IDLE: SessionActivity = {
  revision: "",
  busy: false,
  plan: { available: false, reason: "This session has no task list yet" },
  background: { available: false, reason: "", tasks: [] },
  queue: {
    available: false,
    reason: "",
    revision: 0,
    paused: false,
    userPaused: false,
    sendingId: null,
    next: { label: "Queue", canSteer: false, alternate: "Steer" },
    preference: "queue",
    items: [],
  },
};

/** While the session runs, the phone looks often; at rest, only while open. */
const LIVE = 1500;
const OPEN = 5000;

/**
 * Plan, background work and the outgoing queue, polled with a `since` revision
 * so a quiet session costs one line. Queue actions refetch straight away.
 */
type ActivityContext = {
  target: string;
  active: boolean;
  ready: boolean;
  revision: string;
  sequence: number;
  inflight: number;
  retry: ReturnType<typeof setTimeout> | null;
};

export function useSessionActivity(
  conversationId: string | null,
  open: boolean,
) {
  const { command, pairing } = useConnection();
  const supported = useCapability("session.activity.v1");
  const offline = useOffline();
  const focused = useIsFocused();
  const target = `${pairing?.desktop.fingerprint ?? ""}:${conversationId ?? ""}`;
  const live = supported && !!conversationId && focused && !offline;
  const [snapshot, setSnapshot] = useState({
    target: "",
    activity: IDLE,
    ready: false,
  });
  const [error, setError] = useState<string | null>(null);
  const context = useRef<ActivityContext>({
    target: "",
    active: false,
    ready: false,
    revision: "",
    sequence: 0,
    inflight: 0,
    retry: null,
  });
  const mutations = useRef(new Map<string, string>());
  const activity = snapshot.target === target ? snapshot.activity : IDLE;
  const refresh = useCallback(
    async function readActivity(): Promise<void> {
      const current = context.current;
      if (!live || !current.active || current.target !== target) return;
      if (current.retry) clearTimeout(current.retry);
      current.retry = null;
      const sequence = ++current.sequence;
      current.inflight++;
      try {
        const reply = await command<
          SessionActivity & { unchanged?: boolean; loading?: boolean }
        >("session.activity", {
          conversationId,
          ...(current.revision ? { since: current.revision } : {}),
        });
        if (
          !current.active ||
          current !== context.current ||
          current.sequence !== sequence ||
          !reply
        )
          return;
        if (reply.loading) {
          current.ready = false;
          setSnapshot((previous) => ({ ...previous, ready: false }));
          current.retry = setTimeout(() => void readActivity(), 500);
          return;
        }
        if (
          !reply.unchanged &&
          (!reply.queue || !reply.plan || !reply.background)
        )
          throw new Error(
            "Update Monocode on your desktop to view session activity.",
          );
        current.ready = true;
        setError(null);
        if (!reply.unchanged) current.revision = reply.revision;
        setSnapshot((previous) => ({
          target,
          activity: reply.unchanged ? previous.activity : reply,
          ready: true,
        }));
      } catch (reason) {
        if (
          current.active &&
          current === context.current &&
          current.sequence === sequence
        ) {
          current.ready = false;
          setSnapshot((previous) => ({ ...previous, ready: false }));
          setError(reason instanceof Error ? reason.message : String(reason));
        }
      } finally {
        current.inflight--;
      }
    },
    [command, conversationId, live, target],
  );
  useEffect(() => {
    const current: ActivityContext = {
      target,
      active: live,
      ready: false,
      revision: "",
      sequence: 0,
      inflight: 0,
      retry: null,
    };
    context.current = current;
    queueMicrotask(() => {
      if (!current.active) return;
      setSnapshot((previous) => ({ ...previous, ready: false }));
      void refresh();
    });
    return () => {
      current.active = false;
      if (current.retry) clearTimeout(current.retry);
    };
  }, [live, target, refresh]);
  const busy = activity.busy;
  const queued = activity.queue.items.length;
  useEffect(() => {
    if (!live || (!open && !busy && queued === 0)) return;
    const timer = setInterval(
      () => {
        if (!context.current.inflight) void refresh();
      },
      busy || queued > 0 ? LIVE : OPEN,
    );
    return () => clearInterval(timer);
  }, [live, open, busy, queued, refresh]);
  const ready = live && snapshot.target === target && snapshot.ready;
  const act = useCallback(
    async (method: string, params: object) => {
      if (!live || !context.current.ready || context.current.target !== target)
        throw new Error(
          "Reconnect and wait for the queue to refresh before changing it.",
        );
      const input = {
        ...params,
        conversationId,
        expectedRevision: activity.queue.revision,
      };
      const signature = JSON.stringify([target, method, input]);
      const id = mutations.current.get(signature) ?? makeCommandId();
      mutations.current.set(signature, id);
      try {
        await command(method, input, id);
        mutations.current.delete(signature);
        context.current.revision = "";
        await refresh();
      } catch (reason) {
        if (reason instanceof Error && reason.message.startsWith("conflict:")) {
          context.current.revision = "";
          await refresh();
        }
        throw reason;
      }
    },
    [live, target, conversationId, activity.queue.revision, command, refresh],
  );
  return {
    activity,
    refresh,
    act,
    supported,
    ready,
    error: offline
      ? "Reconnect to your desktop to see current activity."
      : error,
  };
}
