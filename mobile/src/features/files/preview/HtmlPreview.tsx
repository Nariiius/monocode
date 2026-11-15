import { useMemo } from "react";
import WebView from "react-native-webview";

import { previewHtml } from "./html";

export function HtmlPreview({ text }: { text: string }) {
  const source = useMemo(
    () => ({ html: previewHtml(text), baseUrl: "about:blank" }),
    [text],
  );
  return (
    <WebView
      style={{ flex: 1 }}
      source={source}
      originWhitelist={["*"]}
      javaScriptEnabled={false}
      domStorageEnabled={false}
      allowFileAccess={false}
      allowFileAccessFromFileURLs={false}
      allowUniversalAccessFromFileURLs={false}
      setSupportMultipleWindows={false}
      onShouldStartLoadWithRequest={({ url }) =>
        url === "about:blank" || url.startsWith("about:blank#")
      }
    />
  );
}
