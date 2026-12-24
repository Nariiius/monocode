import { useEffect } from "react";
import { AppState } from "react-native";

import { useConnection } from "@/features/connection/ConnectionProvider";
import {
  hasSessionLiveActivity,
  syncSessionLiveActivity,
} from "@/features/connection/nativeLink";
import { useLiveActivitySessions } from "@/features/sessions/activityStore";
import { useLiveActivityPreference } from "@/features/settings/notifications";
import { liveActivitySnapshot } from "./liveActivitySnapshot";

export function SessionLiveActivities() {
  const { pairing, restoring, connected, catalog, selection } = useConnection();
  const [enabled] = useLiveActivityPreference();
  const { ready, working, recentlyEnded } = useLiveActivitySessions();
  const desktopID = enabled ? pairing?.desktop.fingerprint ?? null : null;

  useEffect(() => {
    if (!hasSessionLiveActivity || restoring) return;
    if (desktopID && connected && !ready) return;
    const sync = () => {
      const snapshot = liveActivitySnapshot(
        desktopID, connected, catalog, selection, working, recentlyEnded,
      );
      void syncSessionLiveActivity(snapshot)?.catch((error) =>
        console.warn("Could not update the session Live Activity", error),
      );
      return snapshot.activeSessionIDs.length > 0;
    };
    if (!sync()) return;

    // An unchanged desktop catalog keeps the same object. Refresh the activity's
    // stale date while foreground polling still confirms that the host is online.
    const heartbeat = setInterval(() => {
      if (AppState.currentState === "active") sync();
    }, 30_000);
    return () => clearInterval(heartbeat);
  }, [restoring, desktopID, connected, catalog, selection, ready, working, recentlyEnded]);

  return null;
}
