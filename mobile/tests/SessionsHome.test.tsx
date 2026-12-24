import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionsHome } from "@/features/sessions/SessionsHome";
import type { SessionFilter } from "@/features/sessions/SessionFilterMenu";
import type { Project, SessionSummary } from "@/features/workspace/types";

const desk = vi.hoisted(() => ({
  sessions: [] as SessionSummary[],
  composerHeight: 90,
  changed: [] as string[],
  activity: {
    working: [] as SessionSummary[],
    finished: [] as { session: SessionSummary; at: number }[],
  },
}));

const project: Project = {
  id: "project",
  name: "Project",
  path: "/repo",
  branch: "main",
} as Project;

const session = (id: string, title: string, harness = "claude"): SessionSummary =>
  ({
    id,
    projectId: "project",
    title,
    harness,
    model: `${harness}:model`,
    modelName: "Model",
    branch: "main",
    updatedAt: 1,
  }) as SessionSummary;

vi.mock("react-native", () => ({
  ActivityIndicator: () => null,
  StyleSheet: { hairlineWidth: 1, absoluteFill: {} },
  Text: ({ children }: { children?: ReactNode }) => <span>{children}</span>,
  View: ({ children }: { children?: ReactNode }) => <div>{children}</div>,
}));

vi.mock("react-native-reanimated", async () => {
  const { createElement } = await import("react");
  const chain: Record<string, unknown> = {};
  chain.duration = () => chain;
  chain.delay = () => chain;
  const FlatList = ({
    data,
    renderItem,
    ListEmptyComponent,
    contentContainerStyle,
  }: {
    data: SessionSummary[];
    renderItem: (info: { item: SessionSummary; index: number }) => ReactNode;
    ListEmptyComponent?: ReactNode;
    contentContainerStyle?: unknown;
  }) => {
    const flat = Object.assign({}, ...(Array.isArray(contentContainerStyle) ? contentContainerStyle : [contentContainerStyle]));
    return createElement(
      "div",
      { "data-padding-bottom": String((flat as { paddingBottom?: number }).paddingBottom) },
      data.length
        ? data.map((item, index) => createElement("div", { key: item.id }, renderItem({ item, index })))
        : ListEmptyComponent,
    );
  };
  return {
    __esModule: true,
    default: { FlatList },
    Animated: { FlatList },
    FadeIn: chain,
    FadeOut: chain,
    LinearTransition: chain,
  };
});

