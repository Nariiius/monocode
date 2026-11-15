import { useState } from "react";
import { useHeaderHeight } from "expo-router/react-navigation";
import {
  Alert,
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";

import { useColors } from "@/ui/theme";
import { Icon } from "@/ui/Icon";

import { useSessionActivity, type ActivityTask } from "./useSessionActivity";

const STATUS: Record<ActivityTask["status"], string> = {
  pending: "○",
  in_progress: "◐",
  completed: "●",
  blocked: "▲",
  abandoned: "✕",
  cancelled: "–",
};

type Tab = "plan" | "background" | "queue";

/**
 * The Activity sheet: read-only Plan and Background tabs, and the one tab the
 * phone can change, the outgoing queue.
 */
export function ActivityScreen({ conversationId }: { conversationId: string }) {
  const colors = useColors();
  const header = useHeaderHeight();
  const [tab, setTab] = useState<Tab>("plan");
  const { activity, act, ready, error } = useSessionActivity(
    conversationId,
    true,
  );
  const { plan, background, queue } = activity;
  const tabs: { id: Tab; label: string; count?: number }[] = [
    {
      id: "plan",
      label: "Plan",
      ...(plan.available ? { count: plan.counts.total } : {}),
    },
    {
      id: "background",
      label: "Background",
      ...(background.tasks.length ? { count: background.tasks.length } : {}),
    },
    {
      id: "queue",
      label: "Queue",
      ...(queue.items.length ? { count: queue.items.length } : {}),
    },
  ];
  return (
    <View style={[styles.fill, { backgroundColor: colors.background }]}>
      <View style={[styles.tabs, { paddingTop: header + 8 }]}>
        {tabs.map(({ id, label, count }) => (
          <Pressable
            key={id}
            accessibilityRole="button"
            accessibilityState={{ selected: tab === id }}
            onPress={() => setTab(id)}
            style={[
              styles.tab,
              {
                backgroundColor:
                  tab === id ? colors.surfaceRaised : "transparent",
              },
            ]}
          >
            <Text
              style={[
                styles.tabLabel,
                { color: tab === id ? colors.content : colors.muted },
              ]}
            >
              {label}
              {count ? ` ${count}` : ""}
            </Text>
          </Pressable>
        ))}
      </View>
      <ScrollView contentContainerStyle={styles.body}>
        {error ? (
          <Text style={[styles.note, { color: colors.caution }]}>{error}</Text>
        ) : null}
        {tab === "plan" ? <PlanTab plan={plan} /> : null}
        {tab === "background" ? (
          <BackgroundTab background={background} />
        ) : null}
        {tab === "queue" ? (
          <QueueTab queue={queue} act={act} ready={ready} />
        ) : null}
      </ScrollView>
    </View>
  );
}

function PlanTab({
  plan,
}: {
  plan: ReturnType<typeof useSessionActivity>["activity"]["plan"];
}) {
  const colors = useColors();
  if (!plan.available) {
    return (
      <Text style={[styles.note, { color: colors.muted }]}>{plan.reason}</Text>
    );
  }
  const groups = plan.phases.length
    ? plan.phases
    : [{ name: "", tasks: plan.items }];
  return (
    <>
      <Text style={[styles.note, { color: colors.muted }]}>
        {plan.counts.done} of {plan.counts.total} done · Read-only on mobile
      </Text>
      {plan.explanation ? (
        <Text style={[styles.explanation, { color: colors.content }]}>
          {plan.explanation}
        </Text>
      ) : null}
      {groups.map((group) => (
        <View key={group.name || "tasks"} style={styles.group}>
          {group.name ? (
            <Text style={[styles.groupName, { color: colors.muted }]}>
              {group.name}
            </Text>
          ) : null}
          {group.tasks.map((task, index) => (
            <View key={task.id ?? `${group.name}-${index}`} style={styles.row}>
              <Text
                style={[
                  styles.status,
                  {
                    color:
                      task.status === "blocked" ? colors.caution : colors.muted,
                  },
                ]}
              >
                {STATUS[task.status] ?? "○"}
              </Text>
              <View style={styles.labels}>
                <Text
                  style={[
                    styles.label,
                    {
                      color:
                        task.status === "completed"
                          ? colors.muted
                          : colors.content,
                    },
                  ]}
                >
                  {task.text}
                </Text>
                {task.blocker ? (
                  <Text style={[styles.detail, { color: colors.caution }]}>
                    {task.blocker}
                  </Text>
                ) : null}
              </View>
            </View>
          ))}
        </View>
      ))}
    </>
  );
}

function BackgroundTab({
  background,
}: {
  background: ReturnType<typeof useSessionActivity>["activity"]["background"];
}) {
  const colors = useColors();
  if (!background.available) {
    return (
      <Text style={[styles.note, { color: colors.muted }]}>
        {background.reason}
      </Text>
    );
  }
  if (!background.tasks.length) {
    return (
      <Text style={[styles.note, { color: colors.muted }]}>
        No background work right now.
      </Text>
    );
  }
  return (
    <>
      {background.tasks.map((task) => (
        <View key={task.id} style={styles.group}>
          <Text style={[styles.label, { color: colors.content }]}>
            {task.description}
          </Text>
          {task.command ? (
            <Text style={[styles.command, { color: colors.muted }]}>
              {task.command}
            </Text>
          ) : null}
          <Text style={[styles.detail, { color: colors.muted }]}>
            {task.agent ? "Agent" : "Command"} · started{" "}
            {elapsed(task.startedAt)}
          </Text>
        </View>
      ))}
      {background.cancelNote ? (
        <Text style={[styles.note, { color: colors.muted }]}>
          {background.cancelNote}
        </Text>
      ) : null}
    </>
  );
}

function QueueTab({
  queue,
  act,
  ready,
}: {
  queue: ReturnType<typeof useSessionActivity>["activity"]["queue"];
  act: (method: string, params: object) => Promise<void>;
  ready: boolean;
}) {
  const colors = useColors();
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const perform = async (method: string, params: object) => {
    if (working || !ready) return false;
    setWorking(true);
    setError(null);
    try {
      await act(method, params);
      return true;
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
      return false;
    } finally {
      setWorking(false);
    }
  };
  const [editing, setEditing] = useState<{ id: string; text: string } | null>(
    null,
  );
  if (!queue.available) {
    return (
      <Text style={[styles.note, { color: colors.muted }]}>{queue.reason}</Text>
    );
  }
  return (
    <>
      {error ? (
        <Text style={[styles.note, { color: colors.caution }]}>{error}</Text>
      ) : null}
      {!ready ? (
        <Text style={[styles.note, { color: colors.muted }]}>
          Waiting for the current desktop queue…
        </Text>
      ) : null}
      <View style={styles.actions}>
        <Pressable
          accessibilityRole="button"
          onPress={() => void perform("session.queue.pause", {})}
          disabled={!ready || working || queue.paused}
          style={[
            styles.action,
            { borderColor: colors.stroke, opacity: queue.paused ? 0.4 : 1 },
          ]}
        >
          <Text style={[styles.actionLabel, { color: colors.content }]}>
            Pause
          </Text>
        </Pressable>
        <Pressable
          accessibilityRole="button"
          onPress={() => void perform("session.queue.resume", {})}
          disabled={!ready || working || !queue.paused}
          style={[
            styles.action,
            { borderColor: colors.stroke, opacity: queue.paused ? 1 : 0.4 },
          ]}
        >
          <Text style={[styles.actionLabel, { color: colors.content }]}>
            Resume
          </Text>
        </Pressable>
        <Text style={[styles.detail, { color: colors.muted }]}>
          {queue.paused
            ? "Paused"
            : `Sends as ${queue.next.label.toLowerCase()}`}
        </Text>
      </View>
      {!queue.items.length ? (
        <Text style={[styles.note, { color: colors.muted }]}>
          Nothing queued.
        </Text>
      ) : null}
      {queue.items.map((item, index) => (
        <View
          key={item.id}
          style={[styles.group, { borderColor: colors.stroke }]}
        >
          <Text
            numberOfLines={3}
            style={[styles.label, { color: colors.content }]}
          >
            {item.text}
          </Text>
          <Text style={[styles.detail, { color: colors.muted }]}>
            {item.mode ? `${item.mode} · ` : ""}
            {item.steer ? "Steer" : "Queue"}
            {item.attachments
              ? ` · ${item.attachments} file${item.attachments === 1 ? "" : "s"}`
              : ""}
            {item.sentAt ? " · sending" : ""}
          </Text>
          {item.error ? (
            <Text style={[styles.detail, { color: colors.caution }]}>
              {item.error}
            </Text>
          ) : null}
          <View style={styles.actions}>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Edit queued message"
              disabled={!ready || working || !item.canEdit}
              onPress={() => setEditing({ id: item.id, text: item.text })}
              style={[
                styles.action,
                { borderColor: colors.stroke, opacity: item.canEdit ? 1 : 0.4 },
              ]}
            >
              <Text style={[styles.actionLabel, { color: colors.content }]}>
                Edit
              </Text>
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Send this next"
              onPress={() =>
                Alert.alert(
                  "Send this next?",
                  "This stops the current turn and sends this message after it.",
                  [
                    { text: "Cancel", style: "cancel" },
                    {
                      text: "Stop and send",
                      style: "destructive",
                      onPress: () =>
                        void perform("session.queue.sendNext", { id: item.id }),
                    },
                  ],
                )
              }
              disabled={!ready || working || !item.canRemove}
              style={[
                styles.action,
                {
                  borderColor: colors.stroke,
                  opacity: item.canRemove ? 1 : 0.4,
                },
              ]}
            >
              <Text style={[styles.actionLabel, { color: colors.content }]}>
                Send next
              </Text>
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Move up"
              disabled={!ready || working || !item.canReorder || index === 0}
              onPress={() =>
                void perform("session.queue.reorder", {
                  id: item.id,
                  beforeId: queue.items[index - 1]?.id ?? null,
                })
              }
              style={[
                styles.action,
                {
                  borderColor: colors.stroke,
                  opacity: item.canReorder && index > 0 ? 1 : 0.4,
                },
              ]}
            >
              <Icon name="chevronUpDown" size={14} color={colors.content} />
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Move down"
              disabled={
                !ready ||
                working ||
                !item.canReorder ||
                index === queue.items.length - 1
              }
              onPress={() =>
                void perform("session.queue.reorder", {
                  id: item.id,
                  beforeId: queue.items[index + 2]?.id ?? null,
                })
              }
              style={[
                styles.action,
                {
                  borderColor: colors.stroke,
                  opacity:
                    item.canReorder && index < queue.items.length - 1 ? 1 : 0.4,
                },
              ]}
            >
              <Text style={[styles.actionLabel, { color: colors.content }]}>
                Down
              </Text>
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Remove from queue"
              onPress={() =>
                void perform("session.queue.remove", { id: item.id })
              }
              disabled={!ready || working || !item.canRemove}
              style={[
                styles.action,
                {
                  borderColor: colors.stroke,
                  opacity: item.canRemove ? 1 : 0.4,
                },
              ]}
            >
              <Icon name="trash" size={14} color={colors.content} />
              <Text style={[styles.actionLabel, { color: colors.content }]}>
                Remove
              </Text>
            </Pressable>
          </View>
        </View>
      ))}
      <Modal
        visible={!!editing}
        animationType="fade"
        transparent
        onRequestClose={() => setEditing(null)}
      >
        <View style={styles.scrim}>
          <View style={[styles.sheet, { backgroundColor: colors.sheet }]}>
            <Text style={[styles.label, { color: colors.content }]}>
              Edit queued message
            </Text>
            {error ? (
              <Text style={[styles.note, { color: colors.caution }]}>
                {error}
              </Text>
            ) : null}
            <TextInput
              editable={!working}
              value={editing?.text ?? ""}
              onChangeText={(text) =>
                setEditing((current) =>
                  current ? { ...current, text } : current,
                )
              }
              multiline
              autoFocus
              style={[
                styles.input,
                { color: colors.content, borderColor: colors.stroke },
              ]}
            />
            <View style={styles.actions}>
              <Pressable
                accessibilityRole="button"
                onPress={() => setEditing(null)}
                style={[styles.action, { borderColor: colors.stroke }]}
              >
                <Text style={[styles.actionLabel, { color: colors.content }]}>
                  Cancel
                </Text>
              </Pressable>
              <Pressable
                accessibilityRole="button"
                disabled={!ready || working || !editing?.text.trim()}
                onPress={() => {
                  const draft = editing;
                  if (draft)
                    void perform("session.queue.edit", {
                      id: draft.id,
                      text: draft.text,
                    }).then((saved) => {
                      if (saved) setEditing(null);
                    });
                }}
                style={[
                  styles.action,
                  {
                    borderColor: colors.stroke,
                    opacity: editing?.text.trim() ? 1 : 0.4,
                  },
                ]}
              >
                <Text style={[styles.actionLabel, { color: colors.content }]}>
                  Save
                </Text>
              </Pressable>
            </View>
          </View>
        </View>
      </Modal>
    </>
  );
}

function elapsed(startedAt: number): string {
  const minutes = Math.max(0, Math.round((Date.now() - startedAt) / 60_000));
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  return `${Math.round(minutes / 60)}h ago`;
}

const styles = StyleSheet.create({
  fill: { flex: 1 },
  tabs: { flexDirection: "row", gap: 6, padding: 12 },
  tab: { paddingHorizontal: 12, paddingVertical: 7, borderRadius: 999 },
  tabLabel: { fontSize: 14, fontWeight: "600" },
  body: { paddingHorizontal: 16, paddingBottom: 32, gap: 10 },
  note: { fontSize: 13, lineHeight: 18 },
  explanation: { fontSize: 14, lineHeight: 20 },
  group: {
    gap: 4,
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  groupName: {
    fontSize: 12,
    fontWeight: "700",
    textTransform: "uppercase",
    letterSpacing: 0.5,
  },
  row: {
    flexDirection: "row",
    gap: 8,
    alignItems: "flex-start",
    paddingVertical: 5,
  },
  status: { fontSize: 14, width: 16, textAlign: "center" },
  labels: { flex: 1, gap: 2 },
  label: { fontSize: 15, lineHeight: 20 },
  detail: { fontSize: 12 },
  command: { fontSize: 12, fontFamily: "Menlo" },
  actions: {
    flexDirection: "row",
    gap: 8,
    alignItems: "center",
    paddingTop: 4,
  },
  action: {
    flexDirection: "row",
    alignItems: "center",
    gap: 5,
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 999,
    paddingHorizontal: 10,
    paddingVertical: 5,
  },
  actionLabel: { fontSize: 13, fontWeight: "600" },
  scrim: {
    flex: 1,
    justifyContent: "center",
    padding: 24,
    backgroundColor: "rgba(0,0,0,0.35)",
  },
  sheet: { borderRadius: 18, padding: 16, gap: 10 },
  input: {
    minHeight: 96,
    maxHeight: 220,
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: 12,
    padding: 10,
    fontSize: 15,
    textAlignVertical: "top",
  },
});
