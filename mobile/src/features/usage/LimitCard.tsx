import { Text, View } from "react-native";

import { themedStyles, useColors } from "@/ui/theme";

import { formatTokens, formatUsd } from "./format";
import type { LimitRow, LimitTone } from "./useLimits";

/** The desktop's tone colours: green ready, amber low, red exhausted, grey
 *  for anything we cannot see. */
export function toneColor(tone: LimitTone) {
  switch (tone) {
    case "ready":
      return "#34d399";
    case "low":
      return "#fbbf24";
    case "exhausted":
      return "#f87171";
    default:
      return "#8a8a8a";
  }
}

export function LimitCard({ row }: { row: LimitRow }) {
  const styles = useStyles();
  const colors = useColors();
  const color = toneColor(row.tone);
  const supportsQuota = row.meters.length > 0 || row.tone !== "unsupported";
  return (
    <View style={styles.card}>
      <View style={styles.head}>
        <View style={styles.names}>
          <Text style={styles.provider}>{row.providerLabel}</Text>
          <Text style={styles.account}>
            {row.accountLabel}
            {row.identity.plan ? ` · ${row.identity.plan}` : ""}
          </Text>
        </View>
        <View style={[styles.badge, { borderColor: color }]}>
          <Text style={[styles.badgeText, { color }]}>{row.statusLabel}</Text>
        </View>
      </View>
      {!supportsQuota && (
        <Text style={styles.detail}>No quota available for this provider</Text>
      )}
      {row.tone === "unavailable" && row.detail && (
        <Text style={styles.detail}>{row.detail}</Text>
      )}
      {row.meters.map((meter) => {
        const progress = row.showRemaining
          ? (meter.remainingPercent ?? 0)
          : (meter.usedPercent ?? 0);
        const label = row.showRemaining
          ? `${Math.round(progress)}% left`
          : `${Math.round(progress)}% used`;
        return (
          <View key={meter.id} style={styles.meter}>
            <View style={styles.meterHead}>
              <Text style={styles.meterLabel}>
                {meter.label || meter.windowLabel}
              </Text>
              <Text style={styles.meterValue}>{label}</Text>
            </View>
            <View style={[styles.track, { backgroundColor: colors.surface }]}>
              <View
                style={[
                  styles.fill,
                  { width: `${Math.min(100, Math.max(0, progress))}%`, backgroundColor: color },
                ]}
              />
            </View>
            {meter.resetLabel ? (
              <Text style={styles.reset}>{meter.resetLabel}</Text>
            ) : null}
          </View>
        );
      })}
      <Text style={styles.local}>
        {formatTokens(row.local.tokens)} tokens · {row.local.requests} requests
        {row.local.costUsd != null ? ` · ${formatUsd(row.local.costUsd)} est.` : ""}
        {` · ${row.local.periodDays}d`}
      </Text>
    </View>
  );
}

const useStyles = themedStyles((colors) => ({
  card: {
    backgroundColor: colors.listCard,
    borderRadius: 16,
    padding: 16,
    marginBottom: 12,
  },
  head: {
    flexDirection: "row",
    alignItems: "flex-start",
    justifyContent: "space-between",
    gap: 10,
  },
  names: { flex: 1 },
  provider: { color: colors.content, fontSize: 16, fontWeight: "600" },
  account: { color: colors.muted, fontSize: 13, marginTop: 2 },
  badge: {
    borderWidth: 1,
    borderRadius: 8,
    paddingHorizontal: 8,
    paddingVertical: 3,
  },
  badgeText: { fontSize: 12, fontWeight: "600" },
  detail: { color: colors.muted, fontSize: 13, marginTop: 10 },
  meter: { marginTop: 12 },
  meterHead: {
    flexDirection: "row",
    justifyContent: "space-between",
    marginBottom: 6,
  },
  meterLabel: { color: colors.content, fontSize: 13 },
  meterValue: { color: colors.muted, fontSize: 13, fontVariant: ["tabular-nums"] },
  track: { height: 6, borderRadius: 3, overflow: "hidden" },
  fill: { height: 6, borderRadius: 3 },
  reset: { color: colors.faint, fontSize: 11, marginTop: 5 },
  local: { color: colors.faint, fontSize: 12, marginTop: 12 },
}));
