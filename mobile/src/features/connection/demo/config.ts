// Explicit opt-in for local development; release builds always use real pairing.
export const DEMO_MODE =
  __DEV__ && process.env.EXPO_PUBLIC_DEMO_MODE === "1";
export const DEMO_FINGERPRINT = "monocode-local-demo";
