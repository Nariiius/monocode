import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
} from "react";
import { ActivityIndicator, StyleSheet, Text, View } from "react-native";
import type { SwipeableMethods } from "react-native-gesture-handler/ReanimatedSwipeable";
import Animated, { FadeIn, FadeOut, LinearTransition } from "react-native-reanimated";
import type { SharedValue } from "react-native-reanimated";

import { FileSearchBar, SEARCH_BAR } from "@/features/files/FileSearchBar";
import { useEmptyBackground } from "@/features/background/useEmptyBackground";
import type { Harness, Project, SessionSummary, Worktree } from "@/features/workspace/types";
import { useWorkspace } from "@/features/workspace/WorkspaceProvider";
import { AnimationsPaused } from "@/ui/AnimationsPaused";
import { GradualBlur } from "@/ui/GradualBlur";
import { themedStyles, useColors } from "@/ui/theme";

import { EmptySession } from "./EmptySession";
import { LiveSessions } from "./LiveSessions";
import { SessionCard } from "./SessionCard";
import { useSessionActivity } from "./activityStore";
import {
  filterSessions,
  NO_FILTER,
  SessionFilterMenu,
  type SessionFilter,
} from "./SessionFilterMenu";
import { useSessionLayout } from "./SessionScreen";
import { ARRIVE_MS, useArrivals } from "./useArrivals";
import { REMOVE_MS, useSessionActions } from "./useSessionActions";
import { useSessionPages, visibleSessions } from "./useSessionPages";

const SEARCH_GAP = 8;
const LIVE_GAP = 10;
const LIVE_PILL = 60;
const FINISHED_CARD = 48;
const FINISHED_PEEK = 7;
const FINISHED_PEEKING = 2;

/**
 * A project's home: its sessions, newest first and paged in as the list
 * scrolls, above the composer that starts a new one. Each row swipes left to
 * rename or delete, as on the desktop sidebar. The search field sits over the
 * composer, between the list and what is being typed, so searching and
 * filtering never takes the composer away, with working sessions resting above
 * it. A project with nothing in it keeps the empty screen, its working
 * sessions resting on the composer. The query and filter are the screen's,
 * kept across opening a session and coming back. `active` while the page is in
 * view: it reads the list then, and its spinners only run then.
 */
