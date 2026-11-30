// Shared helpers for the version-suffixed DB2 CSV resources in this directory
// (a build suffix in the filename is ignored on purpose: swapping in a newer
// build requires no code change). A file is read when its table is first asked for.
// These are the tables the observers need, so they are part of the observer version
// (store/observer-version.ts); tables only the merge reads are in merge/resources/.

import { readdirSync, readFileSync } from "fs";
import { dirname, join } from "path";
import { fileURLToPath } from "url";

const resourceDir = dirname(fileURLToPath(import.meta.url));
const csvByTable = new Map<string, string>();

/** Resolve the raw CSV for a table by filename prefix. Exactly one CSV per table is expected. */
export function csvFor(table: string): string {
  let csv = csvByTable.get(table);
  if (csv === undefined) {
    const file = readdirSync(resourceDir).find((name) => name.startsWith(`${table}.`) && name.endsWith(".csv"));
    csv = file ? readFileSync(join(resourceDir, file), "utf8") : "";
    csvByTable.set(table, csv);
  }
  return csv;
}

/**
 * Parse the small subset of CSV needed by the DB2 exports. The exported files
 * contain quoted fields (for example, "The Barrens"), so splitting on commas is
 * not sufficient.
 */
export function parseCsv(csv: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let inQuotes = false;

  for (let i = 0; i < csv.length; i++) {
    const character = csv[i];

    if (inQuotes) {
      if (character === '"' && csv[i + 1] === '"') {
        field += '"';
        i++;
      } else if (character === '"') {
        inQuotes = false;
      } else {
        field += character;
      }
      continue;
    }

    if (character === '"') {
      inQuotes = true;
    } else if (character === ",") {
      row.push(field);
      field = "";
    } else if (character === "\n") {
      row.push(field);
      rows.push(row);
      row = [];
      field = "";
    } else if (character !== "\r") {
      field += character;
    }
  }

  if (field.length > 0 || row.length > 0) {
    row.push(field);
    rows.push(row);
  }

  return rows;
}

/** Read a named column's index from a CSV header row, or -1 when absent. */
export function columnIndex(header: string[] | undefined, column: string): number {
  if (!header) return -1;
  return header.indexOf(column);
}
