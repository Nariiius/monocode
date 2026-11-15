import { Text, View } from "react-native";
import { SvgXml } from "react-native-svg";

import { themedStyles } from "@/ui/theme";

/** An SVG, or the desktop's rendered Mermaid, drawn by react-native-svg.
 *  Scripts and external references are never run or fetched. */
export function SvgPreview({ svg, caption }: { svg: string; caption?: string }) {
  const styles = useStyles();
  return (
    <View style={styles.wrap}>
      <View style={styles.canvas}>
        <SvgXml xml={svg} width="100%" height="100%" />
      </View>
      {caption ? <Text style={styles.caption}>{caption}</Text> : null}
    </View>
  );
}

const useStyles = themedStyles((colors) => ({
  wrap: { flex: 1, padding: 16 },
  canvas: {
    flex: 1,
    backgroundColor: colors.surface,
    borderRadius: 14,
    padding: 12,
  },
  caption: { color: colors.muted, fontSize: 12, marginTop: 10, textAlign: "center" },
}));
