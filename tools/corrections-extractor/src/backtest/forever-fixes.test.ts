import { describe, expect, it } from "vitest";
import { parseForeverRaceFixes, scoreForeverRaceFixes } from "./forever-fixes";

const [HUMAN, ORC, TAUREN] = [1, 2, 6];
const [WARRIOR, DRUID] = [1, 11];
const PLAYED: Array<[number, number]> = [
  [HUMAN, WARRIOR],
  [ORC, WARRIOR],
  [TAUREN, WARRIOR],
  [TAUREN, DRUID],
];

const score = (requiredRaces: number | undefined, requiredClasses: number | undefined, fix: number) =>
  scoreForeverRaceFixes(new Map([[1, { requiredRaces, requiredClasses }]]), new Map([[1, fix]]), PLAYED);

describe("parseForeverRaceFixes", () => {
  it("should read single races, sums, differences and groups per quest", () => {
    const lua = `
        [76156] = { -- Stalk With The Earthmother
            [questKeys.requiredRaces] = raceIDs.TAUREN,
        },
        [948] = {
            [questKeys.requiredRaces] = raceIDs.ORC + raceIDs.TAUREN,
        },
        [276] = {
            [questKeys.requiredRaces] = raceIDs.ALL_HORDE - raceIDs.UNDEAD,
        },
        [5] = {
            [questKeys.requiredRaces] = raceIDs.NONE,
        },`;

    expect(parseForeverRaceFixes(lua)).toEqual(
      new Map([
        [76156, 32],
        [948, 2 + 32],
        [276, 2 + 32 + 128 + 8589934592],
        [5, 0],
      ]),
    );
  });

  it("should ignore a commented-out mask and read one with a trailing comment", () => {
    const lua = `
        [1] = { -- First
            -- [questKeys.requiredRaces] = raceIDs.ORC,
        },
        [2] = {
            [questKeys.requiredRaces] = raceIDs.TAUREN, -- only Tauren
        },`;

    expect(parseForeverRaceFixes(lua)).toEqual(new Map([[2, 32]]));
  });

  it("should skip a mask with a name it does not know", () => {
    expect(parseForeverRaceFixes("[1] = {\n [questKeys.requiredRaces] = raceIDs.GOBLINS,\n},")).toEqual(new Map());
  });
});

describe("scoreForeverRaceFixes", () => {
  it("should count a quest with the races of the fix as exact", () => {
    expect(score(32, 0, 32)).toMatchObject({ decided: 1, exact: 1, hiding: 0, tooWide: 0 });
  });

  it("should count a quest hiding a race the fix allows", () => {
    expect(score(32, 0, 32 + 2)).toMatchObject({ exact: 0, hiding: 1, tooWide: 0, hidingIds: [1] });
  });

  it("should count a quest allowing a race the fix excludes as too wide", () => {
    expect(score(0, 0, 32)).toMatchObject({ exact: 0, hiding: 0, tooWide: 1 });
  });

  it("should ignore combinations of a class the quest does not allow", () => {
    expect(score(32, 2 ** (DRUID - 1), 32)).toMatchObject({ exact: 1 });
  });

  it("should skip quests nothing was decided for", () => {
    expect(score(undefined, 0, 32)).toMatchObject({ decided: 0 });
  });
});
