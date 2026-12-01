// questKeys.requiredRaces and questKeys.requiredClasses - Questie fields 6 and 7.
// Observed in observers/quest/questCharacters.ts and observers/quest/characterLevels.ts.
//
// Whitelist: a quest is only offered to, accepted, carried or turned in by characters that may
// take it, so every race and class seen with it is allowed. A race or class never seen with it
// is not proof that it may not: few such characters may have come by, e.g. Horde in an Alliance
// starting area. So it stays allowed unless at least `expectedMin` sightings of it were expected
// from the characters within `levelBand` levels of the quest: classes in the shares the races seen
// play them, races in the shares the classes seen are played by them, so a rare combination
// (Undead Paladins, Skyborne Shamans) is not taken for a race or class restriction. A faction none
// of whose races was seen is judged as a whole, never race by race.
//
// Below `minSightings` nothing is decided and the base data stays. When everything stays allowed,
// 0 is exported, which overrides a wrong base mask.

/** Sightings per "<raceId>:<classId>". */
export type CharacterCounts = Map<string, number>;

export interface RequirementThresholds {
  /** Sightings a quest needs before anything is decided. */
  minSightings: number;
  /** Expected sightings from which a race or class never seen counts as excluded. */
  expectedMin: number;
  /** Levels around the quest's level whose characters the shares come from. */
  levelBand: number;
  /**
   * How races and classes never seen are judged (default "expected"): "expected" as described above;
   * "allowedRaces" judges classes by the characters of every race allowed instead of the races seen,
   * so the masks also hold together (no Undead Mages on a Tauren Druid quest); "seen" allows only
   * what was seen. The latter two are for the backtest.
   */
  rule?: RequirementRule;
}

export type RequirementRule = "expected" | "allowedRaces" | "seen";

