import { useCallback, useEffect, useRef, useState } from "react";

import { useCapability, useConnection } from "@/features/connection/ConnectionProvider";

export type LimitMeter = {
  id: string;
  label: string;
  windowLabel: string;
  unit: string;
  used: number | null;
  limit: number | null;
  remaining: number | null;
  usedPercent: number | null;
  remainingPercent: number | null;
  resetsAt: number | null;
  resetLabel: string;
  shared: boolean;
  tier: string | null;
};
export type LimitTone =
  | "ready"
  | "low"
  | "exhausted"
  | "checking"
  | "unavailable"
  | "unsupported";
export type LimitRow = {
  provider: string;
  providerLabel: string;
  accountId: string;
  accountLabel: string;
  tone: LimitTone;
  statusLabel: string;
  detail: string | null;
  fetching: boolean;
  error: string | null;
  updatedAt: number;
  identity: { email: string | null; plan: string | null };
  showRemaining: boolean;
  meters: LimitMeter[];
  local: {
    tokens: number;
    requests: number;
    costUsd: number | null;
    periodDays: number;
  };
};
type LimitsResponse = { generatedAt: number; rows: LimitRow[] };

/** Every provider/account card the desktop's Limits screen shows. Pulling to
 *  refresh asks the desktop for a fresh quota probe; it waits for it briefly. */
export function useLimits(enabled: boolean) {
  const { command } = useConnection();
  const supported = useCapability("limits.v1");
  const [state, setState] = useState<{
    rows: LimitRow[];
    error: string | null;
    loading: boolean;
    refreshing: boolean;
  }>({ rows: [], error: null, loading: true, refreshing: false });
  const generation = useRef(0);
  const load = useCallback(
    async function fetchLimits(refresh = false) {
      if (!enabled || !supported) return;
      const version = generation.current + 1;
      generation.current = version;
      setState((previous) => ({
        ...previous,
        loading: previous.rows.length === 0 && !refresh,
        refreshing: refresh,
        error: refresh ? previous.error : null,
      }));
      try {
        const result = await command<LimitsResponse>("limits.list", {
          ...(refresh ? { refresh: true } : {}),
        });
        if (generation.current !== version) return;
        setState({
          rows: result.rows,
          error: null,
          loading: false,
          refreshing: false,
        });
      } catch (reason) {
        if (generation.current !== version) return;
        setState((previous) => ({
          ...previous,
          error: reason instanceof Error ? reason.message : String(reason),
          loading: false,
          refreshing: false,
        }));
      }
    },
    [enabled, supported, command],
  );
  useEffect(() => {
    void load(false);
  }, [load]);
  return {
    supported,
    ...state,
    refresh: useCallback(() => load(true), [load]),
  };
}
