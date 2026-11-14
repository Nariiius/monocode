import { useEffect, useState } from "react";
import { AppState } from "react-native";
import { DEMO_MODE } from "@/features/connection/demo/config";

/** Query push permissions only for a real connection build. Loading the native
 * module itself starts registration, so the demo must not import it eagerly. */
export function useNotificationsBlocked() {
  const [blocked, setBlocked] = useState(false);
  useEffect(() => {
    if (DEMO_MODE) return;
    let disposed = false;
    const check = () => {
      void import("expo-notifications")
        .then((notifications) => notifications.getPermissionsAsync())
        .then((settings) => {
          if (!disposed) setBlocked(settings.status === "denied" && !settings.canAskAgain);
        })
        .catch(() => {});
    };
    check();
    const subscription = AppState.addEventListener("change", (state) => {
      if (state === "active") check();
    });
    return () => { disposed = true; subscription.remove(); };
  }, []);
  return blocked;
}
