import { describe, expect, it } from "vitest";
import type { SessionRecord } from "../core/types";
import { addStagedSessions, createAccumulator, extractAll, finalize, foldSessions, type StagedSession } from "./index";
import { MIN_GIVER_SESSIONS } from "./merge/quest/relations";
import { apiSample, creatureGuid, makeSession, traceEvent } from "../test/fixtures";

/** Creates a session with a Forever interfaceVersion (16001) */
function makeForeverSession(functions: SessionRecord["functions"]): SessionRecord {
  return makeSession({
    ...functions,
    GetBuildInfo: { player: [apiSample(0, 0, 16001)] },
  });
}

/** Copies of a session, so its quest givers reach MIN_GIVER_SESSIONS. */
function inMinGiverSessions(session: SessionRecord): SessionRecord[] {
  return Array.from({ length: MIN_GIVER_SESSIONS }, () => session);
}

/** Creates a session with a TBC interfaceVersion (10xxx) */
function makeTBCSession(functions: SessionRecord["functions"]): SessionRecord {
  return makeSession({
    ...functions,
    GetBuildInfo: { player: [apiSample(0, 0, 10102)] },
  });
}

describe("extractAll (full chain: observe -> aggregate -> emit -> write)", () => {
  it("should export the name of the newest sessions for a renamed npc", () => {
    const sighting = (name: string, serverTime: number) =>
      makeForeverSession({
        GetLocale: { player: [apiSample(0, 0, "enUS")] },
        GetServerTime: [apiSample(0, 0, serverTime)],
        UnitGUID: { npc: [apiSample(3, 3, creatureGuid(277055))] },
        UnitName: { npc: [apiSample(3, 3, { 1: name, n: 1 })] },
      });

    const { npcFixes } = extractAll(
      [
        sighting("Axle Smoothslice", 1000),
        sighting("Axle Smoothslice", 2000),
        sighting("Axle Smoothslice", 3000),
        sighting("Edine Sharphorn", 4000),
        sighting("Edine Sharphorn", 5000),
      ],
      { sourceFileNames: ["test.lua"], now: new Date("2020-01-01T00:00:00.000Z"), maxIds: { npc: 0, quest: 0, item: 0, object: 0 } },
    );

    expect(npcFixes).toContain('[npcKeys.name] = "Edine Sharphorn",');
    expect(npcFixes).not.toContain("Axle Smoothslice");
  });

  it("should export the level range of an npc seen in several sessions", () => {
    const sighting = (level: number) =>
      makeForeverSession({
        UnitGUID: { target: [apiSample(3, 3, creatureGuid(200001))] },
        UnitLevel: { target: [apiSample(3, 3, level)] },
      });

    const { npcFixes } = extractAll([sighting(12), sighting(12), sighting(13), sighting(13)], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    expect(npcFixes).toContain("[npcKeys.minLevel] = 12,");
    expect(npcFixes).toContain("[npcKeys.maxLevel] = 13,");
  });

  it("should export the rank of an npc seen in several sessions", () => {
    const sighting = () =>
      makeForeverSession({
        UnitGUID: { target: [apiSample(3, 3, creatureGuid(200001))] },
        UnitClassification: { target: [apiSample(3, 3, "rareelite")] },
      });

    const { npcFixes } = extractAll([sighting(), sighting()], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    expect(npcFixes).toContain("[npcKeys.rank] = 2,");
  });

  it("should not export rank 0 of a normal npc", () => {
    const sighting = () =>
      makeForeverSession({
        UnitGUID: { target: [apiSample(3, 3, creatureGuid(200001))] },
        UnitClassification: { target: [apiSample(3, 3, "normal")] },
      });

    const { npcFixes } = extractAll([sighting(), sighting()], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    expect(npcFixes).not.toContain("npcKeys.rank");
  });

  describe("npc subnames", () => {
    const sighting = (subName: string, serverTime: number, npcId = 200001) =>
      makeForeverSession({
        GetLocale: { player: [apiSample(0, 0, "enUS")] },
        GetServerTime: [apiSample(0, 0, serverTime)],
        UnitSubName: { mouseover: [apiSample(3, 3, subName)] },
        UnitSubNameGUID: { mouseover: [apiSample(3, 3, creatureGuid(npcId))] },
      });
    const run = (sessions: SessionRecord[]) =>
      extractAll(sessions, { sourceFileNames: ["test.lua"], now: new Date("2020-01-01T00:00:00.000Z"), maxIds: { npc: 0, quest: 0, item: 0, object: 0 } }).npcFixes;

    it("should export the subname of an npc seen in two sessions", () => {
      expect(run([sighting("Weapon Vendor", 1000), sighting("Weapon Vendor", 2000)])).toContain('[npcKeys.subName] = "Weapon Vendor",');
    });

    it("should not export a subname seen in only one session", () => {
      expect(run([sighting("Weapon Vendor", 1000)])).not.toContain("npcKeys.subName");
    });

    it("should not export a single wrong subname over a conflicting one without a subname", () => {
      expect(run([sighting("Isaac Chan's Companion", 1000), sighting("", 2000)])).not.toContain("npcKeys.subName");
    });

    it("should export the subname most sessions agree on over a wrong one", () => {
      const fixes = run([sighting("Tailor", 1000), sighting("Tailor", 2000), sighting("Leatherworker", 3000)]);

      expect(fixes).toContain('[npcKeys.subName] = "Tailor",');
    });

    it("should not export a subname without a clear majority", () => {
      const fixes = run([sighting("Tailor", 1000), sighting("Tailor", 2000), sighting("Tailor", 3000), sighting("Leatherworker", 4000), sighting("Leatherworker", 5000)]);

      expect(fixes).not.toContain("npcKeys.subName");
    });

    it("should not export the empty subname of an npc without one", () => {
      expect(run([sighting("", 1000), sighting("", 2000)])).not.toContain("npcKeys.subName");
    });

    it("should not export a level line as the subname of an npc", () => {
      expect(run([sighting("Level 28", 1000), sighting("Level 28", 2000)])).not.toContain("npcKeys.subName");
    });
  });

  it("should produce a paste-ready foreverNpcTraces.lua correction for an npc encountered in the session", () => {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
      "C_Map.GetBestMapForUnit": { player: [apiSample(3, 3, 1436)] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [apiSample(3, 3, { x: 0.3001, y: 0.8602 })] },
    });

    const { npcFixes } = extractAll([session], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    expect(npcFixes).toContain("function ForeverNpcTraces:Load()");
    expect(npcFixes).toContain("-- Source trace files: 1");
    expect(npcFixes).toContain("[823] = {");
    expect(npcFixes).toContain('[npcKeys.name] = "Deputy Willem",');
    expect(npcFixes).toContain("[npcKeys.spawns] = {[40]={{30.01,86.02}}},");
  });

  it("should only emit fields that were actually observed, not every schema field", () => {
    const session = makeForeverSession({
      UnitGUID: { target: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      "C_Map.GetBestMapForUnit": { player: [apiSample(3, 3, 1436)] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [apiSample(3, 3, { x: 0.3001, y: 0.8602 })] },
    });

    const { npcFixes } = extractAll([session], { sourceFileNames: ["test.lua"] });

    // No level was observed, so the levels must not appear in the correction at
    // all - no defaulting to 0/nil.
    expect(npcFixes).not.toContain("npcKeys.minLevel");
    expect(npcFixes).not.toContain("npcKeys.maxLevel");
  });
});

describe("extractAll (quest/item/object entities)", () => {
  it("should produce a paste-ready quest XP file from the reward XP of new and known quests", () => {
    const session = makeForeverSession({
      GetQuestID: [apiSample(10, 10.5, 96659), apiSample(10, 10.6, 0)],
      GetRewardXP: [apiSample(10, 10.5, 900), apiSample(10, 10.6, 0)],
      UnitLevel: { player: [apiSample(0, 0, 9)] },
      GetQuestLogTitle: { "96659": [apiSample(3, 3, { 1: "A Threat Within", 2: 12, n: 2 })] },
    });

    const { questXp } = extractAll([session], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });
    expect(questXp).toContain("QuestXP.db[96659] = {12, 910}");

    const known = extractAll([session], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 96659, item: 0, object: 0 } });
    expect(known.questXp).toContain("QuestXP.db[96659] = {12, 910}");
  });

  it("should produce a paste-ready foreverQuestTraces.lua correction for a quest encountered in the session", () => {
    const session = makeForeverSession({
      GetQuestID: [apiSample(3, 3, 96659)],
      QuestLogZone: { "96659": [apiSample(2, 2, "Westfall")] },
      "C_QuestLog.GetQuestObjectives": {
        "96659": [
          apiSample(3, 3, [
            { type: "item", text: "Tough Wolf Meat: 0/8" },
            { type: "event", text: "Light the campfire", finished: true },
          ]),
        ],
      },
      GetLootSlotLink: {
        "1": [apiSample(4, 4, "|Hitem:750::::::::1::::::::::|h[Tough Wolf Meat]|h[|r")],
      },
      GetLootSlotInfo: {
        "1": [apiSample(4, 4, { 2: "Tough Wolf Meat", 6: true, 7: 96659, n: 10 })],
      },
      GetTitleText: [apiSample(3, 3, "A Threat Within")],
      GetLocale: { player: [apiSample(3, 3, "enUS")] },
      "C_Map.GetBestMapForUnit": { player: [apiSample(3, 3, 1436)] }, // uiMapID 1436 = Westfall (area 40),
      "C_Map.GetPlayerMapPosition": { player: [apiSample(3, 3, { x: 0.3001, y: 0.8602 })] },
      UnitGUID: { target: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { target: [apiSample(3, 3, { 1: "Deputy Willem", 2: "", n: 2 })] },
    });

    const { questFixes } = extractAll([session], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });

    expect(questFixes).toContain("function ForeverQuestTraces:Load()");

    expect(questFixes).toContain("function ForeverQuestTraces:Load()");
    expect(questFixes).toContain("[96659] = {");
    expect(questFixes).toContain('[questKeys.name] = "A Threat Within",');
    // zoneOrSort not extracted in tests due to CSV loading limitations
    expect(questFixes).toContain("[questKeys.objectives] = {nil,nil,{{750}}},");
    expect(questFixes).toContain('[questKeys.triggerEnd] = {"Light the campfire",{[40]={{30.01,86.02}}}},');  });

  describe("requiredRaces and requiredClasses", () => {
    const QUEST = 96659;
    const [HUMAN, ORC, DWARF, UNDEAD] = [1, 2, 3, 5];
    const [WARRIOR, PALADIN, MAGE] = [1, 2, 8];

    /** A session of a level 10 character of `raceId` and `classId`, which saw the quest when `sawQuest`. */
    function character(key: string, raceId: number, classId: number, sawQuest: boolean, quest = QUEST): StagedSession {
      const provenance = { session: key, t: 1 };
      const value = [raceId, classId];
      return {
        sessionKey: key,
        sessionTime: 100,
        scalars: [
          ["characterLevels", [{ entityId: 10, value, confidence: "high", provenance }]],
          ...(sawQuest
            ? ([
                ["questCharacters", [{ entityId: quest, value, confidence: "high", provenance }]],
                ["questLevel", [{ entityId: quest, value: 10, confidence: "high", provenance }]],
              ] as StagedSession["scalars"])
            : []),
        ],
        observations: [],
      };
    }

    /** 20 sessions of every race and class that never saw the quest, so each is common. */
    const everyone = [HUMAN, ORC, DWARF, UNDEAD].flatMap((raceId) =>
      [WARRIOR, PALADIN, MAGE].flatMap((classId) => Array.from({ length: 20 }, (_, i) => character(`pop-${raceId}-${classId}-${i}`, raceId, classId, false))),
    );

    function run(sessions: StagedSession[], maxQuestId = 0) {
      const acc = createAccumulator({ npc: 0, quest: maxQuestId, item: 0, object: 0 });
      addStagedSessions(acc, [...everyone, ...sessions]);
      return finalize(acc, { sourceFileNames: ["test.lua"] }).questFixes;
    }

    const sawQuest = (count: number, races: number[], classes: number[], quest = QUEST) =>
      Array.from({ length: count }, (_, i) => character(`saw-${quest}-${i}`, races[i % races.length], classes[i % classes.length], true, quest));

    it("should export the classes seen and every race when both factions saw the quest", () => {
      const questFixes = run(sawQuest(4, [HUMAN, ORC, DWARF, UNDEAD], [MAGE]));

      expect(questFixes).toContain("[questKeys.requiredClasses] = classIDs.MAGE,");
      expect(questFixes).toContain("[questKeys.requiredRaces] = raceIDs.NONE,");
    });

    it("should export the Horde and Paladins for a quest a single Undead Paladin saw", () => {
      const questFixes = run(sawQuest(1, [UNDEAD], [PALADIN]));

      expect(questFixes).toContain("[questKeys.requiredRaces] = raceIDs.ALL_HORDE,");
      expect(questFixes).toContain("[questKeys.requiredClasses] = classIDs.PALADIN,");
    });

    it("should export nothing for quests known from Classic", () => {
      expect(run(sawQuest(40, [UNDEAD], [PALADIN], 1393), 90000)).not.toMatch(/requiredRaces|requiredClasses/);
    });
  });

  it("should export objectivesText as a line list, keeping blank separator lines", () => {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      "GetQuestLogQuestText": {
        "25": [
          apiSample(10, 10, {
            1: "Warlord Senta has a problem...",
            2: "Dispatch 12 Befouled Water Elementals at Mystral Lake.\n\nScout the gazebo on Mystral Lake.\n\nReturn to Mastok Wrilehiss.",
            n: 2,
          }),
        ],
      },
    });

    const { questFixes } = extractAll([session], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });

    expect(questFixes).toContain(
      '[questKeys.objectivesText] = {"Dispatch 12 Befouled Water Elementals at Mystral Lake.","","Scout the gazebo on Mystral Lake.","","Return to Mastok Wrilehiss."},',
    );
    expect(questFixes).not.toContain("Warlord Senta has a problem");
  });

  it("should produce a paste-ready foreverItemTraces.lua correction for a looted item", () => {
    const session = makeForeverSession({
      GetLootSlotLink: { "1": [apiSample(0, 0, "|Hitem:750::::::::1::::::::::|h[Tough Wolf Meat]|h[|r")] },
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      "C_Map.GetBestMapForUnit": { player: [apiSample(0, 0, 1436)] },
      "C_Map.GetPlayerMapPosition": { player: [apiSample(0, 0, { x: 0.3001, y: 0.8602 })] },
    });

    const { itemFixes } = extractAll([session], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });

    expect(itemFixes).toContain("function ForeverItemTraces:Load()");
    expect(itemFixes).toContain("[750] = {");
    expect(itemFixes).toContain('[itemKeys.name] = "Tough Wolf Meat",');
  });

  describe("item names", () => {
    const looted = (link: string) =>
      makeForeverSession({
        GetLootSlotLink: { "1": [apiSample(0, 0, link)] },
        GetLocale: { player: [apiSample(0, 0, "enUS")] },
      });
    const extractItems = (sessions: SessionRecord[]) =>
      extractAll(sessions, { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });

    it("should take the name from the ItemSparse CSV over the trace", () => {
      // Item links carry random suffixes such as "of the Bear".
      const { itemFixes } = extractItems([looted("|Hitem:2589::::::::1::::::::::|h[Linen Cloth of the Bear]|h[|r")]);

      expect(itemFixes).toContain('[itemKeys.name] = "Linen Cloth",');
    });

    it("should fall back to the trace name and report items the CSV does not have", () => {
      const bundle = extractItems([looted("|Hitem:999999::::::::1::::::::::|h[Brand New Item]|h[|r")]);

      expect(bundle.itemFixes).toContain('[itemKeys.name] = "Brand New Item",');
      expect(bundle.itemsMissingFromCsv).toEqual([999999]);
    });
  });

  describe("object names", () => {
    const sighting = (name: string, serverTime: number, objectId = 2843) =>
      makeForeverSession({
        GetLocale: { player: [apiSample(0, 0, "enUS")] },
        GetServerTime: [apiSample(0, 0, serverTime)],
        UnitGUID: { target: [apiSample(3, 3, `GameObject-0-5208-0-7-${objectId}-0000399`)] },
        UnitName: { target: [apiSample(3, 3, { 1: name, n: 1 })] },
        "C_Map.GetBestMapForUnit": { player: [apiSample(3, 3, 1436)] }, // uiMapID 1436 = Westfall (area 40),
        "C_Map.GetPlayerMapPosition": { player: [apiSample(3, 3, { x: 0.3001, y: 0.8602 })] },
      });
    const run = (sessions: SessionRecord[]) =>
      extractAll(sessions, { sourceFileNames: ["test.lua"], now: new Date("2020-01-01T00:00:00.000Z"), maxIds: { npc: 0, quest: 0, item: 0, object: 0 } }).objectFixes;

    it("should produce a paste-ready foreverObjectTraces.lua correction for a GameObject encountered in two sessions", () => {
      const objectFixes = run([sighting("Suspicious Chest", 1000), sighting("Suspicious Chest", 2000)]);

      expect(objectFixes).toContain("function ForeverObjectTraces:Load()");
      expect(objectFixes).toContain("[2843] = {");
      expect(objectFixes).toContain('[objectKeys.name] = "Suspicious Chest",');
      expect(objectFixes).toContain("[objectKeys.spawns] = {[40]={{30.01,86.02}}},");
    });

    it("should export an object name seen in only one session when no other name was seen", () => {
      const fixes = run([sighting("Suspicious Chest", 1000)]);

      expect(fixes).toContain('[objectKeys.name] = "Suspicious Chest",');
      expect(fixes).toContain("[objectKeys.spawns] = {[40]={{30.01,86.02}}},");
    });

    it("should not export an object name when two names were seen in one session each", () => {
      const fixes = run([sighting("Suspicious Chest", 1000), sighting("Wooden Chair", 2000)]);

      expect(fixes).not.toContain("objectKeys.name");
      expect(fixes).toContain("[objectKeys.spawns] = {[40]={{30.01,86.02}}},");
    });

    it("should export the name most sessions agree on, not the newest", () => {
      const fixes = run([sighting("Dalaran Digest", 1000), sighting("Dalaran Digest", 2000), sighting("Dalaran Digest", 3000), sighting("Dalaran Digest", 4000), sighting("Leyline Focus", 5000), sighting("Leyline Focus", 6000)]);

      expect(fixes).toContain('[objectKeys.name] = "Dalaran Digest",');
      expect(fixes).not.toContain("Leyline Focus");
    });

    it("should not export an object name without a clear majority", () => {
      const fixes = run([sighting("Relic Coffer", 1000), sighting("Relic Coffer", 2000), sighting("Relic Coffer", 3000), sighting("Relic Coffer Door", 4000), sighting("Relic Coffer Door", 5000)]);

      expect(fixes).not.toContain("objectKeys.name");
      expect(fixes).toContain("[objectKeys.spawns] = {[40]={{30.01,86.02}}},");
    });
  });

  it("should export triggerEnd for the quest's zoneOrSort zone with a single coordinate pair", () => {
    // The event objective is completed once per session (each session observes
    // one incomplete->complete transition): in Elwynn Forest (uiMapID 1429 ->
    // areaID 12) and in Westfall (uiMapID 1436 -> areaID 40). The quest log
    // header says Westfall, so the Westfall completion must win.
    const sessionInElwynn = makeForeverSession({
      GetQuestID: [apiSample(3, 3, 96659)],
      QuestLogZone: { "96659": [apiSample(2, 2, "Westfall")] },
      "C_QuestLog.GetQuestObjectives": {
        "96659": [
          apiSample(8, 8, [{ type: "event", text: "Light the campfire", finished: false }]),
          apiSample(12, 12, [{ type: "event", text: "Light the campfire", finished: true }]),
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [apiSample(12, 12, 1429)] },
      "C_Map.GetPlayerMapPosition": { player: [apiSample(12, 12, { x: 0.4746, y: 0.6218 })] },
    });
    const sessionInWestfall = makeForeverSession({
      GetQuestID: [apiSample(3, 3, 96659)],
      QuestLogZone: { "96659": [apiSample(2, 2, "Westfall")] },
      "C_QuestLog.GetQuestObjectives": {
        "96659": [
          apiSample(16, 16, [{ type: "event", text: "Light the campfire", finished: false }]),
          apiSample(20, 20, [{ type: "event", text: "Light the campfire", finished: true }]),
        ],
      },
      "C_Map.GetBestMapForUnit": { player: [apiSample(20, 20, 1436)] },
      "C_Map.GetPlayerMapPosition": { player: [apiSample(20, 20, { x: 0.5611, y: 0.6164 })] },
    });

    const { questFixes } = extractAll([sessionInElwynn, sessionInWestfall], { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } });

    // zoneOrSort not extracted in tests due to CSV loading limitations
    expect(questFixes).toContain('[questKeys.triggerEnd] = {"Light the campfire",{[40]={{56.11,61.64}}}},');
  });

  const kill = (name: string) => ({ type: "monster", text: `0/5 ${name} slain`, finished: false, numRequired: 5 });
  let serverTime = 1_700_000_000;
  const stagedSession = () =>
    makeForeverSession({
      GetServerTime: [apiSample(0, 0, serverTime++)],
      "C_QuestLog.GetQuestObjectives": {
        "96659": [
          apiSample(1, 1, [kill("Defias Thug")]),
          apiSample(2, 2, [kill("Defias Thug"), kill("Kobold Vermin")]),
          apiSample(3, 3, [kill("Defias Thug")]),
          apiSample(4, 4, [kill("Defias Thug")]),
        ],
      },
      UnitGUID: { target: [apiSample(1, 1, "Creature-0-5208-0-7-299-000123"), apiSample(2, 2, "Creature-0-5208-0-7-6-000123")] },
      UnitName: { target: [apiSample(1, 1, { 1: "Defias Thug", n: 1 }), apiSample(2, 2, { 1: "Kobold Vermin", n: 1 })] },
    });
  const extractQuests = (sessions: SessionRecord[]) =>
    extractAll(sessions, { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } }).questFixes;

  it("should count the objectives a quest reveals in stages", () => {
    expect(extractQuests([stagedSession(), stagedSession()])).toContain("[questKeys.objectives] = {{{299},{6}}},");
  });

  it("should only count objectives that at least two sessions saw", () => {
    const fewer = stagedSession();
    fewer.functions["C_QuestLog.GetQuestObjectives"] = { "96659": [apiSample(1, 1, [kill("Defias Thug")])] };

    // One session saw two objectives, two saw one: the count stays 1, so the two matched ids don't fit.
    expect(extractQuests([stagedSession(), fewer, fewer])).not.toContain("questKeys.objectives");
  });

  describe("triggerEnd of monster objectives credited without an NPC", () => {
    const objective = (text: string, finished: boolean) => ({ type: "monster", text, finished, numRequired: 1, numFulfilled: finished ? 1 : 0 });

    function creditSession(text: string, unit?: { guid: string; name: string }) {
      return makeForeverSession({
        "C_QuestLog.GetQuestObjectives": {
          "96659": [apiSample(8, 8, [objective(`0/1 ${text}`, false)]), apiSample(12, 12, [objective(`1/1 ${text}`, true)])],
        },
        "C_Map.GetBestMapForUnit": { player: [apiSample(0, 0, 1436)] },
        "C_Map.GetPlayerMapPosition": { player: [apiSample(12, 12, { x: 0.5611, y: 0.6164 })] },
        ...(unit && {
          UnitGUID: { target: [apiSample(10, 10, unit.guid)] },
          UnitName: { target: [apiSample(10, 10, { 1: unit.name, n: 1 })] },
        }),
      });
    }

    const extract = (sessions: SessionRecord[]) =>
      extractAll(sessions, { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } }).questFixes;

    it("should export only the completion position when the NPC the objective progressed with explains too few completions", () => {
      // One of six characters that completed the objective had a Stromgarde Cavalryman targeted.
      const text = "Pouch of Tomb Dust thrown into the sea behind Stromgarde";
      const sessions = [
        ...Array.from({ length: 5 }, () => creditSession(text)),
        creditSession(text, { guid: "Creature-0-5208-0-7-2738-000123", name: "Stromgarde Cavalryman" }),
      ];
      const fixes = extract(sessions);

      expect(fixes).not.toContain("questKeys.objectives");
      expect(fixes).toContain(`[questKeys.triggerEnd] = {"${text}",{[40]={{56.11,61.64}}}},`);
    });

    it("should export only the completion position when the merge rejects the NPC the objective progressed with", () => {
      // "Tarantula Egg destroyed" while a Greater Tarantula was targeted: the egg is meant, not the spider.
      const fixes = extract([creditSession("Tarantula Egg destroyed", { guid: "Creature-0-5208-0-7-505-000123", name: "Greater Tarantula" })]);

      expect(fixes).not.toContain("questKeys.objectives");
      expect(fixes).toContain('[questKeys.triggerEnd] = {"Tarantula Egg destroyed",{[40]={{56.11,61.64}}}},');
    });

    it("should export the completion position when no session matched the objective to an NPC", () => {
      expect(extract([creditSession("Pouch thrown into the sea")])).toContain(
        '[questKeys.triggerEnd] = {"Pouch thrown into the sea",{[40]={{56.11,61.64}}}},',
      );
    });

    it("should not export it when another session matched every objective of the quest", () => {
      // The first session never targets the Thug, so it alone yields the credit triggerEnd.
      const fixes = extract([
        creditSession("Defias Thug"),
        creditSession("Defias Thug", { guid: "Creature-0-5208-0-7-299-000123", name: "Defias Thug" }),
      ]);

      expect(fixes).toContain("[questKeys.objectives] = {{{299}}},");
      expect(fixes).not.toContain("questKeys.triggerEnd");
    });

    const withKillObjective = (session: SessionRecord, killed: number) => {
      const kill = { type: "monster", text: `${killed}/5 Defias Thug slain`, finished: killed === 5, numRequired: 5 };
      session.functions["C_QuestLog.GetQuestObjectives"] = {
        "96659": [
          apiSample(8, 8, [objective("0/1 Pouch thrown into the sea", false), kill]),
          apiSample(12, 12, [objective("1/1 Pouch thrown into the sea", true), kill]),
        ],
      };
      return session;
    };

    it("should not export it when another objective of the quest stays unmatched", () => {
      const session = withKillObjective(creditSession("Pouch thrown into the sea"), 0);

      expect(extract([session])).not.toContain("questKeys.triggerEnd");
    });

    it("should export it together with the objectives when they cover every other objective", () => {
      const session = withKillObjective(creditSession("Pouch thrown into the sea", { guid: "Creature-0-5208-0-7-299-000123", name: "Defias Thug" }), 0);
      const fixes = extract([session]);

      expect(fixes).toContain("[questKeys.objectives] = {{{299}}},");
      expect(fixes).toContain('[questKeys.triggerEnd] = {"Pouch thrown into the sea",{[40]={{56.11,61.64}}}},');
    });
  });
});