vi.mock("@/ui/theme", () => ({
  useColors: () => ({ content: "#000", muted: "#888", stroke: "#ddd", background: "#fff" }),
  themedStyles: (build: (colors: Record<string, string>) => object) => () =>
    build({ content: "#000", muted: "#888", stroke: "#ddd", background: "#fff" }),
}));
vi.mock("@/ui/GradualBlur", () => ({ GradualBlur: () => null }));
vi.mock("@/ui/AnimationsPaused", () => ({
  AnimationsPaused: ({ children }: { children?: ReactNode }) => <>{children}</>,
}));
vi.mock("@/features/files/FileSearchBar", () => ({
  SEARCH_BAR: 50,
  FileSearchBar: ({
    value,
    onChange,
    placeholder,
    offset,
  }: {
    value: string;
    onChange: (text: string) => void;
    placeholder?: string;
    offset?: number;
  }) => (
    <input
      aria-label={placeholder}
      data-offset={String(offset)}
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  ),
}));
vi.mock("@/features/background/useEmptyBackground", () => ({
  useEmptyBackground: () => ({ background: null, settings: {} }),
}));
vi.mock("@/features/sessions/EmptySession", () => ({
  EmptySession: () => <div data-empty="true" />,
}));
vi.mock("@/features/sessions/LiveSessions", () => ({
  LiveSessions: ({
    projectId,
    inView,
  }: {
    projectId?: string;
    inView: boolean;
  }) => <div data-live-project={projectId ?? "all"} data-live-in-view={String(inView)} />,
}));
vi.mock("@/features/sessions/activityStore", () => ({
  useSessionActivity: () => desk.activity,
}));
vi.mock("@/features/sessions/SessionCard", () => ({
  SessionCard: ({ session, onPress }: { session: SessionSummary; onPress: () => void }) => (
    <button onClick={onPress}>{session.title}</button>
  ),
}));
vi.mock("@/features/sessions/SessionFilterMenu", () => ({
  NO_FILTER: {},
  filterSessions: (list: SessionSummary[], filter: SessionFilter) =>
    filter.harness ? list.filter((entry) => entry.harness === filter.harness) : list,
  SessionFilterMenu: () => null,
}));
vi.mock("@/features/sessions/SessionScreen", () => ({
  useSessionLayout: () => ({
    pageTop: 10,
    dockBottom: 20,
    composerHeight: desk.composerHeight,
  }),
}));
vi.mock("@/features/sessions/useArrivals", () => ({
  ARRIVE_MS: 100,
  useArrivals: (visible: SessionSummary[]) => ({
    sessions: visible,
    arriving: new Set<string>(),
    moving: false,
  }),
}));
vi.mock("@/features/sessions/useSessionActions", () => ({
  REMOVE_MS: 100,
  useSessionActions: () => ({
    closeOpenRow: () => {},
    showActions: () => {},
    rename: () => {},
    remove: () => {},
    swipeOpened: () => {},
  }),
}));
vi.mock("@/features/sessions/useSessionPages", () => ({
  useSessionPages: () => null,
  visibleSessions: (_pages: unknown, recent: SessionSummary[]) => recent,
}));
vi.mock("@/features/workspace/WorkspaceProvider", () => ({
  useWorkspace: () => ({
    sessions: desk.sessions,
    edited: (entry: SessionSummary) => entry,
    rememberSession: () => {},
  }),
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean })
  .IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLElement;

function render(query = "", filter: SessionFilter = {} as SessionFilter) {
  act(() =>
    root!.render(
      <SessionsHome
        project={project}
        active
        inView
        onOpen={(opened) => desk.changed.push(opened.id)}
        query={query}
        onQueryChange={(text) => desk.changed.push(`query:${text}`)}
        filter={filter}
        onFilterChange={(next) => desk.changed.push(`filter:${JSON.stringify(next)}`)}
        swiping={{ get: () => 0 } as never}
      />,
    ),
  );
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  desk.changed = [];
  desk.composerHeight = 90;
  desk.activity = { working: [], finished: [] };
  desk.sessions = [
    session("one", "Polish the workspace"),
    session("two", "Review tests", "codex"),
    session("three", "Another project's", "claude"),
  ];
  desk.sessions[2] = { ...desk.sessions[2], projectId: "other" };
});

afterEach(() => {
  act(() => root?.unmount());
  container.remove();
  root = null;
});

describe("sessions home", () => {
  it("lists the project's sessions with the search field over the composer", () => {
    render();
    expect(container.textContent).toContain("Polish the workspace");
    expect(container.textContent).toContain("Review tests");
    expect(container.textContent).not.toContain("Another project's");
    // The bar clears the composer's height plus a gap.
    expect(container.querySelector("input")!.getAttribute("data-offset")).toBe("98");
    // The list ends with room for the bar and the blur under it.
    expect(container.querySelector("[data-padding-bottom]")!.getAttribute("data-padding-bottom")).toBe(
      String(20 + 90 + 50 + 16),
    );
  });

  it("hands what is typed back to the screen", () => {
    render();
    const input = container.querySelector("input")!;
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(
        window.HTMLInputElement.prototype,
        "value",
      )!.set!;
      setter.call(input, "mobile");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(desk.changed).toContain("query:mobile");
  });

  it("narrows the rows to the screen's filter", () => {
    render("", { harness: "codex" } as SessionFilter);
    expect(container.textContent).toContain("Review tests");
    expect(container.textContent).not.toContain("Polish the workspace");
  });

  it("mounts all working sessions above the search bar and reserves list space when active", () => {
    render();
    const live = container.querySelector("[data-live-project]");
    expect(live?.getAttribute("data-live-project")).toBe("all");
    expect(live?.getAttribute("data-live-in-view")).toBe("true");

    desk.activity = {
      working: [{ ...session("three", "Another project's"), projectId: "other", busy: true }],
      finished: [],
    };
    render();
    // Reserves 60px pill + 10px gap above the search bar.
    expect(container.querySelector("[data-padding-bottom]")!.getAttribute("data-padding-bottom")).toBe(
      String(20 + 90 + 50 + 16 + 70),
    );
  });

  it("keeps the empty screen, and no search, for a project with nothing in it", () => {
    desk.sessions = [];
    render();
    expect(container.querySelector("[data-empty]")).not.toBeNull();
    expect(container.querySelector("input")).toBeNull();
  });
});
