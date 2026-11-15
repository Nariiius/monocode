import { useLocalSearchParams } from "expo-router";
import { useMemo, useState } from "react";
import {
  Pressable,
  RefreshControl,
  ScrollView,
  Text,
  View,
} from "react-native";

import { useWorkspace } from "@/features/workspace/WorkspaceProvider";
import { ChoiceMenu } from "@/ui/ChoiceMenu";
import { DitherLoading } from "@/ui/DitherLoading";
import { Icon } from "@/ui/Icon";
import { SegmentedSwitch } from "@/ui/SegmentedSwitch";
import { themedStyles, useColors } from "@/ui/theme";

import { formatFreshness, formatPercent, formatTokens, formatUsd } from "./format";
import { LimitCard } from "./LimitCard";
import { TrendChart } from "./TrendChart";
import { useLimits } from "./useLimits";
import { USAGE_PERIODS, useUsageReport, type UsagePeriodValue } from "./useUsageReport";

type Segment = "usage" | "limits";

/** Usage and Limits, read from the desktop that owns the ledger. */
export function UsageScreen() {
  const params = useLocalSearchParams<{ projectId?: string }>();
  const projectId = params.projectId;
  const project = useWorkspace().projects.find((row) => row.id === projectId);
  const styles = useStyles();
  const colors = useColors();
  const [segment, setSegment] = useState<Segment>("usage");
  const [period, setPeriod] = useState<UsagePeriodValue>("7d");
  const [scope, setScope] = useState<"project" | "all">("project");
  const [provider, setProvider] = useState<string | null>(null);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const scopedProject = scope === "project" ? projectId : undefined;
  const usage = useUsageReport({ projectId: scopedProject, period, provider, accountId, model });
  const limits = useLimits(segment === "limits");
  const report = usage.report;
  const projectOptions = useMemo(
    () => (report?.options.projects ?? []).filter((option) => option.projectId),
    [report],
  );

  if (!usage.supported && segment === "usage") {
    return (
      <View style={styles.center}>
        <Text style={styles.empty}>Update Monocode on your desktop to see usage.</Text>
      </View>
    );
  }

  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={styles.content}
      refreshControl={
        segment === "limits" ? (
          <RefreshControl
            refreshing={limits.refreshing}
            onRefresh={limits.refresh}
            tintColor={colors.muted}
          />
        ) : undefined
      }
    >
      <View style={styles.segments}>
        <SegmentedSwitch<Segment>
          segments={[
            { value: "usage", label: "Usage", icon: <Icon name="metrics" size={15} color={colors.content} /> },
            { value: "limits", label: "Limits", icon: <Icon name="shield" size={15} color={colors.content} /> },
          ]}
          value={segment}
          onChange={setSegment}
        />
      </View>

      {segment === "usage" ? (
        <>
          <ScrollView
            horizontal
            showsHorizontalScrollIndicator={false}
            contentContainerStyle={styles.chips}
          >
            {USAGE_PERIODS.map((option) => (
              <Chip
                key={option.value}
                label={option.label}
                on={period === option.value}
                onPress={() => setPeriod(option.value)}
              />
            ))}
            {projectId ? (
              <Chip
                label={scope === "project" ? (project?.name ?? "This project") : "All projects"}
                on={scope === "all"}
                onPress={() => setScope(scope === "project" ? "all" : "project")}
              />
            ) : null}
            <FilterChip
              label={provider ?? "Provider"}
              options={report?.options.providers ?? []}
              value={provider}
              onChange={setProvider}
            />
            <FilterChip
              label={accountId ?? "Account"}
              options={report?.options.accounts ?? []}
              value={accountId}
              onChange={setAccountId}
            />
            <FilterChip
              label={model ?? "Model"}
              options={report?.options.models ?? []}
              value={model}
              onChange={setModel}
            />
            {projectId ? (
              <FilterChip
                label="Project"
                options={projectOptions.map((option) => option.label)}
                value={
                  projectOptions.find((option) => option.projectId === scopedProject)?.label ?? null
                }
                onChange={(label) => {
                  const option = projectOptions.find((row) => row.label === label);
                  if (!option?.projectId) return;
                  setScope(option.projectId === projectId ? "project" : "all");
                }}
              />
            ) : null}
          </ScrollView>

          {usage.error ? (
            <View style={styles.notice}>
              <Text style={styles.noticeText}>{usage.error}</Text>
              <Pressable accessibilityRole="button" onPress={() => void usage.reload()}>
                <Text style={styles.retry}>Retry</Text>
              </Pressable>
            </View>
          ) : !report ? (
            <DitherLoading />
          ) : (
            <>
              <View style={styles.card}>
                <Text style={styles.total}>
                  {formatTokens(report.summary.totalTokens)}
                  <Text style={styles.unit}> tokens</Text>
                </Text>
                <View style={styles.totals}>
                  <Total
                    label="Est."
                    value={formatUsd(report.summary.estimatedCostUsd)}
                  />
                  {report.summary.recordedCostUsd != null ? (
                    <Total
                      label="Reported"
                      value={formatUsd(report.summary.recordedCostUsd)}
                    />
                  ) : null}
                  <Total label="Cache hit" value={formatPercent(report.summary.cacheHitRatio)} />
                  <Total label="Turns" value={String(report.summary.receipts)} />
                </View>
                <Text style={styles.freshness}>
                  {formatFreshness(report.freshness.importedAt)}
                  {report.truncated ? " · Showing the newest rows" : ""}
                </Text>
              </View>

              <TrendChart days={report.days} />

              {report.providers.length > 0 ? (
                <View style={styles.card}>
                  <Text style={styles.cardTitle}>Providers</Text>
                  {report.providers.map((row) => (
                    <View key={row.provider} style={styles.row}>
                      <Text style={styles.rowName}>{row.provider}</Text>
                      <Text style={styles.rowValue}>
                        {formatTokens(row.totalTokens)} · {formatUsd(row.costUsd)}
                      </Text>
                    </View>
                  ))}
                </View>
              ) : (
                <Text style={styles.empty}>No usage recorded for this filter.</Text>
              )}
            </>
          )}
        </>
      ) : !limits.supported ? (
        <View style={styles.center}>
          <Text style={styles.empty}>Update Monocode on your desktop to see limits.</Text>
        </View>
      ) : limits.error && limits.rows.length === 0 ? (
        <View style={styles.notice}>
          <Text style={styles.noticeText}>{limits.error}</Text>
          <Pressable accessibilityRole="button" onPress={() => void limits.refresh()}>
            <Text style={styles.retry}>Retry</Text>
          </Pressable>
        </View>
      ) : limits.rows.length === 0 ? (
        <DitherLoading />
      ) : (
        limits.rows.map((row) => <LimitCard key={`${row.provider}:${row.accountId}`} row={row} />)
      )}
    </ScrollView>
  );
}

