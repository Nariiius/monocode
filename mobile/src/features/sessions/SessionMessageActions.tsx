import { router } from "expo-router";
import * as Clipboard from "expo-clipboard";
import {
  createContext,
  use,
  useCallback,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import {
  ActivityIndicator,
  Alert,
  Keyboard,
  KeyboardAvoidingView,
  Modal,
  Platform,
  Pressable,
  ScrollView,
  Text,
  TextInput,
  View,
} from "react-native";

import {
  useCapability,
  useConnection,
} from "@/features/connection/ConnectionProvider";
import { makeCommandId } from "@/features/connection/commandId";
import { themedStyles } from "@/ui/theme";
import { createHistoryMutator } from "./historyMutation";
import type { HeldMessage } from "./MessageActionsSheet";

type Eligibility = {
  allowed: boolean;
  reason?: string;
  laterTurns?: number;
  mode?: "rewind" | "copy";
};
export type SessionActions = {
  revision: string;
  userCount: number;
  loading?: boolean;
  fork: Eligibility;
  retry: Eligibility;
  messages: (HeldMessage & {
    messageId: string;
    userIndex: number;
    hash: string;
    edit: Eligibility;
    fork: Eligibility;
  })[];
};

const Context = createContext<((message: HeldMessage) => void) | null>(null);
export const useSessionMessageActions = () => use(Context);

/** The same message menu and replacement editor for native and JS transcripts. */
export function SessionMessageActions({
  conversationId,
  projectId,
  children,
}: {
  conversationId: string;
  projectId: string;
  children: ReactNode;
}) {
  const supported = useCapability("session.actions.v1");
  const { command, refresh, connected } = useConnection();
  const styles = useStyles();
  const [held, setHeld] = useState<HeldMessage | null>(null);
  const [actions, setActions] = useState<SessionActions | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [selecting, setSelecting] = useState(false);
  const [text, setText] = useState("");
  const [working, setWorking] = useState(false);
  const mutate = useMemo(
    () => createHistoryMutator(command, makeCommandId),
    [command],
  );
  useEffect(() => {
    if (!held) return;
    let disposed = false;
    void (async () => {
      let value = await command<SessionActions>("session.actions", {
        conversationId,
      });
      if (value.loading)
        value = await command<SessionActions>("session.actions", {
          conversationId,
        });
      if (disposed) return;
      if (value.loading)
        throw new Error(
          "This session is still opening. Close this menu and try again shortly.",
        );
      setActions(value);
    })().catch((reason: unknown) => {
      if (!disposed)
        setError(reason instanceof Error ? reason.message : String(reason));
    });
    return () => {
      disposed = true;
    };
  }, [held, command, conversationId]);
  const open = useCallback((message: HeldMessage) => {
    Keyboard.dismiss();
    setSelecting(false);
    setActions(null);
    setError(null);
    setEditing(false);
    setHeld(message);
  }, []);
  const message = actions?.messages.find((item) => item.messageId === held?.id);
  const close = () => {
    if (!working) setHeld(null);
  };
  const act = async (method: string) => {
    if (!actions || !message || working) return;
    setWorking(true);
    setError(null);
    try {
      const reply = await mutate(method, {
        conversationId,
        expectedRevision: actions.revision,
        messageId: message.messageId,
        hash: message.hash,
        userIndex: message.userIndex,
        userCount: actions.userCount,
        ...(method === "session.edit" ? { text } : {}),
      });
      void Promise.resolve(refresh()).catch(() => {});
      setHeld(null);
      if (reply.sessionId !== conversationId)
        router.push({
          pathname: "/project/[projectId]/session/[sessionId]",
          params: { projectId, sessionId: reply.sessionId },
        });
    } catch (reason) {
      const error = reason instanceof Error ? reason.message : String(reason);
      setError(error);
      if (error.startsWith("conflict:")) {
        try {
          setActions(
            await command<SessionActions>("session.actions", {
              conversationId,
            }),
          );
        } catch {
          /* Keep the replacement for reconnect. */
        }
      }
    } finally {
      setWorking(false);
    }
  };
  const confirmEdit = () =>
    Alert.alert(
      message?.edit.mode === "copy"
        ? "Continue in a new branch?"
        : `Replace this message and ${message?.edit.laterTurns ?? "its"} later turns?`,
      message?.edit.mode === "copy"
        ? "The desktop creates a new conversation with copied context. The source conversation is preserved."
        : "The desktop rewinds the provider's history to this message, removes later turns and sends your replacement. A provider that cannot rewind may continue in a copied-context branch.",
      [
        { text: "Cancel", style: "cancel" },
        { text: "Send replacement", onPress: () => void act("session.edit") },
      ],
    );
  return (
    <Context value={supported ? open : null}>
      {children}
      <Modal
        visible={!!held}
        transparent
        animationType="slide"
        onRequestClose={close}
      >
        <KeyboardAvoidingView
          style={styles.backdrop}
          behavior={Platform.OS === "ios" ? "padding" : undefined}
        >
          <View style={styles.sheet} accessibilityViewIsModal>
            <ScrollView keyboardShouldPersistTaps="handled">
              <Text style={styles.title}>
                {selecting
                  ? "Select text"
                  : editing
                    ? "Edit message"
                    : "Message actions"}
              </Text>
              {error ? <Text style={styles.error}>{error}</Text> : null}
              {!actions && !error ? <ActivityIndicator /> : null}
              {actions && !message ? (
                <Text style={styles.note}>
                  This message changed or is outside the recent action window.
                  Close the menu and refresh the conversation.
                </Text>
              ) : null}
              {selecting ? (
                <Text selectable style={styles.selection}>
                  {held?.text}
                </Text>
              ) : editing ? (
                <>
                  <Text style={styles.note}>
                    Current message: {message?.text}
                  </Text>
                  <TextInput
                    accessibilityLabel="Replacement message"
                    multiline
                    value={text}
                    onChangeText={setText}
                    editable={!working}
                    style={styles.input}
                  />
                  <Action
                    label={working ? "Replacing message…" : "Send replacement"}
                    disabled={
                      working ||
                      !text.trim() ||
                      !connected ||
                      !message?.edit.allowed
                    }
                    onPress={confirmEdit}
                  />
                </>
              ) : (
                <>
                  <Action
                    label="Select text"
                    onPress={() => setSelecting(true)}
                  />
                  <Action
                    label="Copy"
                    onPress={() => {
                      void Clipboard.setStringAsync(held?.text ?? "");
                      close();
                    }}
                  />
                  {held?.role === "user" ? (
                    <>
                      <Action
                        label="Edit message"
                        disabled={!message?.edit.allowed || !connected}
                        onPress={() => {
                          setText(message?.text ?? held.text);
                          setEditing(true);
                        }}
                      />
                      {!message?.edit.allowed && message?.edit.reason ? (
                        <Text style={styles.note}>{message.edit.reason}</Text>
                      ) : null}
                    </>
                  ) : (
                    <>
                      <Action
                        label={working ? "Creating branch…" : "Fork from here"}
                        disabled={
                          !message?.fork.allowed || working || !connected
                        }
                        onPress={() =>
                          Alert.alert(
                            "Fork from this answer?",
                            "A new conversation contains the history through this answer.",
                            [
                              { text: "Cancel", style: "cancel" },
                              {
                                text: "Fork",
                                onPress: () => void act("session.fork"),
                              },
                            ],
                          )
                        }
                      />
                      {!message?.fork.allowed && message?.fork.reason ? (
                        <Text style={styles.note}>{message.fork.reason}</Text>
                      ) : null}
                    </>
                  )}
                </>
              )}
              <Action label="Close" disabled={working} onPress={close} />
            </ScrollView>
          </View>
        </KeyboardAvoidingView>
      </Modal>
    </Context>
  );
}

function Action({
  label,
  disabled,
  onPress,
}: {
  label: string;
  disabled?: boolean;
  onPress: () => void;
}) {
  const styles = useStyles();
  return (
    <Pressable
      accessibilityRole="button"
      disabled={disabled}
      onPress={onPress}
      style={[styles.action, disabled && styles.disabled]}
    >
      <Text style={styles.actionText}>{label}</Text>
    </Pressable>
  );
}
const useStyles = themedStyles((colors) => ({
  backdrop: {
    flex: 1,
    justifyContent: "flex-end",
    backgroundColor: "rgba(0,0,0,0.4)",
  },
  sheet: {
    maxHeight: "85%",
    backgroundColor: colors.sheet,
    padding: 24,
    paddingBottom: 36,
    borderTopLeftRadius: 28,
    borderTopRightRadius: 28,
  },
  selection: { color: colors.content, fontSize: 17, lineHeight: 25 },
  title: {
    color: colors.content,
    fontSize: 20,
    fontWeight: "600",
    marginBottom: 16,
  },
  action: { paddingVertical: 14 },
  actionText: { color: colors.accent, fontSize: 17 },
  disabled: { opacity: 0.4 },
  note: { color: colors.muted, fontSize: 14, lineHeight: 20 },
  error: { color: colors.deletions, marginBottom: 12 },
  input: {
    color: colors.content,
    backgroundColor: colors.surface,
    padding: 12,
    borderRadius: 12,
    minHeight: 100,
    maxHeight: 250,
    fontSize: 16,
    textAlignVertical: "top",
  },
}));
