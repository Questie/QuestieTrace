// Turns a per-entity record map into a paste-ready Questie "forever*Traces"
// corrections module - a `QuestieLoader` module exposing a single `:Load()`
// function that returns a sparse map of entityId -> { [entityKeys.field] = value }.
//
// Unlike a full DB dump, this only ever emits fields we actually have an
// aggregated Fact for (see emit/npc.ts); entities with no corrected fields are
// omitted entirely, and fields with no observer/no data are never defaulted.
// This matches how Questie's own `Database/Custom/Fixes/foreverNPCFixes.lua`
// (etc.) is structured: a set of overrides layered on top of the base DB, not
// a replacement for it.
//
// The emitted Lua module name and filename follow the pattern `Forever{Entity}Traces`
// / `forever{Entity}Traces.lua` (e.g. `ForeverItemTraces` / `foreverItemTraces.lua`).

import { ALLIANCE, HORDE } from "../merge/quest/characterRequirements";

export interface CorrectionsWriterHeader {
  sourceFileNames: string[];
  sessionCount: number;
  generatedAt: Date;
}

/** Renders an object key as a Lua table constructor key, e.g. `["creatures"]` or `[7]`. */
function luaKey(key: string): string {
  return /^\d+$/.test(key) ? `[${key}]` : `[${luaString(key)}]`;
}

/** Checks if value looks like a starter/finisher type table with positional arrays. */
function getPositionalArrays(value: unknown): { arrays: number[][]; type: string } | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const keys = Object.keys(value).sort();

  // Check for startedBy pattern: creatures, items, objects
  if (keys.length >= 1 && keys.length <= 3) {
    const validKeys = new Set(["creatures", "items", "objects"]);
    if (keys.every((k) => validKeys.has(k))) {
      const obj = value as { creatures?: number[]; objects?: number[]; items?: number[] };
      // Could be startedBy (3 positions) or questEnds/finishedBy (2 positions)
      if (keys.includes("items")) {
        // Has items -> startedBy pattern
        return { arrays: [obj.creatures ?? [], obj.objects ?? [], obj.items ?? []], type: "startedBy" };
      } else {
        // No items -> finishedBy/questEnds pattern
        return { arrays: [obj.creatures ?? [], obj.objects ?? []], type: "finishedBy" };
      }
    }
  }

  return null;
}

/** Maps internal field names to QuestieDB keys table field names.
 * Some fields use an "_add" suffix in the output to distinguish correction
 * fields from base DB fields (e.g., startedBy vs startedBy_add). */
const QUESTIE_FIELD_MAP: Record<string, string> = {
  startedBy: "startedBy_add",
  finishedBy: "finishedBy_add",
  questStarts: "questStarts_add",
  questEnds: "questEnds_add",
  npcDrops: "npcDrops_add",
  objectDrops: "objectDrops_add",
};

/** Returns the QuestieDB keys table field name for a given internal field name. */
function getQuestieFieldName(fieldName: string): string {
  return QUESTIE_FIELD_MAP[fieldName] ?? fieldName;
}

/** Set of field names to exclude from export. Internal field names.
 * We exclude these for now as the little data we have might generate too many incorrect entries. */
const EXPORT_EXCLUDED_FIELDS: Set<string> = new Set([
  "requiredLevel",
  "zoneOrSort",
]);

/** Returns true if the field should be excluded from export. */
function isFieldExcluded(fieldName: string): boolean {
  return EXPORT_EXCLUDED_FIELDS.has(fieldName);
}

/** Escapes a string as a Lua 5.1 string literal body, including control
 * characters (e.g. the embedded \r\n the WoW client returns for some NPC names
 * and gossip text) that would otherwise break the emitted file. Lua 5.1 has no
 * \xHH escape, so unmapped control chars use zero-padded decimal form. */
