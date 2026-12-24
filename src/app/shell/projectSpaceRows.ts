/** Projects per row in the inset sidebar's project bar. */
export const SPACE_ROW_SIZE = 5;

/**
 * Splits the projects into rows of `size`, in order: the last row holds what
 * remains. Every project appears in exactly one row.
 */
export function spaceRows<T>(items: readonly T[], size = SPACE_ROW_SIZE): T[][] {
  const rows: T[][] = [];
  for (let index = 0; index < items.length; index += size) {
    rows.push(items.slice(index, index + size));
  }
  return rows;
}
