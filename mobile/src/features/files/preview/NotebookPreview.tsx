import { useMemo } from "react";
import { Image, ScrollView, Text, View } from "react-native";

import { Markdown } from "@/features/sessions/Markdown";
import { themedStyles } from "@/ui/theme";

import { PreviewError } from "./parts";

/** How much of one cell's output is shown; notebooks can carry megabytes. */
const MAX_OUTPUT = 20_000;

type Cell = {
  cell_type?: string;
  source?: string | string[];
  outputs?: {
    output_type?: string;
    text?: string | string[];
    data?: Record<string, unknown>;
  }[];
};

function source(cell: Cell): string {
  const value = cell.source ?? "";
  return Array.isArray(value) ? value.join("") : value;
}

function outputText(outputs: Cell["outputs"]): { text: string; images: string[] } {
  const text: string[] = [];
  const images: string[] = [];
  for (const output of outputs ?? []) {
    const plain = output.text ?? output.data?.["text/plain"];
    if (typeof plain === "string" || Array.isArray(plain)) {
      const value = Array.isArray(plain) ? plain.join("") : plain;
      text.push(value.slice(0, MAX_OUTPUT));
    }
    const image = output.data?.["image/png"];
    if (typeof image === "string") images.push(image.replace(/\s+/g, ""));
    const html = output.data?.["text/html"];
    if (html && !plain) text.push("[Output not shown]");
  }
  return { text: text.join("\n").slice(0, MAX_OUTPUT), images };
}

/** A notebook read as a document: Markdown cells rendered, code cells as
 *  source, text and PNG outputs shown. Nothing here can execute a cell. */
export function NotebookPreview({ text }: { text: string }) {
  const styles = useStyles();
  const cells = useMemo(() => {
    try {
      const parsed = JSON.parse(text) as { cells?: Cell[] };
      return Array.isArray(parsed.cells) ? parsed.cells : null;
    } catch {
      return null;
    }
  }, [text]);
  if (!cells) return <PreviewError message="This notebook can't be read." />;
  return (
    <ScrollView contentContainerStyle={styles.content}>
      {cells.map((cell, index) => {
        const body = source(cell);
        if (cell.cell_type === "markdown") {
          return (
            <View key={index} style={styles.markdown}>
              <Markdown text={body} />
            </View>
          );
        }
        const output = outputText(cell.outputs);
        return (
          <View key={index} style={styles.cell}>
            <Text style={styles.code} selectable>
              {body}
            </Text>
            {output.text ? (
              <Text style={styles.output} selectable>
                {output.text}
              </Text>
            ) : null}
            {output.images.map((image, picture) => (
              <Image
                key={picture}
                source={{ uri: `data:image/png;base64,${image}` }}
                style={styles.image}
                resizeMode="contain"
              />
            ))}
          </View>
        );
      })}
    </ScrollView>
  );
}

const useStyles = themedStyles((colors) => ({
  content: { padding: 16, paddingBottom: 40, gap: 12 },
  markdown: { gap: 4 },
  cell: {
    backgroundColor: colors.surface,
    borderRadius: 12,
    padding: 12,
    gap: 8,
  },
  code: { color: colors.content, fontFamily: "Menlo", fontSize: 12.5, lineHeight: 18 },
  output: { color: colors.muted, fontFamily: "Menlo", fontSize: 12, lineHeight: 17 },
  image: { width: "100%", height: 220 },
}));