function Total({ label, value }: { label: string; value: string }) {
  const styles = useStyles();
  return (
    <View style={styles.totalItem}>
      <Text style={styles.totalValue}>{value}</Text>
      <Text style={styles.totalLabel}>{label}</Text>
    </View>
  );
}

function Chip({ label, on, onPress }: { label: string; on: boolean; onPress: () => void }) {
  const styles = useStyles();
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityState={{ selected: on }}
      onPress={onPress}
      style={[styles.chip, on && styles.chipOn]}
    >
      <Text style={[styles.chipText, on && styles.chipTextOn]}>{label}</Text>
    </Pressable>
  );
}

function FilterChip({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: string[];
  value: string | null;
  onChange: (value: string | null) => void;
}) {
  const styles = useStyles();
  if (options.length === 0) return null;
  return (
    <ChoiceMenu
      label={`Filter by ${label}`}
      actions={[
        { label: "Any", onPress: () => onChange(null), selected: value === null },
        ...options.map((option) => ({
          label: option,
          onPress: () => onChange(option),
          selected: value === option,
        })),
      ]}
    >
      <View style={[styles.chip, value != null && styles.chipOn]}>
        <Text style={[styles.chipText, value != null && styles.chipTextOn]}>
          {value ?? label}
        </Text>
      </View>
    </ChoiceMenu>
  );
}

const useStyles = themedStyles((colors) => ({
  content: {
    paddingHorizontal: 16,
    paddingTop: 8,
    paddingBottom: 48,
  },
  center: { paddingHorizontal: 20, paddingTop: 40 },
  segments: { alignItems: "center", marginBottom: 14 },
  chips: { gap: 8, paddingBottom: 12, paddingHorizontal: 2 },
  chip: {
    backgroundColor: colors.surface,
    borderRadius: 999,
    paddingHorizontal: 12,
    paddingVertical: 7,
  },
  chipOn: { backgroundColor: colors.surfaceRaised },
  chipText: { color: colors.muted, fontSize: 13, fontWeight: "500" },
  chipTextOn: { color: colors.content, fontWeight: "600" },
  card: {
    backgroundColor: colors.listCard,
    borderRadius: 16,
    padding: 16,
    marginBottom: 12,
  },
  total: { color: colors.content, fontSize: 30, fontWeight: "600" },
  unit: { color: colors.muted, fontSize: 15, fontWeight: "500" },
  totals: { flexDirection: "row", gap: 18, marginTop: 12 },
  totalItem: { gap: 2 },
  totalValue: { color: colors.content, fontSize: 15, fontWeight: "600" },
  totalLabel: { color: colors.faint, fontSize: 11 },
  freshness: { color: colors.faint, fontSize: 12, marginTop: 12 },
  cardTitle: { color: colors.content, fontSize: 15, fontWeight: "600", marginBottom: 8 },
  row: {
    flexDirection: "row",
    justifyContent: "space-between",
    paddingVertical: 6,
  },
  rowName: { color: colors.content, fontSize: 13 },
  rowValue: { color: colors.muted, fontSize: 13 },
  notice: {
    backgroundColor: colors.listCard,
    borderRadius: 16,
    padding: 16,
    gap: 10,
    marginBottom: 12,
  },
  noticeText: { color: colors.content, fontSize: 14 },
  retry: { color: colors.accent, fontSize: 14, fontWeight: "600" },
  empty: { color: colors.muted, fontSize: 14, textAlign: "center", marginTop: 24 },
}));