export function luaString(value: string): string {
  const escaped = value
    .replace(/[\\"]/g, "\\$&")
    .replace(/[\b\f\n\r\t\v]/g, (ch) => {
      switch (ch) {
        case "\b": return "\\b";
        case "\f": return "\\f";
        case "\n": return "\\n";
        case "\r": return "\\r";
        case "\t": return "\\t";
        default: return "\\v";
      }
    })
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0006\u000e-\u001f\u007f]/g, (ch) => `\\${ch.charCodeAt(0).toString().padStart(3, "0")}`);
  return `"${escaped}"`;
}

function luaValue(value: unknown): string {
  if (value === null || value === undefined) {
    return "nil";
  }
  if (typeof value === "number") {
    return Number.isFinite(value) ? String(value) : "nil";
  }
  if (typeof value === "boolean") {
    return value ? "true" : "false";
  }
  if (typeof value === "string") {
    return luaString(value);
  }
  if (Array.isArray(value)) {
    return value.length === 0 ? "nil" : `{${value.map((v) => luaValue(v)).join(",")}}`;
  }
  if (typeof value === "object") {
    // Special case: positional tables for starter/finisher types
    // { creatures: [...], objects: [...], items: [...] } → {{...},{...},{...}}
    // Omit trailing empty arrays (render as nil) to match Questie convention
    const positional = getPositionalArrays(value);
    if (positional) {
      const pos = [...positional.arrays];
      // Omit trailing empty arrays
      while (pos.length > 0 && pos[pos.length - 1].length === 0) {
        pos.pop();
      }
      if (pos.length === 0) return "nil";
      return `{${pos.map((arr) => luaValue(arr)).join(",")}}`;
    }
    const entries = Object.entries(value as Record<string, unknown>);
    if (entries.length === 0) {
      return "nil";
    }

    return `{${entries.map(([key, entryValue]) => {
      const rendered = luaValue(entryValue);
      // Flat arrays of numbers (e.g. quest objectives IDs) must be wrapped in an
      // extra table layer so Questie reads them as {[idx] = {{id1, id2, ...}}}.
      if (Array.isArray(entryValue) && entryValue.every((v) => typeof v === "number")) {
        return `${luaKey(key)}={${rendered}}`;
      }
      return `${luaKey(key)}=${rendered}`;
    }).join(",")}}`;
  }
  throw new Error(`luaValue: unsupported value type ${typeof value} (${JSON.stringify(value)})`);
}