describe("extractAll interfaceVersion filtering", () => {
  it("should include sessions without GetBuildInfo (early Forever beta traces)", () => {
    // Sessions without GetBuildInfo are included because they might be from
    // early Forever beta when PlayerIdentity.lua didn't capture interfaceVersion yet.
    // Any Classic IDs they contain will be filtered by filterBelowMax.
    const sessionWithoutBuildInfo = makeSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
    });

    const { npcFixes } = extractAll([sessionWithoutBuildInfo], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // Session without GetBuildInfo should be INCLUDED
    expect(npcFixes).toContain("function ForeverNpcTraces:Load()");
    expect(npcFixes).toContain("[823] = {");
    expect(npcFixes).toContain('[npcKeys.name] = "Deputy Willem",');
  });

  it("should skip sessions with TBC interfaceVersion (10xxx)", () => {
    const tbcSession = makeTBCSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
    });

    const { npcFixes } = extractAll([tbcSession], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // TBC session should be filtered out
    expect(npcFixes).toContain("function ForeverNpcTraces:Load()");
    expect(npcFixes).toContain("    return {\n    }");
    expect(npcFixes).not.toContain("[823]");
  });

  it("should skip sessions with WotLK interfaceVersion (11xxx)", () => {
    const wotlkSession = makeSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
      GetBuildInfo: { player: [apiSample(0, 0, 11883)] },
    });

    const { npcFixes } = extractAll([wotlkSession], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // WotLK session should be filtered out
    expect(npcFixes).toContain("function ForeverNpcTraces:Load()");
    expect(npcFixes).toContain("    return {\n    }");
    expect(npcFixes).not.toContain("[823]");
  });

  it("should process sessions with Forever interfaceVersion (16xxx)", () => {
    const foreverSession = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
    });

    const { npcFixes } = extractAll([foreverSession], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // Forever session should be processed
    expect(npcFixes).toContain("[823] = {");
    expect(npcFixes).toContain('[npcKeys.name] = "Deputy Willem",');
  });

  it("should process mixed sessions, only including Forever builds", () => {
    const foreverSession = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
    });
    const tbcSession = makeTBCSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-999999")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "TBC NPC", n: 1 })] },
    });

    const { npcFixes } = extractAll([tbcSession, foreverSession], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // Only the Forever session's data should appear (ID 823, not 999999)
    expect(npcFixes).toContain("[823] = {");
    expect(npcFixes).toContain('[npcKeys.name] = "Deputy Willem",');
    expect(npcFixes).not.toContain("[999999]");
    expect(npcFixes).not.toContain("TBC NPC");
  });

  it("should report correct session count for mixed Forever/non-Forever sessions", () => {
    const foreverSession1 = makeForeverSession({ GetLocale: { player: [apiSample(0, 0, "enUS")] } });
    const foreverSession2 = makeForeverSession({ GetLocale: { player: [apiSample(0, 0, "enUS")] } });
    const tbcSession = makeTBCSession({ GetLocale: { player: [apiSample(0, 0, "enUS")] } });

    const { npcFixes } = extractAll([foreverSession1, tbcSession, foreverSession2], {
      sourceFileNames: ["test.lua"],
      now: new Date("2020-01-01T00:00:00.000Z"),
    });

    // Should report 2 sessions, not 3
    expect(npcFixes).toContain("-- Sessions aggregated: 2");
  });
});

