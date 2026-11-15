import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  SessionMessageActions,
  useSessionMessageActions,
} from "@/features/sessions/SessionMessageActions";

const app = vi.hoisted(() => ({
  supported: true,
  command: vi.fn(),
  refresh: vi.fn(),
  alert: vi.fn(),
  push: vi.fn(),
}));
vi.mock("expo-router", () => ({ router: { push: app.push } }));
vi.mock("expo-clipboard", () => ({ setStringAsync: vi.fn() }));
vi.mock("@/features/connection/ConnectionProvider", () => ({
  useCapability: () => app.supported,
  useConnection: () => ({
    command: app.command,
    refresh: app.refresh,
    connected: true,
  }),
}));
vi.mock("@/ui/theme", () => ({
  themedStyles: (fn: (colors: object) => object) => () => fn({}),
}));
vi.mock("react-native", () => ({
  Platform: { OS: "ios" },
  Keyboard: { dismiss: vi.fn() },
  Alert: { alert: app.alert },
  Modal: ({ children, visible }: { children: ReactNode; visible: boolean }) =>
    visible ? <div role="dialog">{children}</div> : null,
  View: ({ children }: { children?: ReactNode }) => <div>{children}</div>,
  KeyboardAvoidingView: ({ children }: { children?: ReactNode }) => (
    <div>{children}</div>
  ),
  ScrollView: ({ children }: { children?: ReactNode }) => <div>{children}</div>,
  Text: ({ children }: { children?: ReactNode }) => <span>{children}</span>,
  ActivityIndicator: () => <span>Loading</span>,
  Pressable: ({
    children,
    disabled,
    onPress,
  }: {
    children: ReactNode;
    disabled?: boolean;
    onPress: () => void;
  }) => (
    <button disabled={disabled} onClick={onPress}>
      {children}
    </button>
  ),
  TextInput: ({
    value,
    onChangeText,
  }: {
    value: string;
    onChangeText: (text: string) => void;
  }) => (
    <textarea
      value={value}
      onInput={(event) => onChangeText(event.currentTarget.value)}
      readOnly
    />
  ),
}));

const eligibility = () => ({
  revision: "current",
  userCount: 2,
  fork: { allowed: true },
  retry: { allowed: false },
  messages: [
    {
      messageId: "r0",
      id: "r0",
      role: "user",
      text: "Original",
      userIndex: 0,
      hash: "content-hash",
      edit: { allowed: true, mode: "rewind" },
      fork: { allowed: false },
    },
  ],
});
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
function Open() {
  const open = useSessionMessageActions();
  return (
    <button
      disabled={!open}
      onClick={() => open?.({ id: "r0", role: "user", text: "Original" })}
    >
      Open actions
    </button>
  );
}
const button = (text: string) =>
  Array.from(host.querySelectorAll("button")).find(
    (node) => node.textContent === text,
  )!;
async function click(text: string) {
  await act(async () => {
    button(text).click();
  });
}
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.clearAllMocks();
  app.supported = true;
  app.command.mockImplementation(async (method: string) =>
    method === "session.actions"
      ? eligibility()
      : { sessionId: "session", result: "rewound" },
  );
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});
async function render() {
  await act(async () =>
    root.render(
      <SessionMessageActions conversationId="session" projectId="project">
        <Open />
      </SessionMessageActions>,
    ),
  );
}
it("hides the message entry point for an older desktop", async () => {
  app.supported = false;
  await render();
  expect(button("Open actions").disabled).toBe(true);
  expect(app.command).not.toHaveBeenCalled();
});
it("confirms replacement and sends stable message identity with the current revision", async () => {
  await render();
  await click("Open actions");
  await click("Edit message");
  await act(async () => {
    const input = host.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      "value",
    )!.set!.call(input, "Replacement 👋");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click("Send replacement");
  expect(app.alert.mock.calls[0][0]).toContain("later turns");
  expect(app.command).toHaveBeenCalledTimes(1);
  await act(async () => {
    await app.alert.mock.calls[0][2][1].onPress();
  });
  expect(app.command).toHaveBeenLastCalledWith(
    "session.edit",
    {
      conversationId: "session",
      expectedRevision: "current",
      messageId: "r0",
      hash: "content-hash",
      userIndex: 0,
      userCount: 2,
      text: "Replacement 👋",
    },
    expect.any(String),
  );
  expect(app.refresh).toHaveBeenCalledTimes(1);
  expect(host.querySelector('[role="dialog"]')).toBeNull();
});
it("shows desktop eligibility explanations and disables editing", async () => {
  const state = eligibility();
  Object.assign(state.messages[0].edit, {
    allowed: false,
    reason: "The desktop composer contains a draft",
  });
  app.command.mockResolvedValue(state);
  await render();
  await click("Open actions");
  expect(button("Edit message").disabled).toBe(true);
  expect(host.textContent).toContain("desktop composer");
});
it("preserves the replacement after a stale-history rejection", async () => {
  app.command.mockImplementation(async (method: string) => {
    if (method === "session.actions") return eligibility();
    throw new Error("conflict: Conversation changed");
  });
  await render();
  await click("Open actions");
  await click("Edit message");
  await click("Send replacement");
  await act(async () => {
    await app.alert.mock.calls[0][2][1].onPress();
  });
  expect(host.textContent).toContain("conflict: Conversation changed");
  expect(host.querySelector("textarea")?.value).toBe("Original");
  expect(app.refresh).not.toHaveBeenCalled();
});

it("keeps text selection available from the message menu", async () => {
  await render();
  await click("Open actions");
  await click("Select text");
  expect(host.textContent).toContain("Original");
  expect(button("Edit message")).toBeUndefined();
});
