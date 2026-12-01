import { describe, expect, it } from "vitest";
import type { ObjectiveMatch } from "../../observers/quest/objectives";
import {
  CREATURE_OBJECTIVE_INDEX,
  ITEM_OBJECTIVE_INDEX,
  KILL_CREDIT_OBJECTIVE_INDEX,
  OBJECT_OBJECTIVE_INDEX,
  REPUTATION_OBJECTIVE_INDEX,
  mergeQuestObjectives,
} from "./objectives";

describe("mergeQuestObjectives", () => {
  function obs(value: ObjectiveMatch[], t = 1, session = "s") {
    return { entityId: 33, value, confidence: "low" as const, provenance: { session, t } };
  }
  /** A progress match needs 5 contributors when how many completed the objective is not known. */
  function inFiveSessions(match: ObjectiveMatch) {
    return Array.from({ length: 5 }, (_, i) => obs([match], 1, `s${i}`));
  }
  function item(id: number, index: number): ObjectiveMatch {
    return { kind: "item", name: `Item ${id}`, text: `Item ${id}: 0/1`, id, index };
  }

  it("should emit a positional table with only the buckets that have data (no leading nils)", () => {
    const matches: ObjectiveMatch[] = [
      { kind: "object", name: "Suspicious Cache", text: "0/1 Suspicious Cache", id: 2843, index: 0 },
      { kind: "item", name: "Tough Wolf Meat", text: "Tough Wolf Meat: 0/8", id: 750, index: 1 },
    ];

    expect(mergeQuestObjectives([obs(matches)])).toEqual({
      [OBJECT_OBJECTIVE_INDEX]: [2843],
      [ITEM_OBJECTIVE_INDEX]: [750],
    });
  });

  it("should dedupe ids for the same objective seen across multiple observations", () => {
    const matches: ObjectiveMatch[] = [
      { kind: "monster", name: "Kobold Vermin", text: "0/10 Kobold Vermin slain", id: 299, index: 0 },
    ];

    expect(mergeQuestObjectives([obs(matches, 1), obs(matches, 2)])).toEqual({ [CREATURE_OBJECTIVE_INDEX]: [299] });
  });

  it("should emit one id per objective when observations resolve the same objective to different ids", () => {
    const hecklefang = (id: number): ObjectiveMatch => ({
      kind: "monster", name: "Hecklefang Stalker", text: "0/7 Hecklefang Stalker slain", id, index: 0,
    });
    const stormhide = (id: number): ObjectiveMatch => ({
      kind: "monster", name: "Stormhide", text: "0/7 Stormhide slain", id, index: 1,
    });

    const result = mergeQuestObjectives([
      obs([hecklefang(4128), stormhide(3456)], 1, "a"),
      obs([hecklefang(4128), stormhide(3238)], 2, "b"),
      obs([stormhide(3238)], 3, "c"),
    ]);

    expect(result).toEqual({ [CREATURE_OBJECTIVE_INDEX]: [4128, 3238] });
  });

  it("should prefer the lowest id when conflicting ids for an objective are seen in equally many sessions", () => {
    const result = mergeQuestObjectives([obs([item(20, 0)], 1, "a"), obs([item(10, 0)], 2, "b")]);

    expect(result[ITEM_OBJECTIVE_INDEX]).toEqual([10]);
  });

  it("should count repeated observations from one session only once", () => {
    const result = mergeQuestObjectives([
      obs([item(10, 0)], 1, "a"),
      obs([item(10, 0)], 2, "a"),
      obs([item(10, 0)], 3, "a"),
      obs([item(20, 0)], 4, "b"),
      obs([item(20, 0)], 5, "c"),
    ]);

    expect(result[ITEM_OBJECTIVE_INDEX]).toEqual([20]);
  });

  it("should return an empty object when there are no observations", () => {
    expect(mergeQuestObjectives([])).toEqual({});
  });

  it("should order ids by their API objective index, not numerically", () => {
    const result = mergeQuestObjectives([obs([item(251291, 0), item(251284, 1), item(251261, 2)])]);

    expect(result[ITEM_OBJECTIVE_INDEX]).toEqual([251291, 251284, 251261]);
  });

  it("should keep API order when observations only matched some objectives", () => {
    // Water(0), Earth(1), Fire(2), Air(3): evidence for each totem shows up at different times.
    const result = mergeQuestObjectives([
      obs([item(274046, 2)], 1),
      obs([item(274044, 1), item(274046, 2), item(274047, 3)], 2),
      obs([item(274045, 0), item(274044, 1), item(274046, 2), item(274047, 3)], 3, "other-session"),
    ]);

    expect(result[ITEM_OBJECTIVE_INDEX]).toEqual([274045, 274044, 274046, 274047]);
  });

  it("should keep API order for mixed objective types independently", () => {
    const matches: ObjectiveMatch[] = [
      { kind: "monster", name: "Mob B", text: "0/1 Mob B slain", id: 200, index: 0 },
      { kind: "object", name: "Obj A", text: "0/1 Obj A", id: 100, index: 1 },
      { kind: "monster", name: "Mob A", text: "0/1 Mob A slain", id: 100, index: 2 },
      { kind: "item", name: "Item B", text: "Item B: 0/1", id: 300, index: 3 },
      { kind: "object", name: "Obj B", text: "0/1 Obj B", id: 200, index: 4 },
      { kind: "item", name: "Item A", text: "Item A: 0/1", id: 100, index: 5 },
    ];

    const result = mergeQuestObjectives([obs(matches)]);

    expect(result[CREATURE_OBJECTIVE_INDEX]).toEqual([200, 100]);
    expect(result[OBJECT_OBJECTIVE_INDEX]).toEqual([100, 200]);
    expect(result[ITEM_OBJECTIVE_INDEX]).toEqual([300, 100]);
  });

  describe("reputation objective", () => {
    const reputation = (id: number, value: number): ObjectiveMatch => ({
      kind: "reputation", name: "Friendly Magram Clan Centaur", text: "Friendly / Friendly Magram Clan Centaur", id, value, index: 1,
    });

    it("should emit the faction and value pair next to other objectives", () => {
      const result = mergeQuestObjectives([obs([item(254392, 0), reputation(93, 3000)])]);

      expect(result).toEqual({ [ITEM_OBJECTIVE_INDEX]: [254392], [REPUTATION_OBJECTIVE_INDEX]: [93, 3000] });
    });

    it("should pick the pair seen in the most sessions", () => {
      const result = mergeQuestObjectives([
        obs([reputation(93, 9000)], 1, "a"),
        obs([reputation(93, 3000)], 2, "b"),
        obs([reputation(93, 3000)], 3, "c"),
      ]);

      expect(result[REPUTATION_OBJECTIVE_INDEX]).toEqual([93, 3000]);
    });
  });

  it.each([
    ["0/1 Report to Shari Stilwell in Brill", "Shari Stilwell", "talk"],
    ["0/1 Listen to Illaya", "Illaya Amberwind", "event"],
    ["1/1 Veteran of the Third War met in Mount Hyjal", "Veteran of the Third War", "talk"],
    ["0/1 Pinto Horse", "Pinto", "interact"],
    ["0/1 Watch Ott craft the blade", "Ott", "event"],
    ["0/1 Witness the Stormpike Apocalypse", "Stormpike Apocalypse", "event"],
    ["0/5 Ogre Miners recruited", "Ogre Miner", "talk"],
    ["0/1 Convince the Twilight Miner", "Twilight Miner", "talk"],
    ["0/3 Persuade the Farmers", "Farmer", "talk"],
    ["0/8 Deathguards motivated", "Deathguard Cyrus", "interact"],
    ["Poultice Delivered to Maruke: 0/1", "Maruke", "interact"],
    ["0/8 Scourge Invaders slain", "Scourge Invader", undefined],
    ["0/3 Destroy the Gnoll Tents", "Gnoll Tent", undefined],
  ])("should give creatures matched by the progress of '%s' (%s) the icon %s", (text, npc, icon) => {
    const match: ObjectiveMatch = { kind: "monster", name: npc, text, id: 7, index: 0, progress: true };

    expect(mergeQuestObjectives(inFiveSessions(match)).creatureIcons).toEqual(icon ? { 7: icon } : undefined);
  });

  it("should give creatures matched by name no icon", () => {
    const kill: ObjectiveMatch = { kind: "monster", name: "Kobold Vermin", text: "0/1 Pinto Horse", id: 299, index: 1 };

    expect(mergeQuestObjectives([obs([kill])])).toEqual({ [CREATURE_OBJECTIVE_INDEX]: [299] });
  });


  describe("progress matches", () => {
    const progress = (text: string, npc: string): ObjectiveMatch => ({ kind: "monster", name: npc, text, id: 7, index: 0, progress: true });
    const kept = (text: string, npc: string) => mergeQuestObjectives(inFiveSessions(progress(text, npc)))[CREATURE_OBJECTIVE_INDEX] !== undefined;

    it.each([
      ["0/1 Pinto Horse", "Pinto"],
      ["0/5 Kodos Tamed", "Tamed Kodo"],
      ["0/8 Deathguards motivated", "Deathguard Cyrus"],
      ["0/10 Kobold Workers slain", "Kobold Worker"],
      ["0/5 Rats captured", "Deeprun Rat"],
      ["0/5 Peons Awoken", "Lazy Peon"],
      ["0/1 Listen to Illaya", "Illaya Amberwind"],
      ["0/1 Gauge Neeru Fireblade's reaction", "Neeru Fireblade"],
      ["0/1 Report to Shari Stilwell in Brill", "Shari Stilwell"],
      ["0/6 Lost One slain", "Lost One Muckdweller"],
      ["0/1 Confront Lorthuna", "High Priestess Lorthuna"],
      ["0/1 Report to Sergeant Ulka", "Sergeant Ulka"],
      ["0/1 Speak with Sully", "Sully McCleary"],
      ["0/1 Ghansurok baited with Nightsaber meat", "Ghansurok"],
      ["0/1 Poultice Delivered to Maruke", "Maruke"],
      ["0/1 Farholde Scouts rescued", "Farholde Scout"],
      ["0/1 Inspect the Striped Frostsaber", "Riding Striped Frostsaber"],
      ["0/1 Offer aid to the Frightened Paladin", "Frightened Paladin"],
      ["0/1 Bring the Seed to Tharnariun", "Tharnariun Treetender"],
      ["0/1 Take the Helmet to Gorn", "Gorn Steelhelm"],
    ])("should keep '%s' matched to %s", (text, npc) => {
      expect(kept(text, npc)).toBe(true);
    });

    it.each([
      ["0/8 Tarantula Egg destroyed", "Greater Tarantula"],
      ["0/3 Twilight Ritual Circle destroyed", "Twilight Ritualist"],
      ["0/1 Eastern pylon repaired", "Decrepit Pylon Protector"],
      ["0/4 Portals Banished", "Demon Portal Guardian"],
      ["0/7 Deviate Ravager slain", "Deviate Slayer"],
      ["0/1 Twilight miner convinced", "Twilight Shadowmancer"],
      ["0/1 Fallrook Varietal delivered to Dun Garok", "Dun Garok Mountaineer"],
      ["0/1 Warlock Bones Thrown on Slime Altar", "Noxious Slime"],
      ["0/1 Ghansurok baited with Nightsaber meat", "Nightsaber Guardian"],
      ["0/1 Sealed Company Request delivered to Hillsbrad council", "Hillsbrad Footman"],
    ])("should drop '%s' matched to %s, which shares too little of its name", (text, npc) => {
      expect(kept(text, npc)).toBe(false);
    });
  });

  describe("kill credits", () => {
    /** `contributors` sessions of different contributors whose objective at `index` progressed with NPC `id`. */
    const progressed = (id: number, name: string, text: string, contributors: number, index = 0) =>
      Array.from({ length: contributors }, (_, i) => ({
        entityId: 93429,
        value: [{ kind: "monster", name, text, id, index, progress: true }] as ObjectiveMatch[],
        confidence: "low" as const,
        provenance: { session: `${id}-${i}`, sessionKey: `${id}-${i}`, contributorId: `${id}-${i}`, t: 1 },
      }));
    const lostOnes = (text = "0/10 Lost One slain") => [
      ...progressed(759, "Lost One Hunter", text, 40),
      ...progressed(760, "Lost One Muckdweller", text, 39),
      ...progressed(762, "Lost One Riftseeker", text, 22),
      ...progressed(761, "Lost One Seer", text, 19),
      ...progressed(757, "Lost One Fisherman", text, 5),
    ];

    it("should credit an objective that progressed with several NPCs to each of them, the most common as base", () => {
      const value = mergeQuestObjectives(lostOnes());

      expect(value[KILL_CREDIT_OBJECTIVE_INDEX]).toEqual([{ ids: [759, 760, 761, 762], baseId: 759, icon: "slay" }]);
      expect(value[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
    });

    it("should leave out NPCs seen by fewer than a quarter of the most common one's contributors", () => {
      expect(mergeQuestObjectives(lostOnes())[KILL_CREDIT_OBJECTIVE_INDEX]?.[0].ids).not.toContain(757);
    });

    it("should give a kill credit of another action its progress icon", () => {
      const kodos = [...progressed(4700, "Tamed Kodo", "0/5 Kodos Tamed", 10), ...progressed(4701, "Tamed Kodo", "0/5 Kodos Tamed", 9)];

      expect(mergeQuestObjectives(kodos)[KILL_CREDIT_OBJECTIVE_INDEX]).toEqual([{ ids: [4700, 4701], baseId: 4700, icon: "interact" }]);
    });

    it("should keep an objective with a single NPC a creature objective next to a kill credit", () => {
      const quest = [...lostOnes(), ...progressed(1, "Pinto", "0/1 Pinto Horse", 30, 1)];

      expect(mergeQuestObjectives(quest)).toMatchObject({
        [CREATURE_OBJECTIVE_INDEX]: [1],
        [KILL_CREDIT_OBJECTIVE_INDEX]: [{ ids: [759, 760, 761, 762], baseId: 759 }],
      });
    });

    it("should report the NPCs of each kill credit, also those left out", () => {
      expect(mergeQuestObjectives(lostOnes()).killCreditReview).toEqual([
        {
          index: 0,
          text: "Lost One slain",
          kept: [
            { id: 759, name: "Lost One Hunter", contributors: 40 },
            { id: 760, name: "Lost One Muckdweller", contributors: 39 },
            { id: 762, name: "Lost One Riftseeker", contributors: 22 },
            { id: 761, name: "Lost One Seer", contributors: 19 },
          ],
          dropped: [{ id: 757, name: "Lost One Fisherman", contributors: 5 }],
        },
      ]);
    });
  });

  describe("progress matches that explain too few completions", () => {
    const progressed = (id: number, name: string, text: string, contributors: number) =>
      Array.from({ length: contributors }, (_, i) => ({
        entityId: 92872,
        value: [{ kind: "monster", name, text, id, index: 0, progress: true }] as ObjectiveMatch[],
        confidence: "low" as const,
        provenance: { session: `${id}-${i}`, sessionKey: `${id}-${i}`, contributorId: `${id}-${i}`, t: 1 },
      }));
    const text = "0/1 Pouch of Tomb Dust thrown into the sea behind Stromgarde";

    it("should drop a progress match fewer than a fifth of the contributors who completed the objective made", () => {
      // 92872: three characters had a Stromgarde Cavalryman targeted when they threw the pouch, 234 completed it.
      const completions = new Map([["Pouch of Tomb Dust thrown into the sea behind Stromgarde", 234]]);

      expect(mergeQuestObjectives(progressed(2738, "Stromgarde Cavalryman", text, 30), completions)[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
    });

    it("should keep a progress match a fifth of the completions were made with", () => {
      const completions = new Map([["Pinto Horse", 100]]);

      expect(mergeQuestObjectives(progressed(1, "Pinto", "0/1 Pinto Horse", 20), completions)[CREATURE_OBJECTIVE_INDEX]).toEqual([1]);
    });

    it("should drop a progress match of fewer than 5 contributors when the completions are unknown", () => {
      expect(mergeQuestObjectives(progressed(1, "Pinto", "0/3 Pinto Horse", 4))[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
      expect(mergeQuestObjectives(progressed(1, "Pinto", "0/3 Pinto Horse", 5))[CREATURE_OBJECTIVE_INDEX]).toEqual([1]);
    });
  });

  describe("npcs named only partly after what an objective did", () => {
    const progressed = (id: number, name: string, text: string, contributors: number) =>
      Array.from({ length: contributors }, (_, i) => ({
        entityId: 96622,
        value: [{ kind: "monster", name, text, id, index: 0, progress: true }] as ObjectiveMatch[],
        confidence: "low" as const,
        provenance: { session: `${id}-${i}`, sessionKey: `${id}-${i}`, contributorId: `${id}-${i}`, t: 1 },
      }));

    it("should keep one at least half of the completions were made with", () => {
      // "to Enho" names Enho Runehoof only by his first name; all 119 completions had him targeted.
      const completions = new Map([["Poultice Delivered to Enho", 119]]);

      expect(mergeQuestObjectives(progressed(265862, "Enho Runehoof", "0/1 Poultice Delivered to Enho", 119), completions)[CREATURE_OBJECTIVE_INDEX]).toEqual([
        265862,
      ]);
    });

    it("should drop one fewer than half of the completions were made with, as it is only named after the place", () => {
      const completions = new Map([["Fallrook Varietal delivered to Dun Garok", 513]]);

      expect(
        mergeQuestObjectives(progressed(2344, "Dun Garok Mountaineer", "0/1 Fallrook Varietal delivered to Dun Garok", 114), completions)[CREATURE_OBJECTIVE_INDEX],
      ).toBeUndefined();
    });

    it("should drop one when it is not known how many completed the objective", () => {
      expect(mergeQuestObjectives(progressed(265862, "Enho Runehoof", "0/3 Poultice Delivered to Enho", 119))[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
    });
  });

  describe("npcs an objective names", () => {
    const progressed = (id: number, name: string, text: string, contributors: number, prefix = `${id}`) =>
      Array.from({ length: contributors }, (_, i) => ({
        entityId: 92640,
        value: [{ kind: "monster", name, text, id, index: 0, progress: true }] as ObjectiveMatch[],
        confidence: "low" as const,
        provenance: { session: `${prefix}-${i}`, sessionKey: `${prefix}-${i}`, contributorId: `${prefix}-${i}`, t: 1 },
      }));

    it.each([
      ["0/1 Recruit the Windshapers", "Windshaper Shaman"],
      ["0/1 Confront Lorthuna", "High Priestess Lorthuna"],
    ])("should keep '%s' matched to %s, however few of its completions were made with it", (text, npc) => {
      const completions = new Map([[text.slice(4), 936]]);

      expect(mergeQuestObjectives(progressed(259058, npc, text, 29), completions)[CREATURE_OBJECTIVE_INDEX]).toEqual([259058]);
    });

    it.each([
      ["0/1 Find Shaw's Agent in Theramore", "Theramore Guard"],
      ["0/1 Travel to Theramore and find the mysterious merchant.", "Theramore Guard"],
      ["0/1 Find the secluded house in Shen'dar Highlands", "Highlands Ursera"],
    ])("should still drop '%s' matched to %s, which only shares a place, when too few completions were made with it", (text, npc) => {
      const completions = new Map([[text.slice(4), 460]]);

      expect(mergeQuestObjectives(progressed(4979, npc, text, 7), completions)[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
    });

    it("should not let an npc the objective does not name pass along with one it names", () => {
      // Both share one word with the text, but only the agent is what it is about.
      const text = "0/1 Find the Agent in Theramore";
      const completions = new Map([[text.slice(4), 460]]);
      const quest = [...progressed(1, "Agent Smith", text, 10), ...progressed(4979, "Theramore Guard", text, 7)];

      expect(mergeQuestObjectives(quest, completions)[CREATURE_OBJECTIVE_INDEX]).toEqual([1]);
    });

    it("should keep only the npcs sharing the most words with the objective", () => {
      // 94888: Rog'mar Scouts stand among the Farholde Scouts to rescue.
      const scouts = [
        ...progressed(256904, "Farholde Scout", "0/5 Farholde Scouts rescued", 417),
        ...progressed(257450, "Rog'mar Scout", "0/5 Farholde Scouts rescued", 159),
      ];

      const value = mergeQuestObjectives(scouts);

      expect(value[CREATURE_OBJECTIVE_INDEX]).toEqual([256904]);
      expect(value[KILL_CREDIT_OBJECTIVE_INDEX]).toBeUndefined();
    });
  });

  describe("objective slots", () => {
    const matched = (match: ObjectiveMatch, contributors: number, prefix: string) =>
      Array.from({ length: contributors }, (_, i) => ({
        entityId: 33,
        value: [match],
        confidence: "low" as const,
        provenance: { session: `${prefix}-${i}`, sessionKey: `${prefix}-${i}`, contributorId: `${prefix}-${i}`, t: 1 },
      }));

    it("should not give a creature the icon of a progress match of another slot that was dropped", () => {
      const quest = [
        ...matched({ kind: "monster", name: "Sully McCleary", text: "0/1 Speak with Sully", id: 7, index: 0, progress: true }, 1, "talk"),
        ...matched({ kind: "monster", name: "Sully McCleary", text: "Sully McCleary slain: 0/1", id: 7, index: 1 }, 3, "kill"),
      ];

      const value = mergeQuestObjectives(quest);

      expect(value[CREATURE_OBJECTIVE_INDEX]).toEqual([7]);
      expect(value.creatureIcons).toBeUndefined();
    });

    it("should keep a creature matched by name in a slot whose progress matches are too few", () => {
      const quest = [
        ...matched({ kind: "monster", name: "Kobold Vermin", text: "Kobold Vermin slain: 0/10", id: 6, index: 0 }, 3, "name"),
        ...matched({ kind: "monster", name: "Kobold Vermin", text: "Kobold Vermin slain: 1/10", id: 6, index: 0, progress: true }, 1, "progress"),
      ];

      expect(mergeQuestObjectives(quest)[CREATURE_OBJECTIVE_INDEX]).toEqual([6]);
    });

    it("should still make a kill credit of a slot that progressed with several npcs when one was also matched by name", () => {
      const text = "Lost One slain: 0/10";
      const quest = [
        ...matched({ kind: "monster", name: "Lost One Hunter", text, id: 759, index: 0 }, 3, "name"),
        ...matched({ kind: "monster", name: "Lost One Hunter", text, id: 759, index: 0, progress: true }, 20, "hunter"),
        ...matched({ kind: "monster", name: "Lost One Seer", text, id: 761, index: 0, progress: true }, 15, "seer"),
      ];

      expect(mergeQuestObjectives(quest)[KILL_CREDIT_OBJECTIVE_INDEX]).toEqual([{ ids: [759, 761], baseId: 759, icon: "slay" }]);
    });

    it("should give the creature a slot exports its progress icon also when it was matched by name", () => {
      const quest = [
        ...matched({ kind: "monster", name: "Sully McCleary", text: "Speak with Sully McCleary: 0/1", id: 7, index: 0 }, 3, "name"),
        ...matched({ kind: "monster", name: "Sully McCleary", text: "Speak with Sully McCleary: 0/1", id: 7, index: 0, progress: true }, 5, "talk"),
      ];

      expect(mergeQuestObjectives(quest).creatureIcons).toEqual({ 7: "talk" });
    });

    it("should drop a progress match whose exported npc alone explains too few completions", () => {
      // Together they reach a fifth of the 900 completions, but the Highlands Bear is left out of the export.
      const text = "0/1 Find the secluded house in Shen'dar Highlands";
      const quest = [
        ...matched({ kind: "monster", name: "Highlands Ursera", text, id: 1, index: 0, progress: true }, 150, "ursera"),
        ...matched({ kind: "monster", name: "Highlands Bear", text, id: 2, index: 0, progress: true }, 30, "bear"),
      ];

      expect(mergeQuestObjectives(quest, new Map([[text.slice(4), 900]]))[CREATURE_OBJECTIVE_INDEX]).toBeUndefined();
    });
  });
});
