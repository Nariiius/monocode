import { ActivityIndicator, ScrollView, Text, View } from "react-native";

import { themedStyles, useColors } from "@/ui/theme";

import type { FilePreview } from "../useFilePreview";

/** Bytes as "1.2 MB", for a file we will not preview. */
export function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** A file the phone cannot show, said plainly, never a blank screen. */
export function UnsupportedPreview({
  preview,
  reason,
}: {
  preview: FilePreview;
  reason?: string;
}) {
  const styles = useStyles();
  return (
    <View style={styles.center}>
      <Text style={styles.name}>{preview.name}</Text>
      <Text style={styles.size}>
        {formatSize(preview.size)} · {preview.kind}
      </Text>
      <Text style={styles.reason}>{reason ?? preview.reason ?? "This file can't be previewed here."}</Text>
    </View>
  );
}

export function PreviewLoading({ progress }: { progress: number }) {
  const styles = useStyles();
  const colors = useColors();
  return (
    <View style={styles.center}>
      <ActivityIndicator color={colors.muted} />
      {progress > 0 && progress < 1 ? (
        <Text style={styles.size}>{Math.round(progress * 100)}%</Text>
      ) : null}
    </View>
  );
}

export function PreviewError({ message }: { message: string }) {
  const styles = useStyles();
  return (
    <View style={styles.center}>
      <Text style={styles.reason}>{message}</Text>
    </View>
  );
}

/** A source view for SVG, HTML and Mermaid, with the file's text. */
export function SourcePreview({ text }: { text: string }) {
  const styles = useStyles();
  return (
    <ScrollView horizontal contentContainerStyle={styles.codeScroll}>
      <Text style={styles.code} selectable>
        {text}
      </Text>
    </ScrollView>
  );
}

const useStyles = themedStyles((colors) => ({
  center: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    paddingHorizontal: 28,
    gap: 8,
  },
  name: { color: colors.content, fontSize: 17, fontWeight: "600", textAlign: "center" },
  size: { color: colors.muted, fontSize: 13 },
  reason: { color: colors.muted, fontSize: 14, textAlign: "center", lineHeight: 20 },
  codeScroll: { paddingHorizontal: 16, paddingVertical: 12 },
  code: {
    color: colors.content,
    fontSize: 12.5,
    fontFamily: "Menlo",
    lineHeight: 18,
  },
}));
