import { describe, expect, it } from "vitest";
import { mergeCharacterRequirements, type CharacterCounts } from "./characterRequirements";

const [HUMAN, ORC, UNDEAD, TAUREN, SKYBORNE_ALLIANCE] = [1, 2, 5, 6, 95];
const [WARRIOR, PALADIN, MAGE, DRUID] = [1, 2, 8, 11];
const ALL_ALLIANCE = 1 + 4 + 8 + 64 + 4294967296;
const ALL_HORDE = 2 + 16 + 32 + 128 + 8589934592;
const CLASSES = new Set([WARRIOR, PALADIN, MAGE, DRUID]);

/** One sighting of every race and class combination given. */
function sightings(races: number[], classes: number[]): CharacterCounts {
  return new Map(races.flatMap((raceId) => classes.map((classId) => [`${raceId}:${classId}`, 1] as [string, number])));
}

describe("mergeCharacterRequirements", () => {
  it("should allow the Horde and the class of a single Undead Paladin", () => {
    expect(mergeCharacterRequirements(sightings([UNDEAD], [PALADIN]), CLASSES)).toEqual({ requiredRaces: ALL_HORDE, requiredClasses: 2 });
  });

  it("should allow the Horde and Druids for a Tauren Druid quest", () => {
    expect(mergeCharacterRequirements(sightings([TAUREN], [DRUID]), CLASSES)).toEqual({ requiredRaces: ALL_HORDE, requiredClasses: 1024 });
  });

  it("should allow the Alliance when only Alliance characters were seen", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN, SKYBORNE_ALLIANCE], [MAGE]), CLASSES).requiredRaces).toBe(ALL_ALLIANCE);
  });

  it("should allow every race when both factions were seen", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN, ORC], [MAGE]), CLASSES).requiredRaces).toBe(0);
  });

  it("should add every class seen", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN], [WARRIOR, MAGE]), CLASSES).requiredClasses).toBe(1 + 128);
  });

  it("should allow every class when all were seen", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN], [...CLASSES]), CLASSES).requiredClasses).toBe(0);
  });

  it("should decide no race mask when a race seen with the quest has no QuestieDB race bit", () => {
    expect(mergeCharacterRequirements(sightings([HUMAN, 70], [MAGE]), CLASSES).requiredRaces).toBeUndefined();
  });

  it("should decide nothing without sightings", () => {
    expect(mergeCharacterRequirements(new Map(), CLASSES)).toEqual({ requiredRaces: undefined, requiredClasses: undefined });
  });
});
