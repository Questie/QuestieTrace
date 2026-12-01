import { describe, expect, it } from "vitest";
import { CharacterPopulation, DEFAULT_THRESHOLDS, mergeCharacterRequirements, type CharacterCounts } from "./characterRequirements";

const [HUMAN, ORC, DWARF, NIGHT_ELF, UNDEAD, TAUREN, GNOME, TROLL, SKYBORNE_ALLIANCE, SKYBORNE_HORDE] = [1, 2, 3, 4, 5, 6, 7, 8, 95, 96];
const [WARRIOR, PALADIN, MAGE, PRIEST] = [1, 2, 8, 5];
const ALLIANCE = [HUMAN, DWARF, NIGHT_ELF, GNOME, SKYBORNE_ALLIANCE];
const HORDE = [ORC, UNDEAD, TAUREN, TROLL, SKYBORNE_HORDE];
const CLASSES = [WARRIOR, PALADIN, MAGE, PRIEST];

/** `perCell` characters of every race and class at level 10. */
function population(perCell: (raceId: number, classId: number) => number, level = 10): CharacterPopulation {
  const counts: CharacterCounts = new Map();
  for (const raceId of [...ALLIANCE, ...HORDE]) for (const classId of CLASSES) counts.set(`${raceId}:${classId}`, perCell(raceId, classId));
  return new CharacterPopulation(new Map([[level, counts]]));
}

/** `count` sightings of every race and class combination given. */
function sightings(races: number[], classes: number[], count: number): CharacterCounts {
  return new Map(races.flatMap((raceId) => classes.map((classId) => [`${raceId}:${classId}`, count] as [string, number])));
}

const even = population(() => 100);

