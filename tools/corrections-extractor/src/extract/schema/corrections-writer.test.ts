import { describe, expect, it } from "vitest";
import { writeQuestieCorrectionsLua, writeQuestieDynamicCorrectionsLua } from "./corrections-writer";

const header = { sourceFileNames: ["test.lua"], sessionCount: 1, generatedAt: new Date("2020-01-01T00:00:00.000Z") };

describe("writeQuestieCorrectionsLua", () => {
  it("should emit a Load() function returning corrections keyed by npcKeys field lookups", () => {
    const records = new Map([[823, { name: "Deputy Willem" }]]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", records, header);

    expect(lua).toContain("---@class ForeverNpcTraces");
    expect(lua).toContain('local ForeverNpcTraces = QuestieLoader:CreateModule("ForeverNpcTraces")');
    expect(lua).toContain('local QuestieDB = QuestieLoader:ImportModule("QuestieDB")');
    expect(lua).toContain("function ForeverNpcTraces:Load()");
    expect(lua).toContain("    local npcKeys = QuestieDB.npcKeys");
    expect(lua).toContain("[823] = {");
    expect(lua).toContain('[npcKeys.name] = "Deputy Willem",');
    expect(lua).toContain("    }\nend");
  });

  it("should only emit fields actually present on a record, not every schema field", () => {
    const records = new Map([[823, { name: "Deputy Willem", minLevel: 10 }]]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", records, header);

    expect(lua).toContain("[npcKeys.name]");
    expect(lua).toContain("[npcKeys.minLevel] = 10,");
    expect(lua).not.toContain("maxLevel");
  });

  it("should skip entities with no corrected fields entirely", () => {
    const records = new Map([
      [1, {}],
      [2, { name: "Has Data" }],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", records, header);

    expect(lua).not.toContain("[1] = {");
    expect(lua).toContain("[2] = {");
  });

  it("should include the header comment with file/session counts and timestamp", () => {
    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", new Map(), {
      sourceFileNames: ["a.lua", "b.lua"],
      sessionCount: 5,
      generatedAt: new Date("2020-01-01T00:00:00.000Z"),
    });

    expect(lua).toContain("-- Source trace files: 2");
    expect(lua).toContain("-- Sessions aggregated: 5");
    expect(lua).toContain("-- Generated at: 2020-01-01T00:00:00.000Z");
  });

  it("should escape strings and format nil/number/boolean values correctly", () => {
    const records = new Map([[1, { name: 'Say "Hi"', minLevel: 12, flag: true, missing: null }]]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", records, header);

    expect(lua).toContain('[npcKeys.name] = "Say \\"Hi\\"",');
    expect(lua).toContain("[npcKeys.minLevel] = 12,");
    expect(lua).toContain("[npcKeys.flag] = true,");
    expect(lua).toContain("[npcKeys.missing] = nil,");
  });

  it("should escape control characters in strings as Lua escape sequences", () => {
    // WoW API text can embed raw \r\n (gossip option names, some NPC names seen
    // in traces); a raw newline inside the emitted "..." literal would corrupt
    // the generated corrections file.
    const records = new Map([[1, { name: "Telenos \nLeafwhisper" }]]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", records, header);

    expect(lua).toContain('[npcKeys.name] = "Telenos \\nLeafwhisper",');
    // The emitted line must still be a single line - no raw line breaks in strings.
    const nameLine = lua.split("\n").find((l) => l.includes("npcKeys.name"));
    expect(nameLine).toBe('            [npcKeys.name] = "Telenos \\nLeafwhisper",');
  });

  it("should render array and nested object values as Lua table constructors", () => {
    const records = new Map([
      [
        1,
        {
          breadcrumbs: [33, 45],
          startedBy: { creatures: [33], objects: [], items: [45] },
          finishedBy: { creatures: [40], objects: [12] },
          startedByEmpty: { creatures: [], objects: [], items: [] },
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[questKeys.breadcrumbs] = {33,45},");
    // startedBy/finishedBy use positional table format with no spaces, trailing empty arrays omitted
    expect(lua).toContain("[questKeys.startedBy_add] = {{33},nil,{45}},");
    expect(lua).toContain("[questKeys.finishedBy_add] = {{40},{12}},");
    // All empty startedBy becomes nil (all 3 positions empty)
    expect(lua).toContain("[questKeys.startedByEmpty] = nil,");
  });

  it("should handle finishedBy/questEnds with 2-position positional tables (creatures, objects only)", () => {
    const records = new Map([
      [1, { finishedBy: { creatures: [10, 20], objects: [30] } }],
      [2, { questEnds: { creatures: [40], objects: [] } }],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[1] = {");
    expect(lua).toContain("[questKeys.finishedBy_add] = {{10,20},{30}},");
    expect(lua).toContain("[2] = {");
    expect(lua).toContain("[questKeys.questEnds_add] = {{40}},");
  });

  it("should handle npc/object questEnds with 2-position positional tables", () => {
    const npcRecords = new Map([
      [1, { name: "Test NPC", questEnds: { creatures: [10], objects: [20, 30] } }],
      [2, { questEnds: { creatures: [], objects: [50] } }],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", npcRecords, header);

    expect(lua).toContain("[1] = {");
    expect(lua).toContain('[npcKeys.name] = "Test NPC",');
    expect(lua).toContain("[npcKeys.questEnds_add] = {{10},{20,30}},");
    expect(lua).toContain("[2] = {");
    // Empty creatures array becomes nil
    expect(lua).toContain("[npcKeys.questEnds_add] = {nil,{50}},");
  });

  it("should return an empty table body when there are no records", () => {
    const lua = writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", new Map(), header);

    expect(lua).toContain("    return {\n    }\nend");
  });

  it("should correctly render item objectives", () => {
    const records = new Map([
      [
        207,
        {
          objectives: {
            3: [2005, 2006, 2007, 2008],
          },
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[207] = {");
    expect(lua).toContain("[questKeys.objectives] = {nil,nil,{{2005},{2006},{2007},{2008}}},");
  });

  it("should render creature objectives with each ID wrapped", () => {
    const records = new Map([
      [
        207,
        {
          objectives: {
            1: [2005, 2006, 2007, 2008],
          },
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[207] = {");
    expect(lua).toContain("[questKeys.objectives] = {{{2005},{2006},{2007},{2008}}},");
  });

  it("should correctly render object objectives", () => {
    const records = new Map([
      [
        38,
        {
          objectives: {
            2: [729, 730, 731, 732],
          },
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[38] = {");
    expect(lua).toContain("[questKeys.objectives] = {nil,{{729},{730},{731},{732}}},");
  });

  it("should render quest objectives with mixed positions and nil for missing", () => {
    const records = new Map([
      [
        12,
        {
          objectives: {
            1: [504, 95],
            2: [589],
          },
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[12] = {");
    // Trailing nils are dropped per Questie convention (only positions 1 and 2 have data)
    expect(lua).toContain("[questKeys.objectives] = {{{504},{95}},{{589}}},");
  });

  it("should not render objectives without any objective", () => {
    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", new Map([[92646, { objectives: {}, questLevel: 12 }]]), header);

    expect(lua).not.toContain("questKeys.objectives");
    expect(lua).toContain("[questKeys.questLevel] = 12,");
  });

  it("should render the icon of creature objectives that have one", () => {
    const records = new Map([[91697, { objectives: { 1: [256627, 299], creatureIcons: { 256627: "talk" } } }]]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[questKeys.objectives] = {{{256627,nil,Questie.ICON_TYPE_TALK},{299}}},");
  });

  it("should render kill credit objectives at position 5 with their icon", () => {
    const records = new Map([
      [93429, { objectives: { 1: [3], 5: [{ ids: [759, 760], baseId: 759, icon: "slay" }, { ids: [1, 2], baseId: 2, icon: "interact" }] } }],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain(
      "[questKeys.objectives] = {{{3}},nil,nil,nil,{{{759,760},759,nil,Questie.ICON_TYPE_SLAY},{{1,2},2,nil,Questie.ICON_TYPE_INTERACT}}},",
    );
  });

  it("should render a reputation objective as a single {faction, value} pair", () => {
    const records = new Map([[92743, { objectives: { 3: [254392], 4: [93, 3000] } }]]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[questKeys.objectives] = {nil,nil,{{254392}},{93,3000}},");
  });

  it("should render a reputation-only objective with leading nils", () => {
    const records = new Map([[1, { objectives: { 4: [93, 3000] } }]]);

    const lua = writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", records, header);

    expect(lua).toContain("[questKeys.objectives] = {nil,nil,nil,{93,3000}},");
  });

  it("should render item npcDrops and objectDrops with _add suffix", () => {
    const records = new Map([
      [
        123,
        {
          npcDrops: [1001, 1002],
          objectDrops: [2001],
        },
      ],
    ]);

    const lua = writeQuestieCorrectionsLua("ForeverItemTraces", "itemKeys", records, header);

    expect(lua).toContain("[123] = {");
    expect(lua).toContain("[itemKeys.npcDrops_add] = {1001,1002},");
    expect(lua).toContain("[itemKeys.objectDrops_add] = {2001},");
  });
});

describe("required races and classes", () => {
  const render = (requiredRaces: number, requiredClasses: number) =>
    writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", new Map([[1, { requiredRaces, requiredClasses }]]), header);

  it("should declare raceIDs and classIDs in quest modules", () => {
    expect(render(0, 0)).toContain("    local questKeys = QuestieDB.questKeys\n    local raceIDs = QuestieDB.raceKeys\n    local classIDs = QuestieDB.classKeys\n");
  });

  it("should not declare raceIDs and classIDs in other modules", () => {
    expect(writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", new Map([[1, { name: "X" }]]), header)).not.toContain("raceIDs");
  });

  it.each([
    [0, "raceIDs.NONE"],
    [1 + 4 + 8 + 64 + 4294967296, "raceIDs.ALL_ALLIANCE"],
    [2 + 16 + 32 + 128 + 8589934592, "raceIDs.ALL_HORDE"],
    [32, "raceIDs.TAUREN"],
    [4 + 4294967296, "raceIDs.DWARF + raceIDs.SKYBORNE_ALLIANCE"],
    [4294967296 + 8589934592, "raceIDs.SKYBORNE_ALLIANCE + raceIDs.SKYBORNE_HORDE"],
    [16 + 1024, "raceIDs.UNDEAD + 1024"],
  ])("should render race mask %d as %s", (mask, expected) => {
    expect(render(mask, 0)).toContain(`[questKeys.requiredRaces] = ${expected},`);
  });

  it.each([
    [0, "classIDs.NONE"],
    [2, "classIDs.PALADIN"],
    [1 + 128 + 1024, "classIDs.WARRIOR + classIDs.MAGE + classIDs.DRUID"],
    [128 + 4096, "classIDs.MAGE + 4096"],
  ])("should render class mask %d as %s", (mask, expected) => {
    expect(render(0, mask)).toContain(`[questKeys.requiredClasses] = ${expected},`);
  });
});

describe("writeQuestieDynamicCorrectionsLua", () => {
  it("should name each quest in a comment, as manual corrections do", () => {
    const lua = writeQuestieDynamicCorrectionsLua(
      "ForeverQuestDynamicTraces",
      "questKeys",
      { alliance: new Map([[94212, { reputationReward: [[2566, 75]] }]]), horde: new Map([[94212, { reputationReward: [[2587, 75]] }]]) },
      header,
      new Map([[94212, "Craftsman's Writ - Copper Bars\nnot a line"]]),
    );

    expect(lua.match(/\[94212\] = \{ -- Craftsman's Writ - Copper Bars not a line\n/g)).toHaveLength(2);
  });

  it("should emit a LoadDynamic() function returning the corrections of the player's faction, with full field values", () => {
    const lua = writeQuestieDynamicCorrectionsLua(
      "ForeverQuestDynamicTraces",
      "questKeys",
      {
        alliance: new Map([[94212, { reputationReward: [[2566, 75]], finishedBy: { creatures: [256390], objects: [] } }]]),
        horde: new Map([[94212, { reputationReward: [[2587, 75]], finishedBy: { creatures: [256386], objects: [] } }]]),
      },
      header,
    );

    expect(lua).toBe(
      [
        "---@class ForeverQuestDynamicTraces",
        'local ForeverQuestDynamicTraces = QuestieLoader:CreateModule("ForeverQuestDynamicTraces")',
        "",
        "---@type QuestieDB",
        'local QuestieDB = QuestieLoader:ImportModule("QuestieDB")',
        "",
        "-- Generated by QuestieTrace extract (tools/corrections-extractor)",
        "-- Source trace files: 1",
        "-- Sessions aggregated: 1",
        "-- Generated at: 2020-01-01T00:00:00.000Z",
        "-- Dynamic Corrections: the values of the player's faction, where Alliance and Horde differ.",
        "function ForeverQuestDynamicTraces:LoadDynamic()",
        "    local questKeys = QuestieDB.questKeys",
        "    local raceIDs = QuestieDB.raceKeys",
        "    local classIDs = QuestieDB.classKeys",
        "",
        "    local questFixesHorde = {",
        "        [94212] = {",
        "            [questKeys.reputationReward] = {{2587,75}},",
        "            [questKeys.finishedBy] = {{256386}},",
        "        },",
        "    }",
        "",
        "    local questFixesAlliance = {",
        "        [94212] = {",
        "            [questKeys.reputationReward] = {{2566,75}},",
        "            [questKeys.finishedBy] = {{256390}},",
        "        },",
        "    }",
        "",
        '    if UnitFactionGroup("Player") == "Horde" then',
        "        return questFixesHorde",
        "    else",
        "        return questFixesAlliance",
        "    end",
        "end",
      ].join("\n"),
    );
  });
});
