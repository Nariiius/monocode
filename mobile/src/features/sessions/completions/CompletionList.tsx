import { Pressable, ScrollView, StyleSheet, Text, View } from "react-native";

import { useColors } from "@/ui/theme";
import { Icon, type IconName } from "@/ui/Icon";

import type { CompletionItem } from "./useCompletions";

const ICONS: Record<CompletionItem["kind"], IconName> = {
  command: "terminal",
  skill: "sparkle",
  file: "file",
  folder: "folder",
  session: "chat",
  note: "note",
};

/** How many rows fit before the list scrolls; keeps the keyboard's room. */
const VISIBLE = 4;
const ROW = 46;

/**
 * The slash/@ list, drawn just above the composer card so it rides the keyboard
 * with it. Taps keep the keyboard up (`keyboardShouldPersistTaps`).
 */
export function CompletionList({
  items,
  onPick,
  bottom,
}: {
  items: CompletionItem[];
  onPick: (item: CompletionItem) => void;
  /** Distance from the bottom of the composer, whose height changes as it opens. */
  bottom: number;
}) {
  const colors = useColors();
  const rows = Math.min(items.length, VISIBLE);
  return (
    <View
      accessibilityLabel="Suggestions"
      style={[
        styles.panel,
        {
          bottom,
          backgroundColor: colors.surface,
          borderColor: colors.stroke,
          maxHeight: rows * ROW,
        },
      ]}
    >
      <ScrollView
        keyboardShouldPersistTaps="handled"
        showsVerticalScrollIndicator={false}
      >
        {items.map((item) => (
          <Pressable
            key={`${item.kind}:${item.insertion}`}
            accessibilityRole="button"
            accessibilityLabel={`${item.label}, ${item.detail}`}
            onPress={() => onPick(item)}
            style={({ pressed }) => [styles.row, pressed && styles.pressed]}
          >
            <Icon name={ICONS[item.kind] ?? "sparkle"} size={16} color={colors.muted} />
            <View style={styles.labels}>
              <Text numberOfLines={1} style={[styles.label, { color: colors.content }]}>
                {item.label}
              </Text>
              {item.detail ? (
                <Text numberOfLines={1} style={[styles.detail, { color: colors.muted }]}>
                  {item.detail}
                </Text>
              ) : null}
            </View>
          </Pressable>
        ))}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  panel: {
    position: "absolute",
    left: 12,
    right: 12,
    borderRadius: 16,
    borderWidth: StyleSheet.hairlineWidth,
    overflow: "hidden",
  },
  row: {
    height: ROW,
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    paddingHorizontal: 14,
  },
  pressed: { opacity: 0.6 },
  labels: { flex: 1, gap: 1 },
  label: { fontSize: 15, fontWeight: "600" },
  detail: { fontSize: 12 },
});