describe("extractAll (integration: no-log 'donation' style quest via gossip)", () => {
  it("should export startedBy for a quest that only appears in C_GossipInfo.GetAvailableQuests (no QUEST_DETAIL/ACCEPTED)", () => {
    // This reproduces the case from trace 0e7c86fe11447abb0dd0e22035b434bf.lua:
    // Quest 99196 "A Donation of Wool" offered by NPC 276171 "Oura Stormspinner"
    // via gossip available quests, with no QUEST_DETAIL or QUEST_ACCEPTED event.
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      "C_GossipInfo.GetAvailableQuests": [
        apiSample(2162.777, 2162.779501, [
          {
            questID: 99196,
            title: "A Donation of Wool",
            questLevel: 0,
            isIgnored: false,
            isImportant: false,
            isMeta: false,
            isLegendary: false,
            repeatable: false,
            frequency: 0,
          },
        ]),
      ],
      UnitGUID: {
        questnpc: [apiSample(2162.777, 2162.779501, "Creature-0-5208-0-7-276171-00002DDB54")],
        npc: [apiSample(2162.777, 2162.779501, "Creature-0-5208-0-7-276171-00002DDB54")],
        target: [apiSample(2162.145, 2162.1480881, "Creature-0-5208-0-7-276171-00002DDB54")],
      },
      UnitName: {
        target: [apiSample(2162.145, 2162.1480881, { 1: "Oura Stormspinner", 2: "", n: 2 })],
      },
    });
    session.events.push(traceEvent("GOSSIP_SHOW", 2162.777, 2162.779));

    const { questFixes, npcFixes } = extractAll(inMinGiverSessions(session), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // Quest should have startedBy with the NPC (only creatures array, objects/items omitted)
    expect(questFixes).toContain("[99196] = {");
    expect(questFixes).toContain("[questKeys.startedBy_add] = {{276171}},");

    // NPC should have questStarts with the quest
    expect(npcFixes).toContain("[276171] = {");
    expect(npcFixes).toContain("[npcKeys.questStarts_add] = {99196},");
  });

  it("should export finishedBy and questEnds when QUEST_TURNED_IN is observed (no QUEST_COMPLETE)", () => {
    // Quest completed via QUEST_TURNED_IN (no reward selection frame / QUEST_COMPLETE)
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: {
        questnpc: [apiSample(3, 3, "Creature-0-5208-0-7-276171-00002DDB54")],
        npc: [apiSample(3, 3, "Creature-0-5208-0-7-276171-00002DDB54")],
      },
      UnitName: {
        target: [apiSample(3, 3, { 1: "Oura Stormspinner", 2: "", n: 2 })],
      },
    });

    // Add the QUEST_TURNED_IN event directly to the session events
    const sessionWithTurnIn = {
      ...session,
      events: [
        traceEvent("QUEST_TURNED_IN", 3, 3, 99196),
      ],
    };

    const { questFixes, npcFixes } = extractAll(inMinGiverSessions(sessionWithTurnIn), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    // Quest should have finishedBy with the NPC (only creatures array, objects omitted)
    expect(questFixes).toContain("[99196] = {");
    expect(questFixes).toContain("[questKeys.finishedBy_add] = {{276171}},");

    // NPC should have questEnds with the quest
    expect(npcFixes).toContain("[276171] = {");
    expect(npcFixes).toContain("[npcKeys.questEnds_add] = {99196},");
  });

  it("should export a single spawn per zone for an npc that finishes a quest", () => {
    const guid = "Creature-0-5208-0-7-276171-00002DDB54";
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: {
        questnpc: [apiSample(3, 3, guid), apiSample(10, 10, guid), apiSample(11, 11, guid)],
      },
      UnitName: {
        target: [apiSample(3, 3, { 1: "Oura Stormspinner", 2: "", n: 2 })],
      },
      "C_Map.GetBestMapForUnit": { player: [apiSample(0, 0, 1436)] },
      "C_Map.GetPlayerMapPosition": {
        player: [
          apiSample(3, 3, { x: 0.1, y: 0.1 }),
          apiSample(10, 10, { x: 0.5, y: 0.5 }),
          apiSample(11, 11, { x: 0.5002, y: 0.5 }),
        ],
      },
    });
    session.events.push(traceEvent("QUEST_TURNED_IN", 3, 3, 99196));

    const { npcFixes } = extractAll(inMinGiverSessions(session), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
    });

    expect(npcFixes).toContain("[npcKeys.spawns] = {[40]={{50.01,50}}},");
  });

  function turnInSession(questId: number) {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: {
        questnpc: [apiSample(3, 3, "Creature-0-5208-0-7-276171-00002DDB54")],
        target: [apiSample(3, 3, "Creature-0-5208-0-7-276171-00002DDB54")],
      },
      UnitName: {
        target: [apiSample(3, 3, { 1: "Oura Stormspinner", 2: "", n: 2 })],
      },
    });
    return { ...session, events: [traceEvent("QUEST_TURNED_IN", 3, 3, questId)] };
  }

  it("should only export quest relations for an npc below MAX_IDS", () => {
    const options = { sourceFileNames: ["test.lua"], maxIds: { npc: 0, quest: 0, item: 0, object: 0 } };
    expect(extractAll(inMinGiverSessions(turnInSession(99196)), options).npcFixes).toContain("[npcKeys.name]");

    const { npcFixes } = extractAll(inMinGiverSessions(turnInSession(99196)), { ...options, maxIds: { ...options.maxIds, npc: 300000 } });

    expect(npcFixes).toContain("[npcKeys.questEnds_add] = {99196},");
    expect(npcFixes).not.toContain("[npcKeys.name]");
  });

  it("should export questEnds for an object that finishes a quest", () => {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { questnpc: [apiSample(3, 3, "GameObject-0-5208-0-7-410369-00002DDB54")] },
    });
    const withTurnIn = { ...session, events: [traceEvent("QUEST_TURNED_IN", 3, 3, 78261)] };

    const { questFixes, objectFixes } = extractAll(inMinGiverSessions(withTurnIn), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 0, quest: 0, item: 0, object: 500000 },
    });

    expect(questFixes).toContain("[questKeys.finishedBy_add] = {nil,{410369}},");
    expect(objectFixes).toContain("[410369] = {");
    expect(objectFixes).toContain("[objectKeys.questEnds_add] = {78261},");
  });

  it("should not export relations between a quest and an npc that are both below MAX_IDS", () => {
    const { npcFixes, questFixes } = extractAll([turnInSession(99196)], {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 300000, quest: 100000, item: 0, object: 0 },
    });

    expect(npcFixes).not.toContain("questEnds_add");
    expect(questFixes).not.toContain("[99196]");
  });

  it("should export only relations to new npcs for a quest below MAX_IDS", () => {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: {
        questnpc: [apiSample(3, 3, "Creature-0-5208-0-7-276171-00002DDB54")],
        npc: [apiSample(3, 3, "Creature-0-5208-0-7-100-00002DDB54")],
      },
    });
    const withTurnIn = { ...session, events: [traceEvent("QUEST_TURNED_IN", 3, 3, 940)] };

    const { questFixes, npcFixes } = extractAll(inMinGiverSessions(withTurnIn), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 18199, quest: 9665, item: 0, object: 0 },
    });

    expect(questFixes).toContain("[questKeys.finishedBy_add] = {{276171}},");
    expect(npcFixes).toContain("[276171] = {");
    expect(npcFixes).toContain("[npcKeys.questEnds_add] = {940},");
    expect(npcFixes).not.toContain("[100] = {");
  });

  it("should export only the relation for a quest below MAX_IDS started by a new object", () => {
    const session = makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      UnitGUID: { questnpc: [apiSample(3, 3, "GameObject-0-5208-0-7-673378-00002DDB54")] },
    });
    const withDetail = { ...session, events: [traceEvent("QUEST_ACCEPTED", 3, 3, 940)] };

    const { questFixes, objectFixes } = extractAll(inMinGiverSessions(withDetail), {
      sourceFileNames: ["test.lua"],
      maxIds: { npc: 0, quest: 9665, item: 0, object: 300142 },
    });

    expect(questFixes).toContain("[940] = {");
    expect(questFixes).toContain("[questKeys.startedBy_add] = {nil,{673378}},");
    expect(questFixes).not.toContain("[questKeys.name]");
    expect(objectFixes).toContain("[objectKeys.questStarts_add] = {940},");
  });
});

