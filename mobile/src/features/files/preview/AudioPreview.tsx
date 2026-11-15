import { useAudioPlayer, useAudioPlayerStatus } from "expo-audio";
import { Pressable, Text, View } from "react-native";

import { Icon } from "@/ui/Icon";
import { themedStyles } from "@/ui/theme";

import type { FilePreview } from "../useFilePreview";
import { formatSize, UnsupportedPreview } from "./parts";

const formatTime = (seconds: number) => {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const whole = Math.floor(seconds);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
};

/** A cached audio file, played by expo-audio. A codec the platform cannot
 *  decode says so instead of playing nothing. */
export function AudioPreview({ preview, uri }: { preview: FilePreview; uri: string }) {
  const styles = useStyles();
  const player = useAudioPlayer({ uri });
  const status = useAudioPlayerStatus(player);
  const failed = status.playbackState === "error" || (status.duration ?? 0) < 0;
  if (failed)
    return (
      <UnsupportedPreview
        preview={preview}
        reason="This device can't play this audio format."
      />
    );
  const duration = status.duration ?? 0;
  const position = status.currentTime ?? 0;
  const progress = duration > 0 ? Math.min(1, position / duration) : 0;
  return (
    <View style={styles.wrap}>
      <Text style={styles.name}>{preview.name}</Text>
      <Text style={styles.meta}>{formatSize(preview.size)} · {preview.mime}</Text>
      <Pressable
        accessibilityRole="button"
        accessibilityLabel={status.playing ? "Pause" : "Play"}
        onPress={() => (status.playing ? player.pause() : player.play())}
        style={styles.button}
      >
        <Icon name={status.playing ? "minus" : "send"} size={22} color="#ffffff" />
      </Pressable>
      <View style={styles.track}>
        <View style={[styles.fill, { width: `${progress * 100}%` }]} />
      </View>
      <View style={styles.times}>
        <Text style={styles.meta}>{formatTime(position)}</Text>
        <Text style={styles.meta}>{formatTime(duration)}</Text>
      </View>
    </View>
  );
}

const useStyles = themedStyles((colors) => ({
  wrap: { flex: 1, alignItems: "center", justifyContent: "center", padding: 24, gap: 10 },
  name: { color: colors.content, fontSize: 17, fontWeight: "600", textAlign: "center" },
  meta: { color: colors.muted, fontSize: 13, fontVariant: ["tabular-nums"] },
  button: {
    width: 64,
    height: 64,
    borderRadius: 32,
    backgroundColor: colors.accent,
    alignItems: "center",
    justifyContent: "center",
    marginTop: 14,
  },
  track: {
    width: "100%",
    height: 4,
    borderRadius: 2,
    backgroundColor: colors.surface,
    marginTop: 16,
    overflow: "hidden",
  },
  fill: { height: 4, backgroundColor: colors.content },
  times: { flexDirection: "row", justifyContent: "space-between", width: "100%", marginTop: 6 },
}));
