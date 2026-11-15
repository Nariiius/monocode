import { useState } from "react";
import Pdf from "react-native-pdf";

import type { FilePreview } from "../useFilePreview";
import { UnsupportedPreview } from "./parts";

/** Native PDF rendering; links never leave the preview. */
export function PdfPreview({
  preview,
  uri,
}: {
  preview: FilePreview;
  uri: string;
}) {
  const [failed, setFailed] = useState(false);
  if (failed)
    return (
      <UnsupportedPreview
        preview={preview}
        reason="This PDF couldn't be opened. It may be damaged or require a password."
      />
    );
  return (
    <Pdf
      source={{ uri }}
      style={{ flex: 1 }}
      trustAllCerts={false}
      onError={() => setFailed(true)}
      onPressLink={() => {}}
    />
  );
}