describe("mergeCharacterRequirements", () => {
  it("should decide nothing with fewer than 20 sightings", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN], [MAGE], 19), even, 10)).toEqual({ requiredRaces: undefined, requiredClasses: undefined });
  });

  it("should allow every race and class when all were seen", () => {
    expect(mergeCharacterRequirements(sightings([...ALLIANCE, ...HORDE], CLASSES, 1), even, 10)).toEqual({ requiredRaces: 0, requiredClasses: 0 });
  });

  it("should restrict to the class seen when the others were expected often but never seen", () => {
    expect(mergeCharacterRequirements(sightings([...ALLIANCE, ...HORDE], [MAGE], 4), even, 10)).toEqual({ requiredRaces: 0, requiredClasses: 128 });
  });

  it("should restrict to a faction whose races were seen, keeping its Skyborne bit", () => {
    expect(mergeCharacterRequirements(sightings(ALLIANCE, CLASSES, 3), even, 10)).toEqual({
      requiredRaces: 1 + 4 + 8 + 64 + 4294967296,
      requiredClasses: 0,
    });
  });

  it("should keep a race allowed that was never seen but expected less than 5 times", () => {
    // 60 Alliance sightings: Gnomes are about 1 in 200 characters here, so 0.3 were expected.
    const rareGnomes = population((raceId) => (raceId === GNOME ? 4 : 100));
    expect(mergeCharacterRequirements(sightings([HUMAN, DWARF, NIGHT_ELF, SKYBORNE_ALLIANCE], [MAGE, PRIEST, WARRIOR], 5), rareGnomes, 10).requiredRaces).toBe(
      1 + 4 + 8 + 64 + 4294967296,
    );
  });

  it("should judge races only by the characters of the allowed classes", () => {
    // An Undead Paladin quest: few Undead play Paladins, many play other classes.
    const fewUndeadPaladins = population((raceId, classId) => (raceId === UNDEAD && classId !== PALADIN ? 1000 : 100));
    expect(mergeCharacterRequirements(sightings([UNDEAD], [PALADIN], 100), fewUndeadPaladins, 10)).toEqual({ requiredRaces: 16, requiredClasses: 2 });
  });

  it("should only count characters within 5 levels of the quest", () => {
    // Every class plays at level 10, only Mages at level 40.
    const counts: CharacterCounts = new Map();
    for (const raceId of [...ALLIANCE, ...HORDE]) counts.set(`${raceId}:${MAGE}`, 100);
    const levels = new CharacterPopulation(new Map([[10, population(() => 100).levels.get(10)!], [40, counts]]));

    expect(mergeCharacterRequirements(sightings([...ALLIANCE, ...HORDE], [MAGE], 3), levels, 40).requiredClasses).toBe(0);
  });

  it("should keep a race seen with the quest that no level sample had", () => {
    // Orcs were expected 10 times and are excluded; the Gnomes seen stay in the mask.
    const humansAndOrcs = new CharacterPopulation(new Map([[10, new Map([[`${HUMAN}:${MAGE}`, 100], [`${ORC}:${MAGE}`, 100]])]]));

    expect(mergeCharacterRequirements(sightings([HUMAN, GNOME], [MAGE], 10), humansAndOrcs, 10).requiredRaces).toBe(1 + 64);
  });

  it("should decide no race mask when a race seen with the quest has no QuestieDB race bit", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN, 70], [MAGE], 15), even, 10).requiredRaces).toBeUndefined();
  });

  it("should ignore races without a QuestieDB race bit that only other characters had", () => {
    const withUnknownRace = new CharacterPopulation(new Map([[10, new Map([...even.levels.get(10)!, [`70:${MAGE}`, 1000]])]]));

    expect(mergeCharacterRequirements(sightings([...ALLIANCE, ...HORDE], CLASSES, 1), withUnknownRace, 10).requiredRaces).toBe(0);
  });

  it("should exclude a faction none of whose races was seen only as a whole", () => {
    // 30 Alliance sightings: the Horde was expected 15 times, each Horde race only 3 times.
    expect(mergeCharacterRequirements(sightings(ALLIANCE, [MAGE, PRIEST, WARRIOR], 2), even, 10, { minSightings: 20, expectedMin: 8, levelBand: 5 }).requiredRaces).toBe(
      1 + 4 + 8 + 64 + 4294967296,
    );
  });

  it("should keep a faction none of whose races was seen when it was expected too rarely as a whole", () => {
    const fewHorde = population((raceId) => (HORDE.includes(raceId) ? 5 : 100));

    expect(mergeCharacterRequirements(sightings(ALLIANCE, [MAGE, PRIEST, WARRIOR], 2), fewHorde, 10, { minSightings: 20, expectedMin: 8, levelBand: 5 }).requiredRaces).toBe(0);
  });

  it("should weigh each class by the races seen, so a class the races seen hardly play is not expected", () => {
    // A Skyborne Alliance quest with a few Human visitors: Skyborne play no Priests, Humans do.
    const noSkyborneShamans = population((raceId, classId) => (raceId === SKYBORNE_ALLIANCE && classId === PRIEST ? 0 : 100));
    const seen = new Map([...sightings([SKYBORNE_ALLIANCE], [MAGE, WARRIOR, PALADIN], 30), ...sightings([HUMAN], [MAGE], 2)]);

    expect(mergeCharacterRequirements(seen, noSkyborneShamans, 10).requiredClasses).toBe(0);
  });

  describe("rules", () => {
    // Of the Horde only Tauren play Paladins, and Tauren play no Mages or Priests (like 98342, a Tauren Druid quest).
    const taurenPaladins = population((raceId, classId) => {
      if (classId === PALADIN) return raceId === TAUREN || ALLIANCE.includes(raceId) ? 100 : 0;
      return raceId === TAUREN && classId !== WARRIOR ? 0 : 100;
    });
    const rule = (name: "expected" | "allowedRaces" | "seen") => ({ ...DEFAULT_THRESHOLDS, rule: name });

    it("should allow classes the races seen do not play with the expected rule, as no sighting of them was expected", () => {
      expect(mergeCharacterRequirements(sightings([TAUREN], [PALADIN], 300), taurenPaladins, 10, rule("expected"))).toEqual({
        requiredRaces: 2 + 16 + 32 + 128 + 8589934592,
        requiredClasses: 2 + 16 + 128,
      });
    });

    it("should judge classes by every race allowed with the allowedRaces rule", () => {
      expect(mergeCharacterRequirements(sightings([TAUREN], [PALADIN], 300), taurenPaladins, 10, rule("allowedRaces"))).toEqual({
        requiredRaces: 2 + 16 + 32 + 128 + 8589934592,
        requiredClasses: 2,
      });
    });

    it("should allow only the races and classes seen with the seen rule", () => {
      expect(mergeCharacterRequirements(sightings([TAUREN], [PALADIN], 300), taurenPaladins, 10, rule("seen"))).toEqual({
        requiredRaces: 32,
        requiredClasses: 2,
      });
    });

    it("should exclude a rare race never seen with the seen rule", () => {
      const rareGnomes = population((raceId) => (raceId === GNOME ? 4 : 100));
      const allButGnomes = sightings([HUMAN, DWARF, NIGHT_ELF, SKYBORNE_ALLIANCE, ...HORDE], CLASSES, 5);

      expect(mergeCharacterRequirements(allButGnomes, rareGnomes, 10, rule("expected")).requiredRaces).toBe(0);
      expect(mergeCharacterRequirements(allButGnomes, rareGnomes, 10, rule("seen")).requiredRaces).not.toBe(0);
    });

    it("should allow everything with the seen rule when everything was seen", () => {
      expect(mergeCharacterRequirements(sightings([...ALLIANCE, ...HORDE], CLASSES, 2), even, 10, rule("seen"))).toEqual({
        requiredRaces: 0,
        requiredClasses: 0,
      });
    });
  });
});
