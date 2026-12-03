import { describe, expect, it } from "vitest";
import { scoreRequirements } from "./requirements";

const [HUMAN, ORC, UNDEAD, TAUREN] = [1, 2, 5, 6];
const [WARRIOR, PALADIN, MAGE] = [1, 2, 8];
const ALL_HORDE = 2 + 16 + 32 + 128 + 8589934592;
/** The race/class combinations characters play. */
const PLAYED: Array<[number, number]> = [
  [HUMAN, WARRIOR],
  [HUMAN, MAGE],
  [ORC, WARRIOR],
  [UNDEAD, MAGE],
  [TAUREN, WARRIOR],
];
const score = (requiredRaces: number | undefined, requiredClasses: number | undefined, races: number, classes: number) =>
  scoreRequirements(new Map([[1, { requiredRaces, requiredClasses }]]), new Map([[1, { races, classes }]]), PLAYED);

describe("scoreRequirements", () => {
  it("should count a quest whose masks hide no combination Classic allows as correct", () => {
    expect(score(ALL_HORDE, 2 ** (WARRIOR - 1), 32, 0)).toMatchObject({ decided: 1, hiding: 0 });
  });

  it("should count a quest hiding a race Classic allows", () => {
    expect(score(ALL_HORDE, 0, 0, 0)).toMatchObject({ hiding: 1, hidingByRace: 1, hidingByClass: 0, hidingIds: [1] });
  });

  it("should count a quest hiding a class Classic allows to a race it allows", () => {
    expect(score(0, 2 ** (WARRIOR - 1), 0, 0)).toMatchObject({ hiding: 1, hidingByRace: 0, hidingByClass: 1 });
  });

  it("should ignore a class no allowed race plays", () => {
    // A Tauren quest: Tauren play no Mages, so leaving Mages out hides nothing.
    expect(score(ALL_HORDE, 2 ** (WARRIOR - 1), 32, 0)).toMatchObject({ hiding: 0 });
  });

  it("should keep Classic's mask for a field left undefined, as the base data stays", () => {
    // Classic allows only Mages; no class mask was decided, so the quest still allows only Mages.
    expect(score(0, undefined, 0, 2 ** (MAGE - 1))).toMatchObject({ tooWide: 0, hiding: 0 });
    expect(score(undefined, 2 ** (WARRIOR - 1), 32, 0)).toMatchObject({ hiding: 0, tooWide: 0 });
  });

  it("should count a combination hidden by both race and class under its class only", () => {
    // Classic allows Human Mages; ours allows only Horde Warriors.
    expect(score(ALL_HORDE, 2 ** (WARRIOR - 1), 1, 2 ** (MAGE - 1))).toMatchObject({ hiding: 1, hidingByRace: 0, hidingByClass: 1 });
  });

  it("should count a race left out by race only where our class mask allows the combination", () => {
    // Classic allows every Horde race; ours allows Orc Warriors only, and Tauren play Warriors.
    expect(score(2, 2 ** (WARRIOR - 1), 0, 2 ** (WARRIOR - 1))).toMatchObject({ hiding: 1, hidingByRace: 1, hidingByClass: 0 });
  });

  it("should count a quest allowing a combination Classic excludes as too wide", () => {
    expect(score(0, 0, 1, 0)).toMatchObject({ tooWide: 1 });
  });

  it("should count class quests restricted to exactly Classic's classes", () => {
    expect(score(0, 2 ** (MAGE - 1), 0, 2 ** (MAGE - 1))).toMatchObject({ classRestricted: 1 });
  });

  it("should skip quests nothing was decided for or that Classic does not know", () => {
    expect(score(undefined, undefined, 0, 0)).toMatchObject({ decided: 0 });
    expect(scoreRequirements(new Map([[2, { requiredRaces: 0, requiredClasses: 0 }]]), new Map(), PLAYED)).toMatchObject({ decided: 0 });
  });
});