describe("foldSessions + finalize (incremental extraction)", () => {
  const options = {
    sourceFileNames: ["a.lua", "b.lua"],
    now: new Date("2020-01-01T00:00:00.000Z"),
    maxIds: { npc: 0, quest: 0, item: 0, object: 0 },
  };

  function westfallSession(functions: SessionRecord["functions"]): SessionRecord {
    return makeForeverSession({
      GetLocale: { player: [apiSample(0, 0, "enUS")] },
      "C_Map.GetBestMapForUnit": { player: [apiSample(3, 3, 1436)] },
      "C_Map.GetPlayerMapPosition": { player: [apiSample(3, 3, { x: 0.3001, y: 0.8602 })] },
      ...functions,
    });
  }

  const fileA = [
    westfallSession({
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-823-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "Deputy Willem", n: 1 })] },
    }),
  ];
  const fileB = [
    westfallSession({
      UnitGUID: { target: [apiSample(3, 3, "GameObject-0-5208-0-7-2843-0000399")] },
      UnitName: { target: [apiSample(3, 3, { 1: "Suspicious Chest", n: 1 })] },
      GetLootSlotLink: { "1": [apiSample(3, 3, "|Hitem:750::::::::1::::::::::|h[Tough Wolf Meat]|h[|r")] },
    }),
    makeTBCSession({
      UnitGUID: { npc: [apiSample(3, 3, "Creature-0-5208-0-7-999-000031")] },
      UnitName: { npc: [apiSample(3, 3, { 1: "TBC Only", n: 1 })] },
    }),
  ];

  it("should produce the same corrections when folding files one at a time as extracting all sessions at once", () => {
    const acc = createAccumulator(options.maxIds);
    foldSessions(acc, fileA);
    foldSessions(acc, fileB);

    expect(finalize(acc, options)).toEqual(extractAll([...fileA, ...fileB], options));
  });

  it("should only keep npc and object observations above MAX_IDS, the only ones exported", () => {
    const atLimit = createAccumulator({ npc: 823, object: 2843 });
    const belowLimit = createAccumulator({ npc: 822, object: 2842 });
    for (const acc of [atLimit, belowLimit]) {
      foldSessions(acc, fileA);
      foldSessions(acc, fileB);
    }

    expect(atLimit.observations.all<any>("npcSpawns")).toEqual([]);
    expect(atLimit.observations.all<any>("objectSpawns")).toEqual([]);
    expect(belowLimit.observations.all<any>("npcSpawns").map((obs) => obs.entityId)).toEqual([823]);
    expect(belowLimit.observations.all<any>("objectSpawns").map((obs) => obs.entityId)).toEqual([2843]);
  });

  it("should filter object drops by the item limit, not the object limit", () => {
    const session = westfallSession({
      GetLootSlotLink: { "1": [apiSample(3, 3, "|Hitem:750::::::::1::::::::::|h[Tough Wolf Meat]|h[|r")] },
      GetLootSourceInfo: { "1": [apiSample(3, 3, { 1: "GameObject-0-5208-0-7-2843-0000399", 2: 1, n: 2 })] },
    });
    const kept = createAccumulator({ item: 749, object: 2843 });
    const dropped = createAccumulator({ item: 750, object: 0 });
    foldSessions(kept, [session]);
    foldSessions(dropped, [session]);

    expect(kept.observations.all<any>("objectDrops").map((obs) => [obs.entityId, obs.value.objectID])).toEqual([[750, 2843]]);
    expect(dropped.observations.all<any>("objectDrops")).toEqual([]);
  });

  it("should only count and observe sessions from Forever builds", () => {
    const acc = createAccumulator(options.maxIds);
    foldSessions(acc, fileB);

    expect(acc.sessionCount).toBe(1);
    expect(finalize(acc, options).npcFixes).not.toContain("TBC Only");
  });

  it("should leave the accumulator untouched when an observer throws for a later session", () => {
    const broken = makeForeverSession({});
    broken.functions = new Proxy(broken.functions, {
      get(target, key) {
        if (key === "GetLootSlotLink") throw new Error("corrupt stream");
        return Reflect.get(target, key);
      },
    });
    const acc = createAccumulator();

    expect(() => foldSessions(acc, [...fileA, broken])).toThrow("corrupt stream");
    expect(acc).toEqual(createAccumulator());
  });

  it("should count each unnamed session as a separate objective vote", () => {
    const stormhideSession = (guid: string): SessionRecord => ({
      ...westfallSession({
        "C_QuestLog.GetQuestObjectives": { "33": [{ t: 3, tp: 3, v: [{ type: "monster", text: "0/7 Stormhide slain" }] }] },
        UnitGUID: { target: [{ t: 3, tp: 3, v: guid }] },
        UnitName: { target: [{ t: 3, tp: 3, v: { 1: "Stormhide", n: 1 } }] },
      }),
      name: undefined,
    });

    const { questFixes } = extractAll(
      [
        stormhideSession("Creature-0-5208-0-7-100-000031"),
        stormhideSession("Creature-0-5208-0-7-200-000031"),
        stormhideSession("Creature-0-5208-0-7-200-000032"),
      ],
      options,
    );

    expect(questFixes).toContain("[questKeys.objectives] = {{{200}}},");
  });

  it("should not export objectives when fewer objectives were matched than the API reports", () => {
    const session = westfallSession({
      "C_QuestLog.GetQuestObjectives": {
        "33": [{ t: 3, tp: 3, v: [{ type: "monster", text: "0/7 Stormhide slain" }, { type: "item", text: "Empty Vial: 0/5" }] }],
      },
      UnitGUID: { target: [{ t: 3, tp: 3, v: "Creature-0-5208-0-7-200-000031" }] },
      UnitName: { target: [{ t: 3, tp: 3, v: { 1: "Stormhide", n: 1 } }] },
    });

    const { questFixes } = extractAll([session], options);

    expect(questFixes).not.toContain("[questKeys.objectives]");
  });
});

