import { columnIndex, csvFor, parseCsv } from "./csv";

const factionIdByName = new Map<string, number>();
const [header, ...rows] = parseCsv(csvFor("Faction"));
const idColumn = columnIndex(header, "ID");
const nameColumn = columnIndex(header, "Name_lang");
if (idColumn >= 0 && nameColumn >= 0) {
  for (const row of rows) {
    const id = Number(row[idColumn]);
    const name = row[nameColumn]?.trim().toLocaleLowerCase();
    if (Number.isInteger(id) && name && !factionIdByName.has(name)) factionIdByName.set(name, id);
  }
}

export function factionIdForName(name: string): number | null {
  return factionIdByName.get(name.trim().toLocaleLowerCase()) ?? null;
}
