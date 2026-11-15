import { useState } from "react";
import { Pressable, Text, View } from "react-native";
import Svg, { Rect } from "react-native-svg";

import { themedStyles, useColors } from "@/ui/theme";

import { formatDay, formatTokens, formatUsd } from "./format";
import type { UsageDay } from "./useUsageReport";

const HEIGHT = 132;
const BAR_GAP = 2;
const MAX_BARS = 60;

/** Daily bars for tokens or API-estimated cost, as the desktop's trend draws
 *  them. Zero days stay as empty slots so gaps read as no usage, not no data. */
export function TrendChart({
  days,
  onSelect,
}: {
  days: UsageDay[];
  variant?: "all";
  onSelect?: (day: UsageDay | null) => void;
}) {
  const styles = useStyles();
  const colors = useColors();
  const [metric, setMetric] = useState<"tokens" | "cost">("tokens");
  const [selected, setSelected] = useState<UsageDay | null>(null);
  const [width, setWidth] = useState(0);
  // All time can span a year; keep the newest days that fit a phone.
  const shown = days.length > MAX_BARS ? days.slice(-MAX_BARS) : days;
  const value = (day: UsageDay) =>
    metric === "tokens"
      ? day.summary.totalTokens
      : (day.summary.estimatedCostUsd ?? 0);
  const peak = Math.max(...shown.map(value), 0);
  const slot = shown.length > 0 && width > 0 ? width / shown.length : 0;
  return (
    <View style={styles.card}>
      <View style={styles.head}>
        <View>
          <Text style={styles.title}>
            {selected ? formatDay(selected.date) : "Daily usage"}
          </Text>
          <Text style={styles.read}>
            {selected
              ? `${formatTokens(selected.summary.totalTokens)} tokens · ${formatUsd(selected.summary.estimatedCostUsd)} est.`
              : metric === "tokens"
                ? `${formatTokens(shown.reduce((sum, day) => sum + day.summary.totalTokens, 0))} tokens`
                : `${formatUsd(shown.reduce((sum, day) => sum + (day.summary.estimatedCostUsd ?? 0), 0))} est.`}
          </Text>
        </View>
        <View style={styles.toggle}>
          {(["tokens", "cost"] as const).map((option) => (
            <Pressable
              key={option}
              accessibilityRole="button"
              accessibilityLabel={option === "tokens" ? "Show tokens" : "Show cost"}
              accessibilityState={{ selected: metric === option }}
              onPress={() => setMetric(option)}
              style={[styles.option, metric === option && styles.optionOn]}
            >
              <Text
                style={[styles.optionText, metric === option && styles.optionTextOn]}
              >
                {option === "tokens" ? "Tokens" : "Cost"}
              </Text>
            </Pressable>
          ))}
        </View>
      </View>
      <View
        style={styles.plot}
        onLayout={(event) => setWidth(event.nativeEvent.layout.width)}
      >
        {shown.length === 0 || peak <= 0 ? (
          <Text style={styles.empty}>No usage recorded for this filter.</Text>
        ) : (
          <Svg width={width} height={HEIGHT}>
            {shown.map((day, index) => {
              const amount = value(day);
              const bar = amount <= 0 ? 0 : Math.max(2, (amount / peak) * (HEIGHT - 6));
              const selectedBar = selected?.date === day.date;
              return (
                <Rect
                  key={day.date}
                  x={index * slot + BAR_GAP / 2}
                  y={HEIGHT - bar}
                  width={Math.max(1, slot - BAR_GAP)}
                  height={bar}
                  rx={2}
                  fill={selectedBar ? colors.accent : colors.content}
                  opacity={selectedBar ? 1 : amount > 0 ? 0.55 : 0}
                  onPress={() => {
                    const next = selectedBar ? null : day;
                    setSelected(next);
                    onSelect?.(next);
                  }}
                />
              );
            })}
          </Svg>
        )}
      </View>
      {shown.length > 0 && (
        <View style={styles.axis}>
          <Text style={styles.axisText}>{formatDay(shown[0].date)}</Text>
          <Text style={styles.axisText}>
            {formatDay(shown[shown.length - 1].date)}
          </Text>
        </View>
      )}
      <Text style={styles.note}>
        API estimates. Subscription bills are separate.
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
    marginBottom: 8,
  },
  title: { color: colors.content, fontSize: 15, fontWeight: "600" },
  read: { color: colors.muted, fontSize: 13, marginTop: 2 },
  toggle: {
    flexDirection: "row",
    backgroundColor: colors.surface,
    borderRadius: 9,
    padding: 2,
  },
  option: { paddingHorizontal: 10, paddingVertical: 5, borderRadius: 7 },
  optionOn: { backgroundColor: colors.surfaceRaised },
  optionText: { color: colors.muted, fontSize: 12, fontWeight: "600" },
  optionTextOn: { color: colors.content },
  plot: { height: HEIGHT, justifyContent: "center" },
  empty: { color: colors.muted, fontSize: 13, textAlign: "center" },
  axis: {
    flexDirection: "row",
    justifyContent: "space-between",
    marginTop: 6,
  },
  axisText: { color: colors.faint, fontSize: 11 },
  note: { color: colors.faint, fontSize: 11, marginTop: 10 },
}));