// Backtested against Questie's Classic masks (npm run backtest:requirements): with these, the only
// Classic restrictions contradicted are quests Forever moved to the other faction, starting-area
// quests only one race does, and a profession quest.
export const DEFAULT_THRESHOLDS: RequirementThresholds = { minSightings: 20, expectedMin: 8, levelBand: 5 };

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

  /** Characters per race and class within `band` levels of `level`, or at every level when it is unknown. */
  around(level: number | undefined, band = DEFAULT_THRESHOLDS.levelBand): CharacterCounts {
    const counts: CharacterCounts = new Map();
    for (const [characterLevel, levelCounts] of this.levels) {
      if (level !== undefined && Math.abs(characterLevel - level) > band) continue;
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

/** The races of each faction (QuestieDB ALL_ALLIANCE / ALL_HORDE for Forever). */
const FACTIONS = [
  [1, 3, 4, 7, 95],
  [2, 5, 6, 8, 96],
];

/**
 * The sightings expected of groups (races, or classes) by the sightings of the other kind: each
 * race seen with the quest is expected to bring every class in the share that race plays it, and
 * each class seen every race in the share that class is played by it. So a class the races seen
 * hardly play (Skyborne Shamans) is not expected, however common it is among other races.
 */
function expectedSightings(
  sightings: CharacterCounts,
  around: CharacterCounts,
  groupOf: (key: string) => number,
  otherOf: (key: string) => number,
): (groups: number[]) => number {
  const seenByOther = new Map<number, number>();
  for (const [key, count] of sightings) seenByOther.set(otherOf(key), (seenByOther.get(otherOf(key)) ?? 0) + count);
  const charactersByOther = new Map<number, number>();
  for (const [key, count] of around) charactersByOther.set(otherOf(key), (charactersByOther.get(otherOf(key)) ?? 0) + count);
  return (groups) => {
    const wanted = new Set(groups);
    let expected = 0;
    for (const [key, count] of around) {
      const other = otherOf(key);
      if (!wanted.has(groupOf(key)) || !seenByOther.has(other)) continue;
      expected += (seenByOther.get(other)! * count) / charactersByOther.get(other)!;
    }
    return expected;
  };
}

/**
 * The groups of `universe` that stay allowed: those seen, and those expected fewer than
 * `expectedMin` times. With `blocks` (the races of each faction), a block none of whose groups was
 * seen is judged as a whole: characters of one faction either go somewhere or not, and judging its
 * races one by one would cut a few of them out of a quest the faction can take.
 */
function allowedGroups(
  seen: Set<number>,
  universe: Set<number>,
  expected: (groups: number[]) => number,
  expectedMin: number,
  blocks: number[][] = [],
): Set<number> {
  const allowed = new Set<number>();
  const inBlock = new Set(blocks.flat());
  for (const block of blocks) {
    const members = block.filter((group) => universe.has(group));
    if (members.some((group) => seen.has(group))) {
      for (const group of members) if (seen.has(group) || expected([group]) < expectedMin) allowed.add(group);
    } else if (expected(members) < expectedMin) {
      members.forEach((group) => allowed.add(group));
    }
  }
  for (const group of universe) {
    if (!inBlock.has(group) && (seen.has(group) || expected([group]) < expectedMin)) allowed.add(group);
  }
  return allowed;
}

/**
 * The sightings expected of classes if the quest were open to every allowed race: `total` sightings
 * shared out as the allowed races' characters play the classes.
 */
function expectedByAllowedRaces(total: number, around: CharacterCounts, allowedRaces: Set<number>): (classes: number[]) => number {
  let characters = 0;
  const byClass = new Map<number, number>();
  for (const [key, count] of around) {
    const [raceId, classId] = parseKey(key);
    if (!allowedRaces.has(raceId)) continue;
    characters += count;
    byClass.set(classId, (byClass.get(classId) ?? 0) + count);
  }
  return (classes) => (characters === 0 ? 0 : classes.reduce((sum, classId) => sum + (total * (byClass.get(classId) ?? 0)) / characters, 0));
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
export function mergeCharacterRequirements(
  sightings: CharacterCounts,
  population: CharacterPopulation,
  questLevel: number | undefined,
  thresholds: RequirementThresholds = DEFAULT_THRESHOLDS,
): CharacterRequirements {
  const total = [...sightings.values()].reduce((sum, count) => sum + count, 0);
  if (total < thresholds.minSightings) return { requiredRaces: undefined, requiredClasses: undefined };

  const around = population.around(questLevel, thresholds.levelBand);
  const raceOf = (key: string) => parseKey(key)[0];
  const classOf = (key: string) => parseKey(key)[1];
  // A race or class seen with the quest belongs in the mask even if no level sample had it.
  const seenKeys = [...sightings.keys()];
  const raceUniverse = new Set([...[...population.races].filter((raceId) => RACE_MASKS[raceId] !== undefined), ...seenKeys.map(raceOf)]);
  const classUniverse = new Set([...population.classes, ...seenKeys.map(classOf)]);
  const seenRaces = new Set<number>();
  const seenClasses = new Set<number>();
  for (const [key, count] of sightings) {
    if (count <= 0) continue;
    seenRaces.add(raceOf(key));
    seenClasses.add(classOf(key));
  }
  const rule = thresholds.rule ?? "expected";
  const expectedRaces = expectedSightings(sightings, around, raceOf, classOf);
  const races = rule === "seen" ? seenRaces : allowedGroups(seenRaces, raceUniverse, expectedRaces, thresholds.expectedMin, FACTIONS);
  const expectedClasses = rule === "allowedRaces" ? expectedByAllowedRaces(total, around, races) : expectedSightings(sightings, around, classOf, raceOf);
  const classes = rule === "seen" ? seenClasses : allowedGroups(seenClasses, classUniverse, expectedClasses, thresholds.expectedMin);
  // A race without a QuestieDB bit cannot be named in a mask: other characters of it are ignored,
  // but when one saw the quest, no race mask is decided.
  const knownRaces = [...raceUniverse].every((raceId) => RACE_MASKS[raceId] !== undefined);
  return {
    requiredRaces: knownRaces ? maskOf(races, raceUniverse, raceMask) : undefined,
    requiredClasses: maskOf(classes, classUniverse, classMask),
  };
}
