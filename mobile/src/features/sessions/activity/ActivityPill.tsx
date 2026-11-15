import { router } from "expo-router";
import { Pressable, StyleSheet, Text } from "react-native";

import { useColors } from "@/ui/theme";

import { useSessionActivity } from "./useSessionActivity";

/**
 * One line above the composer while there is something to report: plan
 * progress, running background work, or messages waiting their turn.
 */
export function ActivityPill({ conversationId }: { conversationId: string }) {
  const colors = useColors();
  const { activity } = useSessionActivity(conversationId, false);
  const parts: string[] = [];
  if (activity.plan.available && activity.plan.counts.total > 0) {
    parts.push(`${activity.plan.counts.done}/${activity.plan.counts.total} plan`);
  }
  if (activity.background.available && activity.background.tasks.length) {
    parts.push(`${activity.background.tasks.length} running`);
  }
  if (activity.queue.available && activity.queue.items.length) {
    parts.push(`${activity.queue.items.length} queued`);
  }
  if (!parts.length) return null;
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={`Activity: ${parts.join(", ")}`}
      onPress={() =>
        router.push({ pathname: "/activity", params: { conversationId } })
      }
      style={({ pressed }) => [
        styles.pill,
        { backgroundColor: colors.surface, borderColor: colors.stroke },
        pressed && styles.pressed,
      ]}
    >
      <Text numberOfLines={1} style={[styles.label, { color: colors.muted }]}>
        {parts.join(" · ")}
      </Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  pill: {
    alignSelf: "flex-start",
    marginLeft: 20,
    marginBottom: 6,
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderRadius: 999,
    borderWidth: StyleSheet.hairlineWidth,
  },
  pressed: { opacity: 0.6 },
  label: { fontSize: 12, fontWeight: "600" },
});