describe("extractAll (quest-giver correlation)", () => {
  const relations: Array<{ action: string; gossip: string; questField: string; npcField: string }> = [
    { action: "QUEST_ACCEPTED", gossip: "C_GossipInfo.GetAvailableQuests", questField: "startedBy_add", npcField: "questStarts_add" },
    { action: "QUEST_TURNED_IN", gossip: "C_GossipInfo.GetActiveQuests", questField: "finishedBy_add", npcField: "questEnds_add" },
  ];

  it.each(relations)("should export only the preferred giver on both sides of $questField", ({ action, questField, npcField }) => {
    const session = makeSession({
      UnitGUID: {
        questnpc: [apiSample(3, 3.002, creatureGuid(276171))],
        npc: [apiSample(3, 3.002, creatureGuid(276172))],
      },
    });
    session.events.push(traceEvent(action, 3, 3.001, 99196));

    const output = extractAll(inMinGiverSessions(session), { sourceFileNames: [], now: new Date(0) });
    expect(output.questFixes).toContain(`[questKeys.${questField}] = {{276171}}`);
    expect(output.npcFixes).toContain(`[npcKeys.${npcField}] = {99196}`);
    expect(output.questFixes).not.toContain("276172");
    expect(output.npcFixes).not.toContain("276172");
  });

  it.each(relations)("should export a replayed gossip list for both NPCs on $questField", ({ gossip, questField, npcField }) => {
    const session = makeSession({
      UnitGUID: {
        npc: [
          apiSample(3, 3.002, creatureGuid(276171)),
          apiSample(3, 3.012, creatureGuid(276172)),
        ],
      },
      [gossip]: [apiSample(3, 3.002, [{ questID: 99196 }])],
    });
    session.events.push(
      traceEvent("GOSSIP_SHOW", 3, 3.001),
      traceEvent("GOSSIP_SHOW", 3, 3.011),
    );

    const output = extractAll(inMinGiverSessions(session), { sourceFileNames: [], now: new Date(0) });
    expect(output.questFixes).toContain(`[questKeys.${questField}] = {{276171,276172}}`);
    expect(output.npcFixes).toMatch(new RegExp(`\\[276171\\] = \\{[^}]*\\[npcKeys\\.${npcField}\\] = \\{99196\\}`));
    expect(output.npcFixes).toMatch(new RegExp(`\\[276172\\] = \\{[^}]*\\[npcKeys\\.${npcField}\\] = \\{99196\\}`));
  });
});