/** The `[id] = { [keys.field] = value, ... },` lines of `records`, sorted by id, indented by `indent`. */
function renderRecords(
  records: Map<number, Record<string, unknown>>,
  keysLocalName: string,
  fieldNameFor: (fieldName: string) => string,
  indent = "        ",
  names: Map<number, string> = new Map(),
): string[] {
  const lines: string[] = [];
  const sortedIds = [...records.keys()].sort((a, b) => a - b);
  for (const id of sortedIds) {
    const record = records.get(id);
    const fieldNames = record ? Object.keys(record) : [];
    if (fieldNames.length === 0) continue;

    const name = names.get(id)?.replace(/\s+/g, " ").trim();
    lines.push(`${indent}[${id}] = {${name ? ` -- ${name}` : ""}`);
    for (const fieldName of fieldNames) {
      if (isFieldExcluded(fieldName)) continue;
      const value = record![fieldName];
      let rendered: string;
      // Quest objectives use a positional table: {creatureObj, objectObj, itemObj, reputationObj, killCreditObj}.
      // Missing positions become nil so indices line up (e.g. only items → {nil,nil,{{id}}}).
      // Each objective ID must be wrapped in its own table: {{id1},{id2},...}
      if (fieldName === "objectives" && typeof value === "object" && value !== null && !Array.isArray(value)) {
        const obj = value as Record<number, number[]> & {
          creatureIcons?: Record<number, string>;
          5?: Array<{ ids: number[]; baseId: number; icon?: string }>;
        };
        const positions: (unknown[] | null)[] = [obj[1] ?? null, obj[2] ?? null, obj[3] ?? null, obj[4] ?? null, obj[5] ?? null];
        // An objectives table without any objective is never written.
        if (positions.every((position) => position === null)) continue;
        // Drop trailing nulls only if at least one position is filled
        while (positions.length > 1 && positions[positions.length - 1] === null) {
          positions.pop();
        }
        // Position 4 (reputation) is a single {faction, value} pair, not a list of ids.
        // Creatures matched by an objective's progress carry a map icon: {id,nil,Questie.ICON_TYPE_TALK} (or _EVENT, _INTERACT).
        // Position 5 holds kill credits: {{ids},baseId,nil,Questie.ICON_TYPE_SLAY}.
        const iconOf = (type: string | undefined) => (type ? `Questie.ICON_TYPE_${type.toUpperCase()}` : undefined);
        const renderId = (i: number, id: number) => {
          const icon = iconOf(i === 0 ? obj.creatureIcons?.[id] : undefined);
          return icon ? `{${id},nil,${icon}}` : `{${id}}`;
        };
        const renderKillCredit = (credit: { ids: number[]; baseId: number; icon?: string }) => {
          const icon = iconOf(credit.icon);
          return `{{${credit.ids.join(",")}},${credit.baseId}${icon ? `,nil,${icon}` : ""}}`;
        };
        const renderedPositions = positions.map((p, i) => {
          if (p === null) return "nil";
          if (i === 3) return `{${p.join(",")}}`;
          if (i === 4) return `{${(p as Array<{ ids: number[]; baseId: number; icon?: string }>).map(renderKillCredit).join(",")}}`;
          return `{${(p as number[]).map((id) => renderId(i, id)).join(",")}}`;
        });
        rendered = `{${renderedPositions.join(",")}}`;
      } else if (fieldName === "requiredRaces" && typeof value === "number") {
        rendered = renderMask(value, "raceIDs", RACE_NAMES, RACE_GROUPS);
      } else if (fieldName === "requiredClasses" && typeof value === "number") {
        rendered = renderMask(value, "classIDs", CLASS_NAMES, { 0: "NONE" });
      } else {
        rendered = luaValue(value);
      }
      const outputFieldName = fieldNameFor(fieldName);
      lines.push(`${indent}    [${keysLocalName}.${outputFieldName}] = ${rendered},`);
    }
    lines.push(`${indent}},`);
  }

  return lines;
}

// QuestieDB.raceKeys and classKeys of Forever (src/corrections/enum/expansions.lua), by mask bit.
const RACE_NAMES: Array<[bit: number, name: string]> = [
  [1, "HUMAN"],
  [2, "ORC"],
  [4, "DWARF"],
  [8, "NIGHT_ELF"],
  [16, "UNDEAD"],
  [32, "TAUREN"],
  [64, "GNOME"],
  [128, "TROLL"],
  [256, "GOBLIN"],
  [4294967296, "SKYBORNE_ALLIANCE"],
  [8589934592, "SKYBORNE_HORDE"],
];
const RACE_GROUPS: Record<number, string> = { 0: "NONE", [ALLIANCE.mask]: "ALL_ALLIANCE", [HORDE.mask]: "ALL_HORDE" };
const CLASS_NAMES: Array<[bit: number, name: string]> = [
  [1, "WARRIOR"],
  [2, "PALADIN"],
  [4, "HUNTER"],
  [8, "ROGUE"],
  [16, "PRIEST"],
  [32, "DEATH_KNIGHT"],
  [64, "SHAMAN"],
  [128, "MAGE"],
  [256, "WARLOCK"],
  [512, "MONK"],
  [1024, "DRUID"],
];

/** The locals quest modules write required races and classes with. */
function maskTableLocals(keysLocalName: string): string[] {
  return keysLocalName === "questKeys" ? ["    local raceIDs = QuestieDB.raceKeys", "    local classIDs = QuestieDB.classKeys"] : [];
}

/**
 * A race or class mask as a sum of QuestieDB's names ("raceIDs.SKYBORNE_ALLIANCE + raceIDs.SKYBORNE_HORDE"),
 * as manual corrections write them; bits without a name stay a number in the sum.
 */
