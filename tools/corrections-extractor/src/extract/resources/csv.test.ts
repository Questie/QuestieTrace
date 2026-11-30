import { describe, expect, it } from "vitest";
import { columnIndex, csvFor, parseCsv } from "./csv";

describe("csvFor", () => {
  it("should read a table's export by its name, whatever build it is from", () => {
    const [header] = parseCsv(csvFor("Faction"));

    expect(columnIndex(header, "Name_lang")).toBeGreaterThanOrEqual(0);
  });

  it("should return an empty CSV for a table without an export", () => {
    expect(csvFor("NoSuchTable")).toBe("");
  });
});
