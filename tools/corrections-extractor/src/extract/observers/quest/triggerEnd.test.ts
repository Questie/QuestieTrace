import { describe, expect, it } from "vitest";
import type { SessionRecord } from "../../../core/types";
import { observeTriggerEnd } from "./triggerEnd";

function makeSession(functions: SessionRecord["functions"]): SessionRecord {
  return {
    schemaVersion: 9,
    name: "test-session",
    startedAt: 0,
    startedAtPrecise: 0,
    stoppedAt: 100,
    stoppedAtPrecise: 100,
    duration: 100,
    durationPrecise: 100,
    events: [],
    functions,
    functionsDelta: {},
  };
}

describe("observeTriggerEnd", () => {
  it("should extract an event objective first seen completed at the player's map position at low confidence", () => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          {
            t: 10,
            tp: 10,
            v: [{ type: "event", text: "Light the campfire", finished: true }],
          },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 10, tp: 10, v: 1436 }] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [{ t: 10, tp: 10, v: { x: 0.5611, y: 0.6164 } }] },
    });

    expect(observeTriggerEnd(session)).toEqual([
      {
        entityId: 33,
        value: ["Light the campfire", { 40: [[56.11, 61.64]] }],
        confidence: "low",
        provenance: { session: "test-session", t: 10 },
      },
    ]);
  });

  it("should ignore incomplete and non-event objectives", () => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          {
            t: 10,
            tp: 10,
            v: [
              { type: "event", text: "Not completed yet", finished: false },
              { type: "monster", text: "0/1 Kobold Vermin slain", finished: true },
            ],
          },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 10, tp: 10, v: 1436 }] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [{ t: 10, tp: 10, v: { x: 0.5, y: 0.5 } }] },
    });

    expect(observeTriggerEnd(session)).toEqual([]);
  });

  it("should skip non-enUS objective text", () => {
    const session = makeSession({
      GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
      "C_QuestLog.GetQuestObjectives": {
        "33": [{ t: 10, tp: 10, v: [{ type: "event", text: "Das Lagerfeuer anzünden", finished: true }] }],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 10, tp: 10, v: 1436 }] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [{ t: 10, tp: 10, v: { x: 0.5, y: 0.5 } }] },
    });

    expect(observeTriggerEnd(session)).toEqual([]);
  });

  it("should emit on the incomplete-to-complete transition, not for stale completed re-samples", () => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          { t: 5, tp: 5, v: [{ type: "event", text: "Light the campfire", finished: false }] },
          { t: 10, tp: 10, v: [{ type: "event", text: "Light the campfire", finished: true }] },
          // Stale: the objective stays finished in later re-samples.
          { t: 15, tp: 15, v: [{ type: "event", text: "Light the campfire", finished: true }] },
          { t: 20, tp: 20, v: [{ type: "event", text: "Light the campfire", finished: true }] },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1436 }] },
      "C_Map.GetPlayerMapPosition": {
        player: [
          { t: 5, tp: 5, v: { x: 0.1, y: 0.2 } },
          { t: 10, tp: 10, v: { x: 0.5611, y: 0.6164 } },
          { t: 15, tp: 15, v: { x: 0.9, y: 0.9 } },
          { t: 20, tp: 20, v: { x: 0.8, y: 0.8 } },
        ],
      },
    });

    expect(observeTriggerEnd(session)).toEqual([
      {
        entityId: 33,
        value: ["Light the campfire", { 40: [[56.11, 61.64]] }],
        confidence: "high",
        provenance: { session: "test-session", t: 10 },
      },
    ]);
  });

  it("should keep the first completed sample at low confidence when the objective is finished from the first positioned sample on", () => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          { t: 10, tp: 10, v: [{ type: "event", text: "Light the campfire", finished: true }] },
          { t: 15, tp: 15, v: [{ type: "event", text: "Light the campfire", finished: true }] },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1436 }] },
      "C_Map.GetPlayerMapPosition": {
        player: [
          { t: 10, tp: 10, v: { x: 0.5611, y: 0.6164 } },
          { t: 15, tp: 15, v: { x: 0.9, y: 0.9 } },
        ],
      },
    });

    expect(observeTriggerEnd(session)).toEqual([
      {
        entityId: 33,
        value: ["Light the campfire", { 40: [[56.11, 61.64]] }],
        confidence: "low",
        provenance: { session: "test-session", t: 10 },
      },
    ]);
  });

  it("should track each objective's state independently and remember the state of samples without position data", () => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          // No position at t=5: nothing is emitted there, but the incomplete
          // state is remembered, so the sample at t=10 is a transition.
          { t: 5, tp: 5, v: [{ type: "event", text: "Unpositioned", finished: false }] },
          { t: 10, tp: 10, v: [{ type: "event", text: "Unpositioned", finished: true }] },
          // A different objective reaching completion in the same stream.
          { t: 15, tp: 15, v: [{ type: "event", text: "Light the beacon", finished: false }] },
          { t: 20, tp: 20, v: [{ type: "event", text: "Light the beacon", finished: true }] },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1436 }] },
      "C_Map.GetPlayerMapPosition": {
        player: [
          { t: 10, tp: 10, v: { x: 0.3, y: 0.4 } },
          { t: 15, tp: 15, v: { x: 0.5, y: 0.5 } },
          { t: 20, tp: 20, v: { x: 0.6, y: 0.7 } },
        ],
      },
    });

    expect(observeTriggerEnd(session)).toEqual([
      {
        entityId: 33,
        value: ["Unpositioned", { 40: [[30, 40]] }],
        confidence: "high",
        provenance: { session: "test-session", t: 10 },
      },
      {
        entityId: 33,
        value: ["Light the beacon", { 40: [[60, 70]] }],
        confidence: "high",
        provenance: { session: "test-session", t: 20 },
      },
    ]);
  });

  describe("monster objectives completed without an NPC", () => {
    const pouchObjective = (text: string, finished: boolean, numRequired = 1) => ({
      type: "monster",
      text,
      finished,
      numRequired,
      numFulfilled: finished ? numRequired : 0,
    });

    function pouchSession(extra: SessionRecord["functions"] = {}): SessionRecord {
      return makeSession({
        GetLocale: { player: [{ t: 0, tp: 0, v: "enUS" }] },
        "C_QuestLog.GetQuestObjectives": {
          "33": [
            { t: 5, tp: 5, v: [pouchObjective("0/1 Pouch thrown into the sea", false)] },
            { t: 10, tp: 10, v: [pouchObjective("1/1 Pouch thrown into the sea", true)] },
          ],
        },
        "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1436 }] },
        "C_Map.GetPlayerMapPosition": {
          player: [
            { t: 5, tp: 5, v: { x: 0.3, y: 0.3 } },
            { t: 10, tp: 10, v: { x: 0.1548, y: 0.7044 } },
          ],
        },
        ...extra,
      });
    }

    it("should extract a single-credit monster objective at the completion position without its progress counter", () => {
      expect(observeTriggerEnd(pouchSession())).toEqual([
        {
          entityId: 33,
          value: ["Pouch thrown into the sea", { 40: [[15.48, 70.44]] }],
          confidence: "medium",
          provenance: { session: "test-session", t: 10 },
        },
      ]);
    });

    it("should strip a trailing progress counter", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("Pouch thrown into the sea: 0/1", false)] },
          { t: 10, tp: 10, v: [pouchObjective("Pouch thrown into the sea: 1/1", true)] },
        ],
      };

      expect(observeTriggerEnd(session).map((observation) => observation.value[0])).toEqual(["Pouch thrown into the sea"]);
    });

    it("should remember the unfinished state of a sample without position data", () => {
      const session = pouchSession();
      session.functions["C_Map.GetPlayerMapPosition"] = { player: [{ t: 10, tp: 10, v: { x: 0.1548, y: 0.7044 } }] };

      expect(observeTriggerEnd(session).map((observation) => [observation.provenance.t, observation.confidence])).toEqual([[10, "medium"]]);
    });

    it("should emit a completion first sampled without position data at the next positioned sample", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("0/1 Pouch thrown into the sea", false)] },
          { t: 8, tp: 8, v: [pouchObjective("1/1 Pouch thrown into the sea", true)] },
          { t: 10, tp: 10, v: [pouchObjective("1/1 Pouch thrown into the sea", true)] },
        ],
      };
      session.functions["C_Map.GetBestMapForUnit"] = {
        player: [
          { t: 0, tp: 0, v: 1436 },
          { t: 8, tp: 8, v: null },
          { t: 10, tp: 10, v: 1436 },
        ],
      };

      expect(observeTriggerEnd(session).map((observation) => observation.provenance.t)).toEqual([10]);
    });

    it("should ignore monster objectives that need more than one credit", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("0/3 Pouch thrown into the sea", false, 3)] },
          { t: 10, tp: 10, v: [pouchObjective("3/3 Pouch thrown into the sea", true, 3)] },
        ],
      };

      expect(observeTriggerEnd(session)).toEqual([]);
    });

    it("should ignore monster objectives that are first seen already finished", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [{ t: 10, tp: 10, v: [pouchObjective("1/1 Pouch thrown into the sea", true)] }],
      };

      expect(observeTriggerEnd(session)).toEqual([]);
    });

    it("should ignore kill objectives", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("0/1 Kobold Vermin slain", false)] },
          { t: 10, tp: 10, v: [pouchObjective("1/1 Kobold Vermin slain", true)] },
        ],
      };

      expect(observeTriggerEnd(session)).toEqual([]);
    });

    it("should ignore a monster objective whose name matches an NPC seen in the session", () => {
      const session = pouchSession({
        UnitGUID: { target: [{ t: 8, tp: 8, v: "Creature-0-5208-0-7-299-000123" }] },
        UnitName: { target: [{ t: 8, tp: 8, v: { 1: "Pouch thrown into the sea", n: 1 } }] },
      });

      expect(observeTriggerEnd(session)).toEqual([]);
    });

    it("should ignore a monster objective whose name without its trailing verb matches an NPC seen in the session", () => {
      const session = pouchSession({
        UnitGUID: { target: [{ t: 8, tp: 8, v: "Creature-0-5208-0-7-299-000123" }] },
        UnitName: { target: [{ t: 8, tp: 8, v: { 1: "Pouch thrown into the sea", n: 1 } }] },
      });
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("0/1 Pouch thrown into the sea destroyed", false)] },
          { t: 10, tp: 10, v: [pouchObjective("1/1 Pouch thrown into the sea destroyed", true)] },
        ],
      };

      expect(observeTriggerEnd(session)).toEqual([]);
    });

    it("should not count NPCs only under the mouse as seen", () => {
      const session = pouchSession({
        UnitGUID: { mouseover: [{ t: 8, tp: 8, v: "Creature-0-5208-0-7-299-000123" }] },
        UnitName: { mouseover: [{ t: 8, tp: 8, v: { 1: "Pouch thrown into the sea", n: 1 } }] },
      });

      expect(observeTriggerEnd(session).map((observation) => observation.value[0])).toEqual(["Pouch thrown into the sea"]);
    });

    it("should ignore talk objectives", () => {
      const session = pouchSession();
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "33": [
          { t: 5, tp: 5, v: [pouchObjective("0/1 Speak with the worker", false)] },
          { t: 10, tp: 10, v: [pouchObjective("1/1 Speak with the worker", true)] },
        ],
      };

      expect(observeTriggerEnd(session)).toEqual([]);
    });
  });

  it.each([
    ["a redacted player name", "Listen to Rathiril <name>"],
    ["an optional objective", "Learn more about Aeonas from Katherine (Optional)"],
  ])("should ignore objectives with %s", (_, text) => {
    const session = makeSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [
          { t: 5, tp: 5, v: [{ type: "event", text, finished: false }, { type: "monster", text: `0/1 ${text}`, finished: false, numRequired: 1 }] },
          { t: 10, tp: 10, v: [{ type: "event", text, finished: true }, { type: "monster", text: `1/1 ${text}`, finished: true, numRequired: 1 }] },
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1436 }] },
      "C_Map.GetPlayerMapPosition": { player: [{ t: 0, tp: 0, v: { x: 0.5, y: 0.5 } }] },
    });

    expect(observeTriggerEnd(session)).toEqual([]);
  });
});
