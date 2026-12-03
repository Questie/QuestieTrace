import { describe, expect, it } from "vitest";
import { mergeCharacterRequirements, type CharacterCounts } from "./characterRequirements";

const [HUMAN, ORC, DWARF, NIGHT_ELF, UNDEAD, TAUREN, GNOME, TROLL, SKYBORNE_ALLIANCE, SKYBORNE_HORDE] = [1, 2, 3, 4, 5, 6, 7, 8, 95, 96];
const [WARRIOR, PALADIN, HUNTER, ROGUE, PRIEST, SHAMAN, MAGE, WARLOCK, DRUID] = [1, 2, 3, 4, 5, 7, 8, 9, 11];
const ALL_ALLIANCE = 1 + 4 + 8 + 64 + 4294967296;
const ALL_HORDE = 2 + 16 + 32 + 128 + 8589934592;
const BIT = { HUMAN: 1, ORC: 2, DWARF: 4, NIGHT_ELF: 8, UNDEAD: 16, TAUREN: 32, GNOME: 64, TROLL: 128, SKYBORNE_ALLIANCE: 4294967296, SKYBORNE_HORDE: 8589934592 };

// The race and class combinations of WoW Forever.
const COMBINATIONS: Array<[race: number, classes: number[]]> = [
  [HUMAN, [HUNTER, MAGE, PALADIN, PRIEST, ROGUE, WARLOCK, WARRIOR]],
  [DWARF, [HUNTER, PALADIN, PRIEST, ROGUE, SHAMAN, WARRIOR]],
  [NIGHT_ELF, [DRUID, HUNTER, PRIEST, ROGUE, WARRIOR]],
  [GNOME, [MAGE, PRIEST, ROGUE, WARLOCK, WARRIOR]],
  [ORC, [HUNTER, MAGE, ROGUE, SHAMAN, WARLOCK, WARRIOR]],
  [UNDEAD, [MAGE, PALADIN, PRIEST, ROGUE, WARLOCK, WARRIOR]],
  [TAUREN, [DRUID, HUNTER, SHAMAN, WARRIOR]],
  [TROLL, [HUNTER, MAGE, PRIEST, ROGUE, SHAMAN, WARLOCK, WARRIOR]],
  [SKYBORNE_ALLIANCE, [DRUID, HUNTER, MAGE, ROGUE, WARRIOR]],
  [SKYBORNE_HORDE, [DRUID, HUNTER, ROGUE, SHAMAN, WARRIOR]],
];
const PLAYED: CharacterCounts = new Map(COMBINATIONS.flatMap(([race, classes]) => classes.map((classId) => [`${race}:${classId}`, 100] as [string, number])));

/** The given number of sightings of every race and class combination given. */
function sightings(races: number[], classes: number[], count = 1): CharacterCounts {
  return new Map(races.flatMap((raceId) => classes.map((classId) => [`${raceId}:${classId}`, count] as [string, number])));
}

const merge = (seen: CharacterCounts) => mergeCharacterRequirements(seen, PLAYED);

describe("mergeCharacterRequirements", () => {
  it("should allow only Tauren when many Tauren and no other race saw the quest", () => {
    expect(merge(sightings([TAUREN], [WARRIOR, DRUID], 100)).requiredRaces).toBe(BIT.TAUREN);
  });

  it("should allow the faction when too few characters saw the quest to tell", () => {
    expect(merge(sightings([HUMAN], [WARRIOR])).requiredRaces).toBe(ALL_ALLIANCE);
    expect(merge(sightings([TAUREN], [WARRIOR])).requiredRaces).toBe(ALL_HORDE);
  });

  it("should allow the faction when only races with no character of an allowed class are left out", () => {
    expect(merge(sightings([DWARF], [PALADIN])).requiredRaces).toBe(ALL_ALLIANCE);
    expect(merge(sightings([TAUREN], [DRUID])).requiredRaces).toBe(ALL_HORDE);
  });

  it("should leave out a race with no character of an allowed class along with one expected but not seen", () => {
    expect(merge(sightings([TAUREN], [DRUID], 100)).requiredRaces).toBe(BIT.TAUREN);
  });

  it("should keep a race seen once among many of another", () => {
    const seen: CharacterCounts = new Map([
      [`${DWARF}:${PRIEST}`, 39],
      [`${HUMAN}:${PRIEST}`, 1],
    ]);

    expect(merge(seen).requiredRaces).toBe(BIT.HUMAN + BIT.DWARF);
  });

  it("should keep a Skyborne race seen with a race quest", () => {
    const seen: CharacterCounts = new Map([
      [`${TAUREN}:${WARRIOR}`, 100],
      [`${SKYBORNE_HORDE}:${WARRIOR}`, 1],
    ]);

    expect(merge(seen).requiredRaces).toBe(BIT.TAUREN + BIT.SKYBORNE_HORDE);
  });

  it("should allow only Skyborne when many Skyborne characters of both factions saw the quest", () => {
    expect(merge(sightings([SKYBORNE_ALLIANCE, SKYBORNE_HORDE], [DRUID], 100)).requiredRaces).toBe(BIT.SKYBORNE_ALLIANCE + BIT.SKYBORNE_HORDE);
  });

  it("should allow every race when few Skyborne characters of both factions saw the quest", () => {
    expect(merge(sightings([SKYBORNE_ALLIANCE, SKYBORNE_HORDE], [WARRIOR])).requiredRaces).toBe(0);
  });

  it("should allow every race when both factions saw the quest", () => {
    expect(merge(sightings([HUMAN, ORC], [MAGE], 100)).requiredRaces).toBe(0);
  });

  it("should allow every race when characters of every race saw the quest", () => {
    expect(merge(sightings(COMBINATIONS.map(([race]) => race), [WARRIOR])).requiredRaces).toBe(0);
  });

  it("should allow the classes seen", () => {
    expect(merge(sightings([UNDEAD], [PALADIN])).requiredClasses).toBe(2);
    expect(merge(sightings([HUMAN], [WARRIOR, MAGE])).requiredClasses).toBe(1 + 128);
  });

  it("should allow every class when all were seen", () => {
    expect(merge(sightings([HUMAN], [...new Set([...PLAYED.keys()].map((key) => Number(key.split(":")[1])))])).requiredClasses).toBe(0);
  });

  it("should decide no race mask when a race seen with the quest has no QuestieDB race bit", () => {
    expect(merge(sightings([HUMAN, 70], [MAGE])).requiredRaces).toBeUndefined();
  });

  it("should decide nothing without sightings", () => {
    expect(merge(new Map())).toEqual({ requiredRaces: undefined, requiredClasses: undefined });
  });

  it("should allow the faction when no character was played", () => {
    expect(mergeCharacterRequirements(sightings([TAUREN], [WARRIOR], 100), new Map()).requiredRaces).toBe(ALL_HORDE);
  });
});
