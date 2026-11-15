import { useState } from "react";
import { Image, Pressable, Text, View } from "react-native";

import { themedStyles } from "@/ui/theme";

import type { FilePreview } from "../useFilePreview";
import { formatSize, UnsupportedPreview } from "./parts";

/** An image from the cache file the chunk reader wrote. Formats the platform
 *  decoder refuses say so, with the file's name and size. */
export function ImagePreview({
  preview,
  uri,
  onSource,
}: {
  preview: FilePreview;
  uri: string;
  onSource?: () => void;
}) {
  const styles = useStyles();
  const [failed, setFailed] = useState(false);
  const [natural, setNatural] = useState<{ width: number; height: number } | null>(
    preview.width && preview.height
      ? { width: preview.width, height: preview.height }
      : null,
  );
  if (failed)
    return (
      <UnsupportedPreview
        preview={preview}
        reason={`Preview isn't supported on this device for ${preview.mime}.`}
      />
    );
  return (
    <View style={styles.wrap}>
      <Image
        source={{ uri }}
        style={styles.image}
        resizeMode="contain"
        accessibilityLabel={preview.name}
        onError={() => setFailed(true)}
        onLoad={(event) => {
          const source = event.nativeEvent?.source;
          if (source?.width && source?.height)
            setNatural({ width: source.width, height: source.height });
        }}
      />
      <View style={styles.footer}>
        <Text style={styles.meta}>
          {natural ? `${natural.width} × ${natural.height} · ` : ""}
          {formatSize(preview.size)}
        </Text>
        {onSource ? (
          <Pressable accessibilityRole="button" onPress={onSource}>
            <Text style={styles.link}>Source</Text>
          </Pressable>
        ) : null}
      </View>
    </View>
  );
}

const useStyles = themedStyles((colors) => ({
  wrap: { flex: 1, justifyContent: "center" },
  image: { flex: 1, margin: 16 },
  footer: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
    paddingHorizontal: 20,
    paddingBottom: 24,
  },
  meta: { color: colors.muted, fontSize: 13 },
  link: { color: colors.accent, fontSize: 13, fontWeight: "600" },
}));