function renderMask(mask: number, tableName: string, names: Array<[number, string]>, groups: Record<number, string>): string {
  if (groups[mask] !== undefined) return `${tableName}.${groups[mask]}`;
  const parts: string[] = [];
  let rest = mask;
  for (const [bit, name] of names) {
    if (Math.floor(rest / bit) % 2 !== 1) continue;
    parts.push(`${tableName}.${name}`);
    rest -= bit;
  }
  if (rest > 0) parts.push(String(rest));
  return parts.join(" + ");
}

/**
 * @param moduleName e.g. "ForeverNpcTraces" - becomes the QuestieLoader module name.
 * @param keysLocalName e.g. "npcKeys" - the `QuestieDB.<keysLocalName>` field-key table used
 *   to translate each record's field names into their real Questie key lookups.
 * @param records entityId -> only the fields that were actually extracted (already sparse,
 *   see emit/npc.ts); entities with an empty record are skipped.
 */
export function writeQuestieCorrectionsLua(
  moduleName: string,
  keysLocalName: string,
  records: Map<number, Record<string, unknown>>,
  header: CorrectionsWriterHeader,
): string {
  const lines: string[] = [
    `---@class ${moduleName}`,
    `local ${moduleName} = QuestieLoader:CreateModule("${moduleName}")`,
    "",
    "---@type QuestieDB",
    'local QuestieDB = QuestieLoader:ImportModule("QuestieDB")',
    "",
    ...generatedHeader(header),
    `function ${moduleName}:Load()`,
    `    local ${keysLocalName} = QuestieDB.${keysLocalName}`,
    ...maskTableLocals(keysLocalName),
    "",
    "    return {",
  ];

  lines.push(...renderRecords(records, keysLocalName, getQuestieFieldName));
  lines.push("    }");
  lines.push("end");

  return lines.join("\n");
}

/** The lines naming the generator and its input, shared by both module kinds. */
function generatedHeader(header: CorrectionsWriterHeader): string[] {
  return [
    "-- Generated by QuestieTrace extract (tools/corrections-extractor)",
    `-- Source trace files: ${header.sourceFileNames.length}`,
    `-- Sessions aggregated: ${header.sessionCount}`,
    `-- Generated at: ${header.generatedAt.toISOString()}`,
  ];
}

/**
 * A Dynamic Corrections module: `:LoadDynamic()` returns the corrections of the player's faction,
 * for values that differ between Alliance and Horde (see merge/quest/factionSplit.ts). Unlike the
 * static module, fields keep their plain names: a faction's value replaces the base value instead of
 * adding to it, which would keep the other faction's NPCs.
 */
export function writeQuestieDynamicCorrectionsLua(
  moduleName: string,
  keysLocalName: string,
  records: { alliance: Map<number, Record<string, unknown>>; horde: Map<number, Record<string, unknown>> },
  header: CorrectionsWriterHeader,
  /** Quest names, written as a comment after each quest's id like in manual corrections. */
  names: Map<number, string> = new Map(),
): string {
  const plainFieldName = (fieldName: string) => fieldName;
  return [
    `---@class ${moduleName}`,
    `local ${moduleName} = QuestieLoader:CreateModule("${moduleName}")`,
    "",
    "---@type QuestieDB",
    'local QuestieDB = QuestieLoader:ImportModule("QuestieDB")',
    "",
    ...generatedHeader(header),
    "-- Dynamic Corrections: the values of the player's faction, where Alliance and Horde differ.",
    `function ${moduleName}:LoadDynamic()`,
    `    local ${keysLocalName} = QuestieDB.${keysLocalName}`,
    ...maskTableLocals(keysLocalName),
    "",
    "    local questFixesHorde = {",
    ...renderRecords(records.horde, keysLocalName, plainFieldName, undefined, names),
    "    }",
    "",
    "    local questFixesAlliance = {",
    ...renderRecords(records.alliance, keysLocalName, plainFieldName, undefined, names),
    "    }",
    "",
    '    if UnitFactionGroup("Player") == "Horde" then',
    "        return questFixesHorde",
    "    else",
    "        return questFixesAlliance",
    "    end",
    "end",
  ].join("\n");
}
