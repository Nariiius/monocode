import { useCallback, useEffect, useRef, useState } from "react";

import { useCapability, useConnection } from "@/features/connection/ConnectionProvider";

export type UsageSummary = {
  receipts: number;
  durationMs: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  otherTokens: number;
  totalTokens: number;
  estimatedCostUsd: number | null;
  recordedCostUsd: number | null;
  totalCostUsd: number | null;
  unknownPricingCount: number;
  knownPricingCount: number;
  cacheHitRatio: number | null;
};
export type UsageDay = { date: string; weekday: number; summary: UsageSummary };
export type UsageRow = {
  provider: string;
  accountId?: string | null;
  model?: string;
  totalTokens: number;
  costUsd: number | null;
  receipts: number;
  unknownPricingCount: number;
};
export type UsageProjectRow = UsageRow & {
  path: string;
  label: string;
  projectId: string | null;
};
export type UsageOption = { path: string; label: string; projectId: string | null };
export type UsageReport = {
  generatedAt: number;
  period: string;
  summary: UsageSummary;
  days: UsageDay[];
  trendLimited: boolean;
  firstReceiptMs: number | null;
  lastReceiptMs: number | null;
  providers: UsageRow[];
  accounts: UsageRow[];
  models: UsageRow[];
  projects: UsageProjectRow[];
  truncated: boolean;
  options: {
    providers: string[];
    accounts: string[];
    models: string[];
    projects: UsageOption[];
  };
  cost: { kind: string; note: string };
  freshness: { importedAt: number | null; scanning: boolean };
};
export type UsagePeriodValue = "today" | "7d" | "30d" | "all";

export const USAGE_PERIODS: { value: UsagePeriodValue; label: string }[] = [
  { value: "today", label: "Today" },
  { value: "7d", label: "7d" },
  { value: "30d", label: "30d" },
  { value: "all", label: "All" },
];

/** One read of the desktop's Usage view. The desktop owns refreshing its
 *  history, so this never starts a scan; `freshness` says how old it is. */
export function useUsageReport({
  projectId,
  period,
  provider,
  accountId,
  model,
}: {
  projectId?: string;
  period: UsagePeriodValue;
  provider?: string | null;
  accountId?: string | null;
  model?: string | null;
}) {
  const { command, pairing } = useConnection();
  const supported = useCapability("usage.v1");
  const desktop = pairing?.desktop.fingerprint;
  const params = { period, projectId, provider, accountId, model };
  const key = JSON.stringify([desktop, params]);
  const [state, setState] = useState<{
    key: string;
    report: UsageReport | null;
    error: string | null;
    loading: boolean;
  } | null>(null);
  const generation = useRef(0);
  const load = useCallback(
    async function fetchReport() {
      if (!supported) return;
      // Let the effect that starts the read finish before state follows it.
      await Promise.resolve();
      const version = generation.current + 1;
      generation.current = version;
      setState((previous) =>
        previous && previous.key === key
          ? { ...previous, loading: true, error: null }
          : { key, report: null, error: null, loading: true },
      );
      try {
        const report = await command<UsageReport>("usage.report", {
          period,
          ...(projectId ? { projectId } : {}),
          ...(provider ? { provider } : {}),
          ...(accountId ? { accountId } : {}),
          ...(model ? { model } : {}),
        });
        if (generation.current !== version) return;
        setState({ key, report, error: null, loading: false });
      } catch (reason) {
        if (generation.current !== version) return;
        setState({
          key,
          report: null,
          error: reason instanceof Error ? reason.message : String(reason),
          loading: false,
        });
      }
    },
    // The query is the identity of a read; `command` is stable per pairing.
    [supported, key, period, projectId, provider, accountId, model, command],
  );
  useEffect(() => {
    // Starts on the next microtask, so the read's state never lands inside the
    // effect that asked for it.
    queueMicrotask(() => void load());
  }, [load]);
  return {
    supported,
    report: state?.key === key ? state.report : null,
    error: state?.key === key ? state.error : null,
    loading: state?.key === key ? state.loading : true,
    reload: load,
  };
}
