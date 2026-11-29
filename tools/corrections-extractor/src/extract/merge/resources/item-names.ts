// Item names per locale from the ItemSparse DB2 exports in this directory, one per locale:
// ItemSparse.<build>.<locale>.csv. Only the merge reads them, so they sit outside the
// observer sources (see store/observer-version.ts): updating them never rebuilds the store.
// A file is read when its locale is first asked for.

import { readdirSync, readFileSync } from "fs";
import { dirname, join } from "path";
import { fileURLToPath } from "url";
import { columnIndex, parseCsv } from "../../resources/csv";

const resourceDir = dirname(fileURLToPath(import.meta.url));
const namesByLocale = new Map<string, Map<number, string>>();

function loadNames(locale: string): Map<number, string> {
  const names = new Map<number, string>();
  const file = readdirSync(resourceDir).find((name) => name.startsWith("ItemSparse.") && name.endsWith(`.${locale}.csv`));
  if (!file) return names;
  const [header, ...rows] = parseCsv(readFileSync(join(resourceDir, file), "utf8"));
  const idColumn = columnIndex(header, "ID");
  const nameColumn = columnIndex(header, "Display_lang");
  if (idColumn < 0 || nameColumn < 0) return names;
  for (const row of rows) {
    const id = Number(row[idColumn]);
    const name = row[nameColumn]?.trim();
    if (Number.isInteger(id) && name) names.set(id, name);
  }
  return names;
}

/** The item's name in `locale`, or undefined when the locale's ItemSparse CSV does not have it. */
export function itemNameFor(locale: string, id: number): string | undefined {
  let names = namesByLocale.get(locale);
  if (!names) {
    names = loadNames(locale);
    namesByLocale.set(locale, names);
  }
  return names.get(id);
}
