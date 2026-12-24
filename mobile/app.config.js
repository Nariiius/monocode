// Keep the review build separate from the paired mobile installation.
module.exports = ({ config }) => {
  config = {
    ...config,
    plugins: [
      ...(config.plugins ?? []),
      "expo-video",
      "react-native-blob-util",
      "./plugins/with-session-live-activity",
      "./plugins/with-spaces-safe-updates",
    ],
  };
  if (process.env.IOS_BUNDLE_IDENTIFIER) {
    config = {
      ...config,
      ios: {
        ...config.ios,
        bundleIdentifier: process.env.IOS_BUNDLE_IDENTIFIER,
      },
    };
  }
  return process.env.EXPO_PUBLIC_DEMO_MODE === "1"
    ? {
        ...config,
        name: "Monocode Demo",
        scheme: "monocode-demo",
        ios: {
          ...config.ios,
          bundleIdentifier: "dev.usemono.mobile.demo",
          infoPlist: {
            ...config.ios?.infoPlist,
            CFBundleDisplayName: "Monocode Demo",
          },
        },
        updates: { ...config.updates, enabled: false },
      }
    : config;
};
