// questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7.
// Observed in observers/quest/questCharacters.ts and observers/quest/characterLevels.ts.
//
// Whitelist: a quest is only offered to, accepted, carried or turned in by characters that may
// take it, so every race and class seen with it is allowed. A race or class never seen with it
// is not proof that it may not: few such characters may have come by, e.g. Horde in an Alliance
// starting area. So it stays allowed unless at least EXPECTED_MIN sightings of it were expected:
// the quest's sightings times its share of the characters within LEVEL_BAND levels of the quest.
// Races are weighed among characters of the allowed classes, classes among those of the allowed
// races, so a rare combination (Undead Paladins) is not taken for a race or class restriction.
//
// Below MIN_SIGHTINGS nothing is decided and the base data stays. When everything stays allowed,
// 0 is exported, which overrides a wrong base mask.

/** Sightings per "<raceId>:<classId>". */
export type CharacterCounts = Map<string, number>;

const MIN_SIGHTINGS = 20;
const EXPECTED_MIN = 5;
const LEVEL_BAND = 5;

// QuestieDB raceMaskById (src/corrections/enum/expansions.lua). Added, not OR-ed: JavaScript's
// bitwise operators truncate to 32 bits, and Skyborne uses bits 32 and 33.
const RACE_MASKS: Record<number, number> = {
  1: 1, 2: 2, 3: 4, 4: 8, 5: 16, 6: 32, 7: 64, 8: 128, 9: 256, 10: 512, 11: 1024,
  22: 2097152, 24: 8388608, 25: 16777216, 26: 33554432, 95: 4294967296, 96: 8589934592,
};
const raceMask = (raceId: number) => RACE_MASKS[raceId];
const classMask = (classId: number) => 2 ** (classId - 1);

function parseKey(key: string): [raceId: number, classId: number] {
  const [raceId, classId] = key.split(":").map(Number);
  return [raceId, classId];
}

/** How many characters of each race and class were played at each level. */
export class CharacterPopulation {
  readonly races = new Set<number>();
  readonly classes = new Set<number>();

  constructor(readonly levels: Map<number, CharacterCounts>) {
    for (const counts of levels.values()) {
      for (const [key, count] of counts) {
        if (count <= 0) continue;
        const [raceId, classId] = parseKey(key);
        this.races.add(raceId);
        this.classes.add(classId);
      }
    }
  }

  /** Characters per race and class within LEVEL_BAND levels of `level`, or at every level when it is unknown. */
  around(level: number | undefined): CharacterCounts {
    const counts: CharacterCounts = new Map();
    for (const [characterLevel, levelCounts] of this.levels) {
      if (level !== undefined && Math.abs(characterLevel - level) > LEVEL_BAND) continue;
      for (const [key, count] of levelCounts) counts.set(key, (counts.get(key) ?? 0) + count);
    }
    return counts;
  }
}

export interface CharacterRequirements {
  /** 0 for every race, a mask, or undefined to keep the base data. */
  requiredRaces: number | undefined;
  /** 0 for every class, a mask, or undefined to keep the base data. */
  requiredClasses: number | undefined;
}

/**
 * The groups (races or classes) of `universe` that stay allowed: those seen, and those expected
 * fewer than EXPECTED_MIN times among the characters of the `otherSeen` groups of the other kind.
 */
function allowedGroups(
  sightings: CharacterCounts,
  total: number,
  around: CharacterCounts,
  universe: Set<number>,
  groupOf: (key: string) => number,
  otherOf: (key: string) => number,
): Set<number> {
  const seen = new Set<number>();
  const otherSeen = new Set<number>();
  for (const [key, count] of sightings) {
    if (count <= 0) continue;
    seen.add(groupOf(key));
    otherSeen.add(otherOf(key));
  }
  const characters = new Map<number, number>();
  let allCharacters = 0;
  for (const [key, count] of around) {
    if (!otherSeen.has(otherOf(key))) continue;
    characters.set(groupOf(key), (characters.get(groupOf(key)) ?? 0) + count);
    allCharacters += count;
  }
  const allowed = new Set<number>();
  for (const group of universe) {
    const expected = allCharacters > 0 ? (total * (characters.get(group) ?? 0)) / allCharacters : 0;
    if (seen.has(group) || expected < EXPECTED_MIN) allowed.add(group);
  }
  return allowed;
}

function maskOf(allowed: Set<number>, universe: Set<number>, maskFor: (id: number) => number): number {
  if ([...universe].every((id) => allowed.has(id))) return 0;
  return [...allowed].reduce((mask, id) => mask + maskFor(id), 0);
}

/**
 * @param sightings the races and classes of the characters that saw the quest
 * @param population the characters played at each level, from every session
 * @param questLevel the quest's level, whose surroundings the shares come from
 */
export function mergeCharacterRequirements(sightings: CharacterCounts, population: CharacterPopulation, questLevel: number | undefined): CharacterRequirements {
  const total = [...sightings.values()].reduce((sum, count) => sum + count, 0);
  if (total < MIN_SIGHTINGS) return { requiredRaces: undefined, requiredClasses: undefined };

  const around = population.around(questLevel);
  const raceOf = (key: string) => parseKey(key)[0];
  const classOf = (key: string) => parseKey(key)[1];
  // A race or class seen with the quest belongs in the mask even if no level sample had it.
  const seenKeys = [...sightings.keys()];
  const raceUniverse = new Set([...[...population.races].filter((raceId) => RACE_MASKS[raceId] !== undefined), ...seenKeys.map(raceOf)]);
  const classUniverse = new Set([...population.classes, ...seenKeys.map(classOf)]);
  const races = allowedGroups(sightings, total, around, raceUniverse, raceOf, classOf);
  const classes = allowedGroups(sightings, total, around, classUniverse, classOf, raceOf);
  // A race without a QuestieDB bit cannot be named in a mask: other characters of it are ignored,
  // but when one saw the quest, no race mask is decided.
  const knownRaces = [...raceUniverse].every((raceId) => RACE_MASKS[raceId] !== undefined);
  return {
    requiredRaces: knownRaces ? maskOf(races, raceUniverse, raceMask) : undefined,
    requiredClasses: maskOf(classes, classUniverse, classMask),
  };
}
