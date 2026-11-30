import { describe, expect, it } from "vitest";
import { scoreRequirements } from "./requirements";

const ALLIANCE_FOREVER = 77 + 4294967296;
const score = (requiredRaces: number | undefined, requiredClasses: number | undefined, races: number, classes: number) =>
  scoreRequirements(new Map([[1, { requiredRaces, requiredClasses }]]), new Map([[1, { races, classes }]]));

describe("scoreRequirements", () => {
  it("should count matching masks as correct, ignoring the Skyborne bits Classic has no race for", () => {
    expect(score(ALLIANCE_FOREVER, 128, 77, 128)).toMatchObject({ decided: 1, races: { correct: 1 }, classes: { correct: 1 } });
    expect(score(0, 0, 0, 1503)).toMatchObject({ races: { correct: 1 }, classes: { correct: 1 } });
  });

  it("should tell a faction narrowing of an unrestricted quest from a wrong exclusion", () => {
    expect(score(ALLIANCE_FOREVER, 0, 0, 0).races).toMatchObject({ factionNarrowed: 1, wrongExclusion: 0 });
    expect(score(77 - 64, 0, 0, 0).races).toMatchObject({ factionNarrowed: 0, wrongExclusion: 1 });
    expect(score(ALLIANCE_FOREVER - 64, 0, 77, 0).races).toMatchObject({ wrongExclusion: 1 });
  });

  it("should count races and classes allowed that Classic restricts as missed", () => {
    expect(score(0, 0, 77, 128)).toMatchObject({ races: { missed: 1 }, classes: { missed: 1 } });
  });

  it("should count classes excluded that Classic allows as wrong exclusions", () => {
    expect(score(undefined, 128, 0, 0)).toMatchObject({ decided: 1, races: { correct: 0 }, classes: { wrongExclusion: 1 } });
  });

  it("should skip quests nothing was decided for or that Classic does not know", () => {
    expect(scoreRequirements(new Map([[1, { requiredRaces: undefined, requiredClasses: undefined }], [2, { requiredRaces: 0, requiredClasses: 0 }]]), new Map([[1, { races: 0, classes: 0 }]])).decided).toBe(0);
  });
});
