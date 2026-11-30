// The DB2 CSV exports in this directory, which only the merge reads. They sit outside the observer
// sources (see store/observer-version.ts), so replacing them never rebuilds the observation store.
// A build suffix in a file name is ignored on purpose: a newer export needs no code change.

import { readdirSync, readFileSync } from "fs";
import { dirname, join } from "path";
import { fileURLToPath } from "url";
import { parseCsv } from "../../resources/csv";

const resourceDir = dirname(fileURLToPath(import.meta.url));

/** The rows of the table's export, `<table>.<build>[.<suffix>].csv`, header first; none when there is no such file. */
export function readMergeCsv(table: string, suffix = ""): string[][] {
  const file = readdirSync(resourceDir).find((name) => name.startsWith(`${table}.`) && name.endsWith(`${suffix}.csv`));
  return file ? parseCsv(readFileSync(join(resourceDir, file), "utf8")) : [];
}
