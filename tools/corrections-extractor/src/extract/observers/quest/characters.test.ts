import { describe, expect, it } from "vitest";
import { apiSample, makeSession, traceEvent } from "../../../test/fixtures";
import { observeCharacterLevels } from "./characterLevels";
import { observeQuestCharacters } from "./questCharacters";

const UNDEAD_PALADIN = {
  UnitRace: { player: [apiSample(0, 0, { n: 3, 1: "Undead", 2: "Scourge", 3: 5 })] },
  UnitClass: { player: [apiSample(0, 0, { n: 3, 1: "Paladin", 2: "PALADIN", 3: 2 })] },
};

describe("observeQuestCharacters", () => {
  it("should record the race and class of the character for every quest the session saw, once per quest", () => {
    const session = makeSession(
      {
        ...UNDEAD_PALADIN,
        GetQuestID: [apiSample(2, 2, 90902)],
        "C_GossipInfo.GetAvailableQuests": [apiSample(3, 3, [{ questID: 90903 }])],
        QuestLog: [apiSample(4, 4, [90902])],
      },
      [traceEvent("QUEST_ACCEPTED", 5, 5, 90902)],
    );

    expect(observeQuestCharacters(session).map((obs) => [obs.entityId, obs.value])).toEqual([
      [90902, [5, 2]],
      [90903, [5, 2]],
    ]);
  });

  it("should record nothing when the race or class is unknown", () => {
    const session = makeSession({ UnitRace: UNDEAD_PALADIN.UnitRace, GetQuestID: [apiSample(2, 2, 90902)] });

    expect(observeQuestCharacters(session)).toEqual([]);
  });
});

describe("observeCharacterLevels", () => {
  it("should record the race and class of the character once for every level it had in the session", () => {
    const session = makeSession({
      ...UNDEAD_PALADIN,
      UnitLevel: { player: [apiSample(0, 0, 11), apiSample(50, 50, 12), apiSample(90, 90, 13)] },
    });

    expect(observeCharacterLevels(session).map((obs) => [obs.entityId, obs.value])).toEqual([
      [11, [5, 2]],
      [12, [5, 2]],
      [13, [5, 2]],
    ]);
  });

  it("should record nothing without the character's level", () => {
    expect(observeCharacterLevels(makeSession(UNDEAD_PALADIN))).toEqual([]);
  });
});
