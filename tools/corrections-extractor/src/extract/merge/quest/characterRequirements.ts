// questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7.
// Observed in observers/quest/questCharacters.ts and observers/quest/characterLevels.ts.
//
// Whitelist of what was seen, without thresholds: a quest is only offered to, accepted, carried or
// turned in by characters that may take it. Every class seen with it is allowed, 0 when every class
// played was. Races are allowed per faction: ALL_HORDE when a Horde character was seen, ALL_ALLIANCE
// for an Alliance one, 0 for both.

/** Sightings per "<raceId>:<classId>". */
export type CharacterCounts = Map<string, number>;

// QuestieDB ALL_ALLIANCE / ALL_HORDE for Forever (raceMaskById, src/corrections/enum/expansions.lua).
// Added, not OR-ed: JavaScript's bitwise operators truncate to 32 bits, and Skyborne uses bits 32 and 33.
export const ALLIANCE = { races: new Set([1, 3, 4, 7, 95]), mask: 1 + 4 + 8 + 64 + 4294967296 };
export const HORDE = { races: new Set([2, 5, 6, 8, 96]), mask: 2 + 16 + 32 + 128 + 8589934592 };

export interface CharacterRequirements {
  /** 0 for every race, a faction's mask, or undefined to keep the base data. */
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
 * @param playedClasses every class characters play, whose sighting together means every class
 */
export function mergeCharacterRequirements(sightings: CharacterCounts, playedClasses: Set<number>): CharacterRequirements {
  const races = new Set<number>();
  const classes = new Set<number>();
  for (const [key, count] of sightings) {
    if (count <= 0) continue;
    const [raceId, classId] = parseKey(key);
    races.add(raceId);
    classes.add(classId);
  }
  if (races.size === 0) return { requiredRaces: undefined, requiredClasses: undefined };

  const alliance = [...races].some((raceId) => ALLIANCE.races.has(raceId));
  const horde = [...races].some((raceId) => HORDE.races.has(raceId));
  // A race of neither faction cannot be named in a mask, so no race mask is decided.
  const knownRaces = [...races].every((raceId) => ALLIANCE.races.has(raceId) || HORDE.races.has(raceId));
  const requiredRaces = !knownRaces ? undefined : alliance && horde ? 0 : alliance ? ALLIANCE.mask : HORDE.mask;
  const everyClass = [...playedClasses].every((classId) => classes.has(classId));
  const requiredClasses = everyClass ? 0 : [...classes].reduce((mask, classId) => mask + 2 ** (classId - 1), 0);
  return { requiredRaces, requiredClasses };
}
