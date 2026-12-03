// Scores requiredRaces / requiredClasses decided from traces against Questie's Classic quest data,
// for the Classic quests Forever players also do (see backtest-requirements.ts). Judged by
// combination: what matters in game is which race/class combinations the two masks together let
// take a quest, not each mask alone (a Tauren quest that leaves out Mages hides it from no one).

import type { CharacterRequirements } from "../extract/merge/quest/characterRequirements";

export interface RequirementTruth {
  /** Classic race mask; 0 for every race. */
  races: number;
  /** Classic class mask; 0 for every class. */
  classes: number;
}

export interface RequirementScore {
  /** Quests something was decided for that Classic knows. */
  decided: number;
  /** Quests hiding a combination characters play that Classic allows: they cannot see a quest they can take. */
  hiding: number;
  /** Of them, quests hiding such a combination by its race, or by its class. */
  hidingByRace: number;
  hidingByClass: number;
  /** Quests allowing a combination characters play that Classic excludes. */
  tooWide: number;
  /** Class-restricted Classic quests restricted to exactly Classic's classes. */
  classRestricted: number;
  /** Quest IDs that hide a combination, for review. */
  hidingIds: number[];
}

/** Classic's race bits (Skyborne's bits 32 and 33 have no Classic race). */
const CLASSIC_RACE_BITS: Record<number, number> = { 1: 1, 2: 2, 3: 4, 4: 8, 5: 16, 6: 32, 7: 64, 8: 128 };
const CLASSIC_CLASSES = 1503;

const allows = (mask: number, bit: number) => mask === 0 || Math.floor(mask / bit) % 2 === 1;

/**
 * @param played the race/class combinations characters play
 */
export function scoreRequirements(
  results: Map<number, CharacterRequirements>,
  truth: Map<number, RequirementTruth>,
  played: Array<[raceId: number, classId: number]>,
): RequirementScore {
  const score: RequirementScore = { decided: 0, hiding: 0, hidingByRace: 0, hidingByClass: 0, tooWide: 0, classRestricted: 0, hidingIds: [] };
  for (const [questId, result] of results) {
    const known = truth.get(questId);
    if (!known || (result.requiredRaces === undefined && result.requiredClasses === undefined)) continue;
    score.decided++;
    let byRace = false;
    let byClass = false;
    let tooWide = false;
    for (const [raceId, classId] of played) {
      const raceBit = CLASSIC_RACE_BITS[raceId];
      if (raceBit === undefined) continue;
      const classBit = 2 ** (classId - 1);
      const classic = allows(known.races, raceBit) && allows(known.classes, classBit);
      // A field left undefined keeps the base data, which is Classic's mask here.
      const oursRace = allows(result.requiredRaces ?? known.races, raceBit);
      const oursClass = allows(result.requiredClasses ?? known.classes, classBit);
      // A race left out only where our class mask hides the combination anyway hides it from no one more.
      if (classic && !oursRace && oursClass) byRace = true;
      if (classic && !oursClass) byClass = true;
      if (!classic && oursRace && oursClass) tooWide = true;
    }
    if (byRace || byClass) {
      score.hiding++;
      score.hidingIds.push(questId);
    }
    if (byRace) score.hidingByRace++;
    if (byClass) score.hidingByClass++;
    if (tooWide) score.tooWide++;
    const ourClasses = result.requiredClasses;
    if (known.classes !== 0 && ourClasses !== undefined && ourClasses !== 0 && (ourClasses & CLASSIC_CLASSES) === known.classes) score.classRestricted++;
  }
  return score;
}
