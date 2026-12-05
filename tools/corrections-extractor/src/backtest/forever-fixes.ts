// Scores requiredRaces decided from traces against the manual race corrections of QuestieDB's Forever
// quest fixes (see backtest-requirements.ts). Kept apart from requirements.ts so it can be removed alone.

import type { CharacterRequirements } from "../extract/merge/quest/characterRequirements";

const RACE_BITS: Record<string, number> = {
  HUMAN: 1,
  ORC: 2,
  DWARF: 4,
  NIGHT_ELF: 8,
  UNDEAD: 16,
  TAUREN: 32,
  GNOME: 64,
  TROLL: 128,
  SKYBORNE_ALLIANCE: 4294967296,
  SKYBORNE_HORDE: 8589934592,
};
const RACE_MASKS: Record<string, number> = {
  ...RACE_BITS,
  NONE: 0,
  ALL_ALLIANCE: RACE_BITS.HUMAN + RACE_BITS.DWARF + RACE_BITS.NIGHT_ELF + RACE_BITS.GNOME + RACE_BITS.SKYBORNE_ALLIANCE,
  ALL_HORDE: RACE_BITS.ORC + RACE_BITS.UNDEAD + RACE_BITS.TAUREN + RACE_BITS.TROLL + RACE_BITS.SKYBORNE_HORDE,
};
const RACE_BIT_BY_ID: Record<number, number> = {
  1: RACE_BITS.HUMAN,
  2: RACE_BITS.ORC,
  3: RACE_BITS.DWARF,
  4: RACE_BITS.NIGHT_ELF,
  5: RACE_BITS.UNDEAD,
  6: RACE_BITS.TAUREN,
  7: RACE_BITS.GNOME,
  8: RACE_BITS.TROLL,
  95: RACE_BITS.SKYBORNE_ALLIANCE,
  96: RACE_BITS.SKYBORNE_HORDE,
};

/** The sum of a "raceIDs.ORC + raceIDs.TAUREN" or "raceIDs.ALL_HORDE - raceIDs.UNDEAD" expression, or undefined for a name it does not know. */
function evaluateRaceMask(expression: string): number | undefined {
  let total = 0;
  let sign = 1;
  for (const token of expression.match(/[+-]|raceIDs\.\w+|\d+/g) ?? []) {
    if (token === "+" || token === "-") {
      sign = token === "+" ? 1 : -1;
      continue;
    }
    const value = token.startsWith("raceIDs.") ? RACE_MASKS[token.slice("raceIDs.".length)] : Number(token);
    if (value === undefined) return undefined;
    total += sign * value;
    sign = 1;
  }
  return total;
}

/** The requiredRaces mask of every quest a Forever quest fixes file sets one for. */
export function parseForeverRaceFixes(lua: string): Map<number, number> {
  const masks = new Map<number, number>();
  let questId = 0;
  for (const rawLine of lua.split("\n")) {
    const line = rawLine.replace(/--.*$/, "");
    const start = line.match(/^\s*\[(\d+)\] = \{/);
    if (start) questId = Number(start[1]);
    const races = line.match(/\[questKeys\.requiredRaces\] = (.+),\s*$/);
    const mask = races && questId ? evaluateRaceMask(races[1]) : undefined;
    if (mask !== undefined) masks.set(questId, mask);
  }
  return masks;
}

export interface ForeverRaceScore {
  /** Quests something was decided for that the fixes set a race mask for. */
  decided: number;
  /** Quests whose races, for the combinations characters play with the classes the quest allows, are exactly the fix's. */
  exact: number;
  /** Quests hiding a combination the fix allows. */
  hiding: number;
  /** Quests allowing a combination the fix excludes. */
  tooWide: number;
  hidingIds: number[];
}

const allows = (mask: number, bit: number) => mask === 0 || Math.floor(mask / bit) % 2 === 1;

/**
 * Judged by combination, like requirements.ts: only combinations of a class the quest allows count, as the
 * fixes name no classes.
 * @param played the race/class combinations characters play
 */
export function scoreForeverRaceFixes(
  results: Map<number, CharacterRequirements>,
  fixes: Map<number, number>,
  played: Array<[raceId: number, classId: number]>,
): ForeverRaceScore {
  const score: ForeverRaceScore = { decided: 0, exact: 0, hiding: 0, tooWide: 0, hidingIds: [] };
  for (const [questId, result] of results) {
    const fix = fixes.get(questId);
    if (fix === undefined || result.requiredRaces === undefined) continue;
    score.decided++;
    let hiding = false;
    let tooWide = false;
    for (const [raceId, classId] of played) {
      const raceBit = RACE_BIT_BY_ID[raceId];
      if (raceBit === undefined || !allows(result.requiredClasses ?? 0, 2 ** (classId - 1))) continue;
      const wanted = allows(fix, raceBit);
      const ours = allows(result.requiredRaces, raceBit);
      if (wanted && !ours) hiding = true;
      if (!wanted && ours) tooWide = true;
    }
    if (hiding) {
      score.hiding++;
      score.hidingIds.push(questId);
    }
    if (tooWide) score.tooWide++;
    if (!hiding && !tooWide) score.exact++;
  }
  return score;
}