export function SessionsHome({
  project,
  active,
  inView,
  worktree,
  onOpen,
  query,
  onQueryChange,
  filter,
  onFilterChange,
  swiping,
}: {
  project: Project;
  active: boolean;
  /** In front, on its own page; the working sessions rest only then. */
  inView: boolean;
  worktree?: Worktree;
  onOpen: (session: SessionSummary) => void;
  query: string;
  onQueryChange: (text: string) => void;
  filter: SessionFilter;
  onFilterChange: (filter: SessionFilter) => void;
  /** True while the screen's pages are moving; the ticker holds still then. */
  swiping: SharedValue<boolean>;
}) {
  const colors = useColors();
  const styles = useStyles();
  const { sessions, edited, rememberSession } = useWorkspace();
  const { working, finished } = useSessionActivity();
  const { pageTop, dockBottom, composerHeight } = useSessionLayout();
  const searchOffset = composerHeight + SEARCH_GAP;
  // Room for the search bar over the composer, the blur under it, and any
  // working/finished pills resting above search.
  const baseBottom = dockBottom + searchOffset + SEARCH_BAR + 8;
  const liveReserve =
    (working.length > 0 ? LIVE_PILL + LIVE_GAP : 0) +
    (finished.length > 0
      ? FINISHED_CARD +
        Math.min(finished.length - 1, FINISHED_PEEKING) * FINISHED_PEEK +
        LIVE_GAP
      : 0);
  const bottom = baseBottom + liveReserve;
  const needle = query.trim().toLowerCase();
  const recent = sessions.filter((session) => session.projectId === project.id);
  const empty = recent.length === 0;
  const pages = useSessionPages(project.id, needle, active && !empty);
  const listed = visibleSessions(pages, recent, needle, edited).filter((session) =>
    inWorktree(session, worktree),
  );
  const visible = filterSessions(listed, filter);
  const scope = JSON.stringify([project.id, needle, filter, worktree?.path, !!pages]);
  const arrivals = useArrivals(visible, scope, active);
  // The agents to filter by: those in the list, in the order first seen.
  const harnesses = [...new Set<Harness>(listed.map((session) => session.harness))];
  if (filter.harness && !harnesses.includes(filter.harness)) harnesses.push(filter.harness);
  const narrowed = !!needle || filter !== NO_FILTER || !!worktree;

  const actions = useSessionActions(() => {});
  const { closeOpenRow } = actions;
  useEffect(() => {
    if (!active) closeOpenRow();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active]);

  // The rows' handlers keep their identity, reaching the latest render's
  // through a ref, so a row only re-renders when its own session changes.
  const latest = useRef({ onOpen, rememberSession, actions });
  useLayoutEffect(() => {
    latest.current = { onOpen, rememberSession, actions };
  });
  const handlers = useMemo<RowHandlers>(
    () => ({
      open: (session) => {
        latest.current.rememberSession(session);
        latest.current.onOpen(session);
      },
      showActions: (session) => latest.current.actions.showActions(session),
      rename: (session) => latest.current.actions.rename(session),
      remove: (session) => latest.current.actions.remove(session),
      swipeOpened: (row) => latest.current.actions.swipeOpened(row),
    }),
    [],
  );
  const removingId = actions.removing?.id;
  const { arriving, moving } = arrivals;
  const renderItem = useCallback(
    ({ item }: { item: SessionSummary }) => (
      <SessionRow
        session={item}
        removing={removingId === item.id}
        arriving={arriving.has(item.id)}
        handlers={handlers}
      />
    ),
    [removingId, arriving, handlers],
  );

  return (
    <AnimationsPaused value={!active}>
      <View style={styles.page}>
        {empty ? (
          <ProjectEmptySession
            project={project}
            inView={inView}
            swiping={swiping}
            onOpen={onOpen}
          />
        ) : (
          <>
            <Animated.FlatList
              itemLayoutAnimation={
                actions.removing
                  ? LinearTransition.duration(REMOVE_MS)
                  : moving
                    ? LinearTransition.duration(ARRIVE_MS)
                    : undefined
              }
              data={arrivals.sessions}
              // Re-renders the rows when they start or stop moving, so each takes up the transition.
              extraData={moving}
              keyExtractor={(session) => session.id}
              renderItem={renderItem}
              ItemSeparatorComponent={Divider}
              ListEmptyComponent={
                pages ? (
                  <Text style={styles.empty}>
                    {narrowed ? "No matching sessions." : "No sessions yet."}
                  </Text>
                ) : null
              }
              ListFooterComponent={
                pages?.loadingMore ? (
                  <ActivityIndicator style={styles.more} color={colors.muted} />
                ) : null
              }
              onScrollBeginDrag={closeOpenRow}
              onEndReached={pages?.loadMore}
              onEndReachedThreshold={0.5}
              initialNumToRender={12}
              windowSize={7}
              keyboardDismissMode="interactive"
              keyboardShouldPersistTaps="handled"
              contentContainerStyle={[
                styles.list,
                { paddingTop: pageTop, paddingBottom: bottom },
              ]}
              scrollIndicatorInsets={{ top: pageTop, bottom }}
              showsVerticalScrollIndicator={false}
            />
            <GradualBlur edge="bottom" height={baseBottom} color={colors.background} />
            <FileSearchBar
              value={query}
              onChange={onQueryChange}
              placeholder="Search sessions"
              // Over the composer, and riding up with it as it grows.
              offset={searchOffset}
              accessory={
                <SessionFilterMenu
                  value={filter}
                  onChange={onFilterChange}
                  harnesses={harnesses}
                />
              }
            />
            <View
              pointerEvents="box-none"
              style={[
                styles.live,
                { bottom: dockBottom + searchOffset + SEARCH_BAR + LIVE_GAP },
              ]}
            >
              <LiveSessions
                onOpen={onOpen}
                inView={inView}
                swiping={swiping}
              />
            </View>
          </>
        )}
      </View>
    </AnimationsPaused>
  );
}