describe("addStagedSessions provenance", () => {
  function staged(identity: Pick<StagedSession, "sessionKey" | "contributorId">): StagedSession {
    return {
      ...identity,
      sessionTime: 100,
      scalars: [],
      observations: [["npcLevel", [{ entityId: 1, value: 5, confidence: "high", provenance: { session: "s", t: 0 } }]]],
    };
  }

  it("should tag observations with the stable session key and the contributor", () => {
    const acc = createAccumulator();
    addStagedSessions(acc, [staged({ sessionKey: "abc", contributorId: "c1" })]);

    expect(acc.observations.all("npcLevel")[0].provenance).toMatchObject({ sessionKey: "abc", contributorId: "c1", sessionTime: 100 });
  });

  it("should fall back to a per-run key when the session has no stable key", () => {
    const acc = createAccumulator();
    addStagedSessions(acc, [staged({}), staged({})]);

    expect(acc.observations.all("npcLevel").map((obs) => obs.provenance.sessionKey)).toEqual(["#1", "#2"]);
  });
});

describe("faction-dependent quest values", () => {
  const WRIT = 94212;

  /** One session of a character of `faction` that turned in the writ at `finisher` and gained `reputation`. */
  function turnIn(sessionKey: string, faction: "A" | "H", finisher: number, reputation: number, quest = WRIT): StagedSession {
    const provenance = { session: sessionKey, t: 1 };
    return {
      sessionKey,
      sessionTime: 100,
      scalars: [],
      observations: [
        ["questFactions", [{ entityId: quest, value: faction, confidence: "high", provenance }]],
        ["finishedBy", [{ entityId: quest, value: { creatureId: finisher }, confidence: "high", provenance }]],
        [
          "reputationReward",
          [{ entityId: quest, value: { playerFaction: faction, gains: { [reputation]: 75 }, spillover: {} }, confidence: "high", provenance }],
        ],
      ],
    };
  }

  function run(sessions: StagedSession[], maxQuestId = 0) {
    const acc = createAccumulator({ npc: 0, quest: maxQuestId, item: 0, object: 0 });
    addStagedSessions(acc, sessions);
    return finalize(acc, { sourceFileNames: ["test.lua"] });
  }

  const sessions = (faction: "A" | "H", finisher: number, reputation: number, quest = WRIT) =>
    Array.from({ length: MIN_GIVER_SESSIONS }, (_, i) => turnIn(`${faction}${quest}-${i}`, faction, finisher, reputation, quest));

  it("should export values that differ between Alliance and Horde as Dynamic Corrections of each faction", () => {
    const bundle = run([...sessions("A", 256390, 2566), ...sessions("H", 256386, 2587)]);

    expect(bundle.questDynamicFixes).toContain("function ForeverQuestDynamicTraces:LoadDynamic()");
    expect(bundle.questDynamicFixes).toContain(
      ["    local questFixesHorde = {", `        [${WRIT}] = {`, "            [questKeys.finishedBy] = {{256386}},", "            [questKeys.reputationReward] = {{2587,75}},"].join("\n"),
    );
    expect(bundle.questDynamicFixes).toContain(
      ["    local questFixesAlliance = {", `        [${WRIT}] = {`, "            [questKeys.finishedBy] = {{256390}},", "            [questKeys.reputationReward] = {{2566,75}},"].join("\n"),
    );
    expect(bundle.questFixes).not.toContain(`[${WRIT}] = {`);
  });

  it("should export nothing of an ignored NPC that ends the quest for one faction", () => {
    const bundle = run([...sessions("A", 6110000, 2566), ...sessions("H", 256386, 2587)]);

    for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("6110000");
    expect(bundle.npcFixes).toContain("[256386] = {");
  });

  it("should still split the finishers by faction when the Alliance's is ignored", () => {
    const bundle = run([...sessions("A", 6110000, 2566), ...sessions("H", 256386, 2566)]);

    for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("6110000");
    expect(bundle.questFixes).not.toContain("256386");
    expect(bundle.questDynamicFixes).toContain(["    local questFixesHorde = {", `        [${WRIT}] = {`, "            [questKeys.finishedBy] = {{256386}},"].join("\n"));
    expect(bundle.questDynamicFixes).toContain(["    local questFixesAlliance = {", "    }"].join("\n"));
  });

  it("should split the finishers by faction when only those exported without the ignored one differ", () => {
    // The ignored NPC is each faction's strongest finisher: next to its 2,000 sessions, 5 are below MIN_GIVER_SHARE
    const many = (faction: "A" | "H", finisher: number, count: number) =>
      Array.from({ length: count }, (_, i) => turnIn(`${faction}${finisher}-${i}`, faction, finisher, 2566));
    const bundle = run([
      ...many("A", 6110000, 2000),
      ...many("A", 256390, MIN_GIVER_SESSIONS),
      ...many("H", 6110000, 2000),
      ...many("H", 256386, MIN_GIVER_SESSIONS),
    ]);

    for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("6110000");
    expect(bundle.questFixes).not.toContain("finishedBy");
    expect(bundle.questDynamicFixes).toContain(["    local questFixesHorde = {", `        [${WRIT}] = {`, "            [questKeys.finishedBy] = {{256386}},"].join("\n"));
    expect(bundle.questDynamicFixes).toContain(["    local questFixesAlliance = {", `        [${WRIT}] = {`, "            [questKeys.finishedBy] = {{256390}},"].join("\n"));
  });

  it("should still split the starters by faction when the Alliance's is ignored", () => {
    const starterSessions = (faction: "A" | "H", starter: number): StagedSession[] =>
      Array.from({ length: MIN_GIVER_SESSIONS }, (_, i) => {
        const provenance = { session: `${faction}-start-${i}`, t: 1 };
        return {
          sessionKey: `${faction}-start-${i}`,
          sessionTime: 100,
          scalars: [],
          observations: [
            ["questFactions", [{ entityId: WRIT, value: faction, confidence: "high", provenance }]],
            ["startedBy", [{ entityId: WRIT, value: { creatureId: starter }, confidence: "high", provenance }]],
          ],
        } satisfies StagedSession;
      });
    const bundle = run([...starterSessions("A", 6110000), ...starterSessions("H", 256386)]);

    for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("6110000");
    expect(bundle.questFixes).not.toContain("256386");
    expect(bundle.questDynamicFixes).toContain(["    local questFixesHorde = {", `        [${WRIT}] = {`, "            [questKeys.startedBy] = {{256386}},"].join("\n"));
  });

  describe("finishers that are ignored", () => {
    const finisherSessions = (finisher: { creatureId?: number; objectId?: number }, count: number, prefix: string): StagedSession[] =>
      Array.from({ length: count }, (_, i) => {
        const provenance = { session: `${prefix}-${i}`, t: 1 };
        return {
          sessionKey: `${prefix}-${i}`,
          sessionTime: 100,
          scalars: [],
          observations: [
            ["finishedBy", [{ entityId: WRIT, value: finisher, confidence: "high", provenance }]],
            ["turnInPoi", [{ entityId: WRIT, value: { zoneID: 12, x: 43.79, y: 65.9 }, confidence: "high", provenance }]],
          ],
        } satisfies StagedSession;
      });

    it("should export nothing for a quest whose only finisher is an ignored NPC", () => {
      const bundle = run(finisherSessions({ creatureId: 6110000 }, MIN_GIVER_SESSIONS, "npc"));

      for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("6110000");
    });

    it("should export nothing for a quest whose only finisher is an ignored object", () => {
      const bundle = run(finisherSessions({ objectId: 7983211 }, MIN_GIVER_SESSIONS, "object"));

      for (const output of Object.values(bundle)) expect(JSON.stringify(output)).not.toContain("7983211");
    });

    it("should export a finisher the ignored one's many sessions would have left out", () => {
      // 5 of 2,000 sessions is below MIN_GIVER_SHARE of the strongest giver, which the ignored one would be
      const bundle = run([...finisherSessions({ creatureId: 6110000 }, 2000, "ignored"), ...finisherSessions({ creatureId: 256386 }, MIN_GIVER_SESSIONS, "real")]);

      expect(bundle.questFixes).toContain("[questKeys.finishedBy_add] = {{256386}},");
    });
  });

  describe("turn-in points of a quest with an ignored finisher", () => {
    const poiSession = (sessionKey: string, finisher: number): StagedSession => {
      const provenance = { session: sessionKey, t: 1 };
      return {
        sessionKey,
        sessionTime: 100,
        scalars: [],
        observations: [
          ["finishedBy", [{ entityId: WRIT, value: { creatureId: finisher }, confidence: "high", provenance }]],
          ["turnInPoi", [{ entityId: WRIT, value: { zoneID: 12, x: 43.79, y: 65.9 }, confidence: "high", provenance }]],
        ],
      };
    };
    const poiSessions = (finisher: number) => Array.from({ length: MIN_GIVER_SESSIONS }, (_, i) => poiSession(`poi${finisher}-${i}`, finisher));

    it("should place the turn-in point at the single finisher", () => {
      expect(run(poiSessions(256386)).npcFixes).toContain("[npcKeys.spawns] = {[12]={{43.79,65.9}}}");
    });

    it("should not place it at the finisher left once the ignored one is removed, as there were two", () => {
      const bundle = run([...poiSessions(6110000), ...poiSessions(256386)]);

      expect(bundle.npcFixes).not.toContain("npcKeys.spawns");
      expect(bundle.npcFixes).toContain("[256386] = {");
    });
  });

  it("should name the quests of the Dynamic Corrections in a comment", () => {
    const provenance = { session: "named", t: 1 };
    const named: StagedSession = {
      sessionKey: "named",
      sessionTime: 100,
      scalars: [["questName", [{ entityId: WRIT, value: "Craftsman's Writ", confidence: "high", provenance }]]],
      observations: [],
    };
    const bundle = run([...sessions("A", 256390, 2566), ...sessions("H", 256386, 2587), named]);

    expect(bundle.questDynamicFixes).toContain(`[${WRIT}] = { -- Craftsman's Writ\n`);
  });

  it("should keep both finishers' quest relations on the NPCs", () => {
    const { npcFixes } = run([...sessions("A", 256390, 2566), ...sessions("H", 256386, 2587)]);

    expect(npcFixes).toContain(`[256390] = {\n            [npcKeys.questEnds_add] = {${WRIT}},`);
    expect(npcFixes).toContain(`[256386] = {\n            [npcKeys.questEnds_add] = {${WRIT}},`);
  });

  it("should keep the quest relation of a finisher only its own faction's turn-ins accept", () => {
    // Too few of all turn-ins for the Horde finisher to pass the giver share of both factions together.
    const alliance = Array.from({ length: 1100 }, (_, i) => turnIn(`A-${i}`, "A", 256390, 2566));
    const { npcFixes } = run([...alliance, ...sessions("H", 256386, 2587)]);

    expect(npcFixes).toContain(`[256386] = {\n            [npcKeys.questEnds_add] = {${WRIT}},`);
  });

  it("should keep values both factions agree on in the static corrections", () => {
    const bundle = run([...sessions("A", 256390, 2566), ...sessions("H", 256390, 2566)]);

    expect(bundle.questFixes).toContain("[questKeys.finishedBy_add] = {{256390}},");
    expect(bundle.questFixes).toContain("[questKeys.reputationReward] = {{2566,75}},");
    expect(bundle.questDynamicFixes).not.toContain(`[${WRIT}] = {`);
  });

  it("should keep the fields both factions agree on in the static corrections of a split quest", () => {
    const bundle = run([...sessions("A", 256390, 2566), ...sessions("H", 256390, 2587)]);

    expect(bundle.questFixes).toContain("[questKeys.finishedBy_add] = {{256390}},");
    expect(bundle.questDynamicFixes).toContain("[questKeys.reputationReward] = {{2587,75}},");
    expect(bundle.questDynamicFixes).not.toContain("questKeys.finishedBy");
  });

  it("should not export Dynamic Corrections of quests known from Classic", () => {
    const bundle = run([...sessions("A", 256390, 2566, 1393), ...sessions("H", 256386, 2587, 1393)], 90000);

    expect(bundle.questDynamicFixes).not.toContain("[1393] = {");
  });
});

