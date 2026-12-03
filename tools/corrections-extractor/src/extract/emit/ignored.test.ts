import { describe, expect, it } from "vitest";
import { isIgnoredGiver, withoutIgnoredObjectives } from "./ignored";

const NPC = 6110000;
const OBJECT = 7983211;

describe("isIgnoredGiver", () => {
  it("should tell ignored NPCs and objects from others", () => {
    expect(isIgnoredGiver({ creatureId: NPC })).toBe(true);
    expect(isIgnoredGiver({ objectId: OBJECT })).toBe(true);
    expect(isIgnoredGiver({ creatureId: 823 })).toBe(false);
    expect(isIgnoredGiver({})).toBe(false);
  });
});

describe("withoutIgnoredObjectives", () => {
  it("should leave ignored NPCs and objects out of creature and object objectives", () => {
    expect(withoutIgnoredObjectives({ 1: [823, NPC], 2: [OBJECT], 3: [750] })).toEqual({ 1: [823], 3: [750] });
  });

  it("should drop a kill credit based on an ignored NPC and leave it out of the others", () => {
    const objectives = withoutIgnoredObjectives({
      5: [
        { ids: [NPC, 824], baseId: NPC },
        { ids: [823, NPC], baseId: 823 },
      ],
    });

    expect(objectives[5]).toEqual([{ ids: [823], baseId: 823 }]);
  });

  it("should leave ignored NPCs out of the icons and the kill credit review", () => {
    const objectives = withoutIgnoredObjectives({
      1: [823],
      creatureIcons: { 823: "talk", [NPC]: "talk" },
      killCreditReview: [{ index: 1, text: "x", kept: [{ id: NPC, name: "a", contributors: 3 }], dropped: [{ id: 823, name: "b", contributors: 1 }] }],
    });

    expect(objectives.creatureIcons).toEqual({ 823: "talk" });
    expect(objectives.killCreditReview).toEqual([{ index: 1, text: "x", kept: [], dropped: [{ id: 823, name: "b", contributors: 1 }] }]);
  });
});