/**
 * A new session's empty screen over the project's background, read here so a
 * session, which has no empty screen, doesn't load it as it is pushed. Its
 * sessions at work rest on the composer, a tap away.
 */
function ProjectEmptySession({
  project,
  inView,
  swiping,
  onOpen,
}: {
  project: Project;
  /** In front, on its own page; the working sessions rest only then. */
  inView: boolean;
  swiping: SharedValue<boolean>;
  onOpen: (session: SessionSummary) => void;
}) {
  const { background, settings } = useEmptyBackground(project.id);
  return (
    <EmptySession
      project={project}
      background={background}
      hasPhoto={!!settings.image}
      accessory={
        <LiveSessions
          onOpen={onOpen}
          inView={inView}
          swiping={swiping}
        />
      }
    />
  );
}

/**
 * Whether a session works in `worktree`; any does without one. An older
 * desktop doesn't say where a session works, so it goes by the branch, which
 * only one working copy can have checked out.
 */
function inWorktree(session: SessionSummary, worktree: Worktree | undefined) {
  if (!worktree) return true;
  if (session.worktreePath) return samePath(session.worktreePath, worktree.path);
  return session.branch === worktree.name;
}

function samePath(a: string, b: string) {
  return a.replace(/\/+$/, "") === b.replace(/\/+$/, "");
}

/** A hairline between cards, inset to their text. */
function Divider() {
  const styles = useStyles();
  return <View style={styles.divider} />;
}

type RowHandlers = {
  open: (session: SessionSummary) => void;
  showActions: (session: SessionSummary) => void;
  rename: (session: SessionSummary) => void;
  remove: (session: SessionSummary) => void;
  swipeOpened: (row: SwipeableMethods) => void;
};

/** What a row shows of its session: a fresh list read hands over new objects
 *  for unchanged sessions, which shouldn't re-render their rows. */
function sameRow(a: SessionSummary, b: SessionSummary) {
  return (
    a === b ||
    (a.id === b.id &&
      a.title === b.title &&
      a.busy === b.busy &&
      a.updatedAt === b.updatedAt &&
      a.branch === b.branch &&
      a.model === b.model &&
      a.modelName === b.modelName &&
      a.harness === b.harness)
  );
}

/** A session in the list, re-rendered only when what it shows changes. */
const SessionRow = memo(function SessionRow({
  session,
  removing,
  arriving,
  handlers,
}: {
  session: SessionSummary;
  removing: boolean;
  arriving: boolean;
  handlers: RowHandlers;
}) {
  return (
    <SessionCard
      session={session}
      detailed
      onPress={() => handlers.open(session)}
      onLongPress={() => handlers.showActions(session)}
      onRename={() => handlers.rename(session)}
      onDelete={() => handlers.remove(session)}
      onSwipeOpen={handlers.swipeOpened}
      entering={arriving ? FadeIn.duration(ARRIVE_MS).delay(ARRIVE_MS * 0.3) : undefined}
      exiting={removing ? FadeOut.duration(REMOVE_MS * 0.6) : undefined}
    />
  );
},
(before, after) =>
  before.removing === after.removing &&
  before.arriving === after.arriving &&
  before.handlers === after.handlers &&
  sameRow(before.session, after.session));

const useStyles = themedStyles((colors) => ({
  page: {
    flex: 1,
  },
  live: {
    position: "absolute",
    left: 0,
    right: 0,
  },
  list: {
    paddingHorizontal: 10,
  },
  empty: {
    paddingHorizontal: 14,
    paddingTop: 4,
    color: colors.muted,
    fontSize: 15,
  },
  more: {
    paddingVertical: 16,
  },
  divider: {
    height: StyleSheet.hairlineWidth,
    marginHorizontal: 14,
    backgroundColor: colors.stroke,
  },
}));
