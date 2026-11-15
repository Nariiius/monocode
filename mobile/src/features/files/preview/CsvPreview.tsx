import { useMemo, useState } from "react";
import { FlatList, Pressable, ScrollView, Text, View } from "react-native";

import { themedStyles } from "@/ui/theme";

import { parseTable } from "./csv";

/** A CSV or TSV as a table: the first row is the header unless the reader
 *  turns it off, columns scroll sideways, rows are virtualized. */
export function CsvPreview({
  text,
  delimiter,
}: {
  text: string;
  delimiter: "," | "\t";
}) {
  const styles = useStyles();
  const [header, setHeader] = useState(true);
  const table = useMemo(() => parseTable(text, delimiter), [text, delimiter]);
  const columns = table.header.length;
  const body = header ? table.rows : [table.header, ...table.rows];
  return (
    <View style={styles.wrap}>
      <View style={styles.bar}>
        <Text style={styles.count}>
          {table.totalRows} rows · {columns} columns
          {table.truncated ? ` · Showing first ${table.rows.length}` : ""}
        </Text>
        <Pressable
          accessibilityRole="button"
          onPress={() => setHeader((value) => !value)}
        >
          <Text style={styles.link}>{header ? "No header" : "First row is header"}</Text>
        </Pressable>
      </View>
      <ScrollView horizontal contentContainerStyle={styles.scroll}>
        <FlatList
          data={body}
          keyExtractor={(_, index) => String(index)}
          stickyHeaderIndices={header ? [0] : []}
          ListHeaderComponent={
            header ? (
              <Row cells={table.header} header width={columns} />
            ) : null
          }
          renderItem={({ item, index }) => (
            <Row cells={item} width={columns} line={(header ? index + 1 : index) % 2 === 0} />
          )}
          style={styles.table}
        />
      </ScrollView>
    </View>
  );
}

function Row({
  cells,
  header,
  width,
  line,
}: {
  cells: string[];
  header?: boolean;
  width: number;
  line?: boolean;
}) {
  const styles = useStyles();
  return (
    <View style={[styles.row, line && styles.rowLine]}>
      {Array.from({ length: width }, (_, index) => (
        <Text
          key={index}
          numberOfLines={2}
          style={[styles.cell, header && styles.cellHeader]}
        >
          {cells[index] ?? ""}
        </Text>
      ))}
    </View>
  );
}

const CELL = 132;

const useStyles = themedStyles((colors) => ({
  wrap: { flex: 1 },
  bar: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
    paddingHorizontal: 16,
    paddingVertical: 10,
    gap: 12,
  },
  count: { color: colors.muted, fontSize: 12 },
  link: { color: colors.accent, fontSize: 12, fontWeight: "600" },
  scroll: { paddingHorizontal: 12, paddingBottom: 24 },
  table: { flexGrow: 0 },
  row: { flexDirection: "row" },
  rowLine: { backgroundColor: colors.surface },
  cell: {
    width: CELL,
    color: colors.content,
    fontSize: 12.5,
    paddingHorizontal: 8,
    paddingVertical: 7,
  },
  cellHeader: { fontWeight: "700" },
}));
