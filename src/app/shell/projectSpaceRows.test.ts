import { describe, expect, it } from "vitest";
import { SPACE_ROW_SIZE, spaceRows } from "./projectSpaceRows";

const projects = (count: number) =>
  Array.from({ length: count }, (_, index) => `p${index + 1}`);

describe("spaceRows", () => {
  it("uses rows of five", () => {
    expect(SPACE_ROW_SIZE).toBe(5);
  });

  it("returns no rows for no projects", () => {
    expect(spaceRows([])).toEqual([]);
  });

  it("keeps a single full row as one row", () => {
    expect(spaceRows(projects(5)).map((row) => row.length)).toEqual([5]);
  });

  it("wraps the sixth project onto a new row", () => {
    expect(spaceRows(projects(6)).map((row) => row.length)).toEqual([5, 1]);
  });

  it("lays thirteen projects out as 5, 5, 3", () => {
    expect(spaceRows(projects(13)).map((row) => row.length)).toEqual([5, 5, 3]);
  });

  it("keeps every project once and in order", () => {
    expect(spaceRows(projects(13)).flat()).toEqual(projects(13));
  });
});