describe("kill credit objectives", () => {
  const QUEST = 93429;

  /** A session whose "Lost One slain" objective progressed with NPC `id`. */
  function progressed(key: string, id: number, name: string): StagedSession {
    const provenance = { session: key, t: 1 };
    const match = { kind: "monster", name, text: "0/10 Lost One slain", id, index: 0, progress: true };
    return {
      sessionKey: key,
      contributorId: key,
      sessionTime: 100,
      scalars: [["objectiveCount", [{ entityId: QUEST, value: 1, confidence: "high", provenance }]]],
      observations: [["objectives", [{ entityId: QUEST, value: [match], confidence: "low", provenance }]]],
    };
  }

  function run() {
    const sessions = [
      ...Array.from({ length: 8 }, (_, i) => progressed(`h${i}`, 759, "Lost One Hunter")),
      ...Array.from({ length: 6 }, (_, i) => progressed(`m${i}`, 760, "Lost One Muckdweller")),
      progressed("f0", 757, "Lost One Fisherman"),
    ];
    const acc = createAccumulator({ npc: 0, quest: 0, item: 0, object: 0 });
    addStagedSessions(acc, sessions);
    return finalize(acc, { sourceFileNames: ["test.lua"] });
  }

  it("should export an objective that progressed with several NPCs as a kill credit", () => {
    expect(run().questFixes).toContain("[questKeys.objectives] = {nil,nil,nil,nil,{{{759,760},759,nil,Questie.ICON_TYPE_SLAY}}},");
  });

  it("should list each kill credit's NPCs, also those left out, for review", () => {
    expect(JSON.parse(run().killCreditReview)).toEqual([
      {
        questId: QUEST,
        index: 0,
        text: "Lost One slain",
        kept: [
          { id: 759, name: "Lost One Hunter", contributors: 8 },
          { id: 760, name: "Lost One Muckdweller", contributors: 6 },
        ],
        dropped: [{ id: 757, name: "Lost One Fisherman", contributors: 1 }],
      },
    ]);
  });
});
