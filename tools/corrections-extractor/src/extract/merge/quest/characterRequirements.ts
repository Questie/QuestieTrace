// questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7.
// Observed in observers/quest/questCharacters.ts and observers/quest/characterLevels.ts.
//
// Whitelist of what was seen: a quest is only offered to, accepted, carried or turned in by characters
// that may take it. Every class seen with it is allowed, 0 when every class played was.
//
// Every race seen is allowed, however rarely. Of the races not seen, those of the faction seen are left
// out when no character of them played an allowed class (the class mask hides it from them anyway) or
// when MIN_EXPECTED_SIGHTINGS of them were expected: the characters that saw the quest, times the race's
// share of the faction's characters of an allowed class. When races were only left out for their
// classes, the faction's mask is written instead, as it hides the quest from the same characters.
// Races come after classes, as the classes seen decide who could have seen the quest.
//
// Both factions seen means 0 (every race), unless only Skyborne races were seen: the same test runs over
// the races of both factions then, and 0 stays when a race of neither Skyborne kind is left.

/** Sightings per "<raceId>:<classId>". */
export type CharacterCounts = Map<string, number>;

// QuestieDB ALL_ALLIANCE / ALL_HORDE for Forever (raceMaskById, src/corrections/enum/expansions.lua).
// Added, not OR-ed: JavaScript's bitwise operators truncate to 32 bits, and Skyborne uses bits 32 and 33.
export const ALLIANCE = { races: new Set([1, 3, 4, 7, 95]), mask: 1 + 4 + 8 + 64 + 4294967296 };
export const HORDE = { races: new Set([2, 5, 6, 8, 96]), mask: 2 + 16 + 32 + 128 + 8589934592 };

// raceMaskById of QuestieDB: the mask bit of every race id.
const RACE_BITS = new Map([
  [1, 1],
  [2, 2],
  [3, 4],
  [4, 8],
  [5, 16],
  [6, 32],
  [7, 64],
  [8, 128],
  [95, 4294967296],
  [96, 8589934592],
]);
const SKYBORNE = new Set([95, 96]);

/** Sightings of a race expected, and not seen, before the quest is taken to be closed to it. */
export const MIN_EXPECTED_SIGHTINGS = 10;

export interface CharacterRequirements {
  /** 0 for every race, a mask, or undefined to keep the base data. */
  requiredRaces: number | undefined;
  /** 0 for every class, a mask, or undefined to keep the base data. */
  requiredClasses: number | undefined;
}

function parseKey(key: string): [raceId: number, classId: number] {
  const [raceId, classId] = key.split(":").map(Number);
  return [raceId, classId];
}

/**
 * @param sightings the races and classes of the characters that saw the quest
 * @param played the characters played of every race and class, whose classes together mean every class
 * @param minExpected sightings of a race expected, and not seen, to leave it out (backtests try others)
 */
export function mergeCharacterRequirements(sightings: CharacterCounts, played: CharacterCounts, minExpected = MIN_EXPECTED_SIGHTINGS): CharacterRequirements {
  const races = new Set<number>();
  const classes = new Set<number>();
  let characters = 0;
  for (const [key, count] of sightings) {
    if (count <= 0) continue;
    const [raceId, classId] = parseKey(key);
    races.add(raceId);
    classes.add(classId);
    characters += count;
  }
  if (races.size === 0) return { requiredRaces: undefined, requiredClasses: undefined };

  const playedClasses = new Set([...played.keys()].map((key) => parseKey(key)[1]));
  const everyClass = [...playedClasses].every((classId) => classes.has(classId));
  const requiredClasses = everyClass ? 0 : [...classes].reduce((mask, classId) => mask + 2 ** (classId - 1), 0);

  // A race of neither faction cannot be named in a mask, so no race mask is decided.
  if (![...races].every((raceId) => RACE_BITS.has(raceId))) return { requiredRaces: undefined, requiredClasses };

  const alliance = [...races].some((raceId) => ALLIANCE.races.has(raceId));
  const horde = [...races].some((raceId) => HORDE.races.has(raceId));
  const pool = [...RACE_BITS.keys()].filter((raceId) => (alliance && horde) || (alliance ? ALLIANCE : HORDE).races.has(raceId));

  const playedOf = new Map<number, number>(pool.map((raceId) => [raceId, 0]));
  for (const [key, count] of played) {
    const [raceId, classId] = parseKey(key);
    if (playedOf.has(raceId) && (everyClass || classes.has(classId))) playedOf.set(raceId, playedOf.get(raceId)! + count);
  }
  const poolTotal = [...playedOf.values()].reduce((sum, count) => sum + count, 0);
  const kept = pool.filter((raceId) => {
    const share = poolTotal > 0 ? playedOf.get(raceId)! / poolTotal : 0;
    return races.has(raceId) || poolTotal === 0 || (share > 0 && characters * share < minExpected);
  });

  if (alliance && horde && !kept.every((raceId) => SKYBORNE.has(raceId))) return { requiredRaces: 0, requiredClasses };
  // Races left out only for playing no allowed class are hidden by the class mask already: the faction reads easier.
  const expectedButUnseen = pool.some((raceId) => !kept.includes(raceId) && playedOf.get(raceId)! > 0);
  if (!(alliance && horde) && !expectedButUnseen) return { requiredRaces: (alliance ? ALLIANCE : HORDE).mask, requiredClasses };
  return { requiredRaces: kept.reduce((mask, raceId) => mask + RACE_BITS.get(raceId)!, 0), requiredClasses };
}
