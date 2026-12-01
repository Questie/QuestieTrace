import { describe, expect, it } from "vitest";
import type { Observation } from "../../observation";
import type { QuestTriggerEndValue } from "../../observers/quest/triggerEnd";
import { mergeQuestTriggerEnds } from "./triggerEnd";

describe("mergeQuestTriggerEnds", () => {
  const base = { entityId: 33, confidence: "high" as const };

  it("should export exactly one zone with one coordinate pair", () => {
    expect(
      mergeQuestTriggerEnds([
        { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64], [57, 62]] }], provenance: { session: "test", t: 10 } },
        { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]], 12: [[30, 40]] }], provenance: { session: "test", t: 20 } },
      ]),
    ).toEqual(["Light the campfire", { 40: [[56.11, 61.64]] }]);
  });

  it("should prefer the quest's zoneOrSort zone when any sample observed it", () => {
    expect(
      mergeQuestTriggerEnds(
        [
          { ...base, value: ["Light the campfire", { 12: [[47.46, 62.18]] }], provenance: { session: "test", t: 10 } },
          { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]] }], provenance: { session: "test", t: 20 } },
          { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]] }], provenance: { session: "test", t: 30 } },
        ],
        12, // zoneOrSort resolved Elwynn Forest for this quest
      ),
    ).toEqual(["Light the campfire", { 12: [[47.46, 62.18]] }]);
  });

  it("should fall back to the most-observed zone when the preferred zone was never observed", () => {
    expect(
      mergeQuestTriggerEnds(
        [
          { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]] }], provenance: { session: "test", t: 10 } },
          { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]] }], provenance: { session: "test", t: 20 } },
          { ...base, value: ["Light the campfire", { 12: [[30, 40]] }], provenance: { session: "test", t: 30 } },
        ],
        999,
      ),
    ).toEqual(["Light the campfire", { 40: [[56.11, 61.64]] }]);
  });

  it("should break zone count ties by the most recent sample, then lowest zone id", () => {
    const earlier: Observation<QuestTriggerEndValue> = {
      ...base,
      value: ["Light the campfire", { 12: [[30, 40]] }],
      provenance: { session: "test", t: 10 },
    };
    const later: Observation<QuestTriggerEndValue> = {
      ...base,
      value: ["Light the campfire", { 40: [[56.11, 61.64]] }],
      provenance: { session: "test", t: 20 },
    };

    // Equal counts: the more recent sample (zone 40) wins.
    expect(mergeQuestTriggerEnds([earlier, later])).toEqual(["Light the campfire", { 40: [[56.11, 61.64]] }]);
    // Equal counts and equal recency: the lowest zone id wins deterministically.
    const sameTime: Observation<QuestTriggerEndValue> = { ...later, provenance: { session: "test", t: 10 } };
    expect(mergeQuestTriggerEnds([sameTime, earlier])).toEqual(["Light the campfire", { 12: [[30, 40]] }]);
  });

  it("should pick the position most other completions are close to, not the most repeated pair", () => {
    // Westfall (zone 40) is 35 yards per map unit: 56.5,61.6 is within 30 yards of both other spread
    // points, which are 35 yards apart; the repeated pair is far away.
    const at = (x: number, y: number, t: number): Observation<QuestTriggerEndValue> => ({
      ...base,
      value: ["Light the campfire", { 40: [[x, y]] }],
      provenance: { session: "test", t },
    });

    expect(mergeQuestTriggerEnds([at(56, 61.6, 1), at(56.5, 61.6, 2), at(57, 61.6, 3), at(70, 20, 4), at(70, 20, 5)])).toEqual([
      "Light the campfire",
      { 40: [[56.5, 61.6]] },
    ]);
  });

  it("should break ties between equally dense positions by the most recent sample", () => {
    const at = (x: number, y: number, t: number): Observation<QuestTriggerEndValue> => ({
      ...base,
      value: ["Light the campfire", { 40: [[x, y]] }],
      provenance: { session: "test", t },
    });

    expect(mergeQuestTriggerEnds([at(10, 10, 1), at(80, 80, 2)])).toEqual(["Light the campfire", { 40: [[80, 80]] }]);
  });

  it("should return no location when there are no samples", () => {
    expect(mergeQuestTriggerEnds([])).toEqual(["", {}]);
  });

  it("should only use the samples of the highest confidence", () => {
    expect(
      mergeQuestTriggerEnds([
        { ...base, value: ["Light the campfire", { 40: [[56.11, 61.64]] }], provenance: { session: "test", t: 10 } },
        { ...base, confidence: "medium", value: ["Pouch thrown into the sea", { 45: [[15.48, 70.44]] }], provenance: { session: "test", t: 20 } },
        { ...base, confidence: "low", value: ["Light the campfire", { 12: [[30, 40]] }], provenance: { session: "test", t: 30 } },
        { ...base, confidence: "low", value: ["Light the campfire", { 12: [[30, 40]] }], provenance: { session: "test", t: 40 } },
      ]),
    ).toEqual(["Light the campfire", { 40: [[56.11, 61.64]] }]);
  });

  describe("credits of monster objectives", () => {
    const credit = (text: string, t: number): Observation<QuestTriggerEndValue> => ({
      ...base,
      confidence: "medium",
      value: [text, { 616: [[62.96, 82.83]] }],
      provenance: { session: "test", t },
    });

    it("should export nothing when several objectives of the quest were credited", () => {
      const observations = [...Array(5)].flatMap((_, t) => [credit("Ruined Catapult reclaimed", t), credit("Ruined Ballista reclaimed", t + 0.5)]);

      expect(mergeQuestTriggerEnds(observations)).toBeUndefined();
    });

    it("should ignore rare variants of the credited text", () => {
      const observations = [...[...Array(10)].map((_, t) => credit("Receive Instructions from Randal Emerson", t)), credit("Recieve Instructions from Randal Emerson", 20)];

      expect(mergeQuestTriggerEnds(observations)).toEqual(["Receive Instructions from Randal Emerson", { 616: [[62.96, 82.83]] }]);
    });
  });
});
