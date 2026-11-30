// Scores requiredRaces / requiredClasses decided from traces against Questie's Classic quest data,
// for the Classic quests Forever players also do (see backtest-requirements.ts).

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
  races: {
    correct: number;
    /** A quest Classic allows to every race limited to the races of one faction: acceptable, as only that faction goes there. */
    factionNarrowed: number;
    /** A race Classic allows excluded: hides the quest from characters who can take it. */
    wrongExclusion: number;
    /** A race Classic excludes allowed. */
    missed: number;
  };
  classes: { correct: number; wrongExclusion: number; missed: number };
  /** Quest IDs of the wrong exclusions, for review. */
  wrongExclusionIds: number[];
}

const CLASSIC_RACES = 255;
const CLASSIC_ALLIANCE = 77;
const CLASSIC_HORDE = 178;
const CLASSIC_CLASSES = 1503;
const SKYBORNE_BITS = 2 ** 32;

/** The Classic races of a race mask; Skyborne's bits 32 and 33 have no Classic race. */
function classicRaces(mask: number): number {
  return mask === 0 ? CLASSIC_RACES : (mask % SKYBORNE_BITS) & CLASSIC_RACES;
}

export function scoreRequirements(results: Map<number, CharacterRequirements>, truth: Map<number, RequirementTruth>): RequirementScore {
  const score: RequirementScore = {
    decided: 0,
    races: { correct: 0, factionNarrowed: 0, wrongExclusion: 0, missed: 0 },
    classes: { correct: 0, wrongExclusion: 0, missed: 0 },
    wrongExclusionIds: [],
  };
  for (const [questId, result] of results) {
    const known = truth.get(questId);
    if (!known || (result.requiredRaces === undefined && result.requiredClasses === undefined)) continue;
    score.decided++;
    let wrong = false;

    if (result.requiredRaces !== undefined) {
      const ours = classicRaces(result.requiredRaces);
      const allowed = classicRaces(known.races);
      if (allowed & ~ours) {
        if (known.races === 0 && (ours === CLASSIC_ALLIANCE || ours === CLASSIC_HORDE)) score.races.factionNarrowed++;
        else {
          score.races.wrongExclusion++;
          wrong = true;
        }
      } else if (ours & ~allowed) score.races.missed++;
      else score.races.correct++;
    }

    if (result.requiredClasses !== undefined) {
      const ours = result.requiredClasses === 0 ? CLASSIC_CLASSES : result.requiredClasses;
      const allowed = known.classes === 0 ? CLASSIC_CLASSES : known.classes;
      if (allowed & ~ours) {
        score.classes.wrongExclusion++;
        wrong = true;
      } else if (ours & ~allowed) score.classes.missed++;
      else score.classes.correct++;
    }
    if (wrong) score.wrongExclusionIds.push(questId);
  }
  return score;
}
