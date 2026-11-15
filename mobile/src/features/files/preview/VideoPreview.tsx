import { useEvent } from "expo";
import { useVideoPlayer, VideoView } from "expo-video";

import type { FilePreview } from "../useFilePreview";
import { UnsupportedPreview } from "./parts";

/** Use the device decoder and native playback controls for cached video. */
export function VideoPreview({
  preview,
  uri,
}: {
  preview: FilePreview;
  uri: string;
}) {
  const player = useVideoPlayer(uri);
  const { status } = useEvent(player, "statusChange", {
    status: player.status,
  });
  if (status === "error") {
    return (
      <UnsupportedPreview
        preview={preview}
        reason="This device can't play this video format."
      />
    );
  }
  return (
    <VideoView
      player={player}
      style={{ flex: 1 }}
      contentFit="contain"
      nativeControls
      fullscreenOptions={{ enable: true }}
    />
  );
}
