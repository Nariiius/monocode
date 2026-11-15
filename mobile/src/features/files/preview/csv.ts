/** RFC 4180 CSV/TSV: quoted fields, doubled quotes, CRLF or LF, a leading BOM,
 *  ragged rows padded. Rows and columns are capped so a huge export still
 *  opens quickly; callers say so when `truncated` is set. */
export type Table = {
  header: string[];
  rows: string[][];
  truncated: boolean;
  totalRows: number;
};

export const MAX_ROWS = 2_000;
export const MAX_COLUMNS = 200;

export function parseTable(source: string, delimiter: "," | "\t" = ","): Table {
  const text = source.replace(/^\uFEFF/, "");
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  let total = 0;
  const pushField = () => {
    if (row.length < MAX_COLUMNS) row.push(field);
    field = "";
  };
  const pushRow = () => {
    pushField();
    total += 1;
    // The header takes one slot of its own, so a full page still has MAX_ROWS rows.
    if (rows.length < MAX_ROWS + 1) rows.push(row);
    row = [];
  };
  for (let index = 0; index < text.length; index++) {
    const character = text[index]!;
    if (quoted) {
      if (character === '"') {
        if (text[index + 1] === '"') {
          field += '"';
          index += 1;
        } else {
          quoted = false;
        }
      } else {
        field += character;
      }
      continue;
    }
    if (character === '"' && field.length === 0) {
      quoted = true;
    } else if (character === delimiter) {
      pushField();
    } else if (character === "\n" || character === "\r") {
      if (character === "\r" && text[index + 1] === "\n") index += 1;
      pushRow();
    } else {
      field += character;
    }
  }
  if (field.length > 0 || row.length > 0) pushRow();
  const [header = [], ...body] = rows;
  const width = body.reduce((most, cells) => Math.max(most, cells.length), header.length);
  const pad = (cells: string[]) =>
    Array.from({ length: width }, (_, index) => cells[index] ?? "");
  // `total` counts the header too, even once rows stop being kept.
  const totalRows = Math.max(0, total - 1);
  return {
    header: pad(header),
    rows: body.map(pad),
    truncated: totalRows > body.length,
    totalRows,
  };
}
