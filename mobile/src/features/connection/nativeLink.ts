import { makeCommandId } from "./commandId";
import { DEMO_MODE, DEMO_FINGERPRINT } from "./demo/config";
import { demoRequest } from "./demo/workspace";
import { requireOptionalNativeModule } from "expo";
import { Platform } from "react-native";

export { makeCommandId } from "./commandId";

type NativeLink = {
  execute(input: string): Promise<string>;
  hideScrollEdgeEffects?(testID: string): Promise<boolean>;
  nativeTranscriptVersion?: number;
  typingPostureVersion?: number;
  syncSessionLiveActivity?(snapshot: string): Promise<void>;
};
const module = requireOptionalNativeModule<NativeLink>("MonocodeLink");
// Older development builds and Android retain the existing transcript.
export const hasNativeTranscript =
  !DEMO_MODE && Platform.OS === "ios" && module?.nativeTranscriptVersion === 1;

export const hasTypingPosture =
  Platform.OS === "ios" && module?.typingPostureVersion === 1;

export const hasSessionLiveActivity =
  Platform.OS === "ios" && typeof module?.syncSessionLiveActivity === "function";

export function syncSessionLiveActivity(snapshot: object) {
  return module?.syncSessionLiveActivity?.(JSON.stringify(snapshot));
}

export type Identity = { certificate: string; privateKey: string };
export type Address = { host: string; port: number };
export type Desktop = {
  name: string;
  fingerprint: string;
  addresses: Address[];
  deviceId: string;
};
export type Pairing = { desktop: Desktop; identity: Identity };

export async function nativeCall<T>(input: object): Promise<T> {
  if (!module)
    throw new Error("Rebuild the mobile app to enable desktop connections.");
  const response = JSON.parse(await module.execute(JSON.stringify(input)));
  if (!response.ok)
    throw new Error(response.error ?? "Desktop connection failed");
  return response.result as T;
}
export function request<T>(
  pairing: Pairing,
  method: string,
  params: object = {},
  id = makeCommandId(),
): Promise<T> {
  if (DEMO_MODE && pairing.desktop.fingerprint === DEMO_FINGERPRINT)
    return demoRequest<T>(method, params, id);
  return nativeCall({
    operation: "exchange",
    identity: pairing.identity,
    pin: pairing.desktop.fingerprint,
    addresses: pairing.desktop.addresses,
    request: { version: 1, id, method, params },
  });
}
/**
 * Opens a watch: the desktop keeps the request's stream open and writes each
 * change to it. Pull them with `nextUpdates`; `closeWatch` stops it.
 */
export async function openWatch(
  pairing: Pairing,
  method: string,
  params: object,
): Promise<number> {
  if (DEMO_MODE && pairing.desktop.fingerprint === DEMO_FINGERPRINT)
    throw new Error("Local demo uses conversation snapshots");
  const { watchId } = await nativeCall<{ watchId: number }>({
    operation: "watch",
    identity: pairing.identity,
    pin: pairing.desktop.fingerprint,
    addresses: pairing.desktop.addresses,
    request: { version: 1, id: makeCommandId(), method, params },
  });
  return watchId;
}
/** The updates that arrived, waiting up to `timeoutMs` for the first; throws once the watch ended. */
export async function nextUpdates<T>(
  watchId: number,
  timeoutMs: number,
): Promise<T[]> {
  const { updates } = await nativeCall<{ updates: T[] }>({
    operation: "next",
    watchId,
    timeoutMs,
  });
  return updates;
}
export function closeWatch(watchId: number) {
  return nativeCall({ operation: "unwatch", watchId }).catch(() => {});
}
export { parseInvitation } from "./invitation";

/**
 * Turns off iOS's scroll edge effects on the scroll view tagged `testID`, so
 * only the screen's own gradual blur shows under its header (see
 * ScrollEdgeEffects). Call once the scroll view is laid out.
 */
export function hideScrollEdgeEffects(testID: string) {
  void module?.hideScrollEdgeEffects?.(testID);
}
