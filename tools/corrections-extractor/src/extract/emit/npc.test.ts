import { describe, expect, it } from "vitest";
import type { Fact } from "../aggregate";
import { emitNpcRecords } from "./npc";

function fact<T>(entityId: number, value: T): Fact<T> {
  return { entityId, value, confidence: "high", observationCount: 1, alternativeCount: 0 };
}

describe("emitNpcRecords", () => {
  it("should only set fields that were actually extracted", () => {
    const records = emitNpcRecords({
      name: new Map([[823, fact(823, "Deputy Willem")]]),
      minLevel: new Map([[823, fact(823, 18)]]),
      maxLevel: new Map(),
      spawns: new Map(),
      zoneID: new Map(),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.get(823)).toEqual({ name: "Deputy Willem", minLevel: 18 });
  });

  it("should skip spawns and zoneID of npcs that can be spawned anywhere", () => {
    const records = emitNpcRecords({
      name: new Map([[271929, fact(271929, "Shen'dorei Windwell")]]),
      minLevel: new Map(),
      maxLevel: new Map(),
      spawns: new Map([[271929, fact(271929, { 40: [[30.01, 86.02]] })]]),
      zoneID: new Map([[271929, fact(271929, 40)]]),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.get(271929)).toEqual({ name: "Shen'dorei Windwell" });
  });

  it.each([242498, 254695, 259224, 260105])("should skip spawns and zoneID of profession npc %i placed by players", (id) => {
    const records = emitNpcRecords({
      name: new Map([[id, fact(id, "Profession Npc")]]),
      minLevel: new Map(),
      maxLevel: new Map(),
      spawns: new Map([[id, fact(id, { 40: [[30.01, 86.02]] })]]),
      zoneID: new Map([[id, fact(id, 40)]]),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.get(id)).toEqual({ name: "Profession Npc" });
  });

  it("should include spawns, zoneID and friendlyToFaction when present", () => {
    const records = emitNpcRecords({
      name: new Map([[823, fact(823, "Old Murk-Eye")]]),
      minLevel: new Map(),
      maxLevel: new Map(),
      spawns: new Map([[823, fact(823, { 40: [[30.01, 86.02]] })]]),
      zoneID: new Map([[823, fact(823, 40)]]),
      friendlyToFaction: new Map([[823, fact(823, "AH")]]),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.get(823)).toEqual({
      name: "Old Murk-Eye",
      spawns: { 40: [[30.01, 86.02]] },
      zoneID: 40,
      friendlyToFaction: "AH",
    });
  });

  it("should union entity ids across all fields, including ids only seen in one field", () => {
    const records = emitNpcRecords({
      name: new Map([[1, fact(1, "Only Named")]]),
      minLevel: new Map([[2, fact(2, 5)]]),
      maxLevel: new Map(),
      spawns: new Map(),
      zoneID: new Map(),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect([...records.keys()].sort()).toEqual([1, 2]);
    expect(records.get(1)).toEqual({ name: "Only Named" });
    expect(records.get(2)).toEqual({ minLevel: 5 });
  });

  it("should return an empty map when no facts were observed", () => {
    const records = emitNpcRecords({
      name: new Map(),
      minLevel: new Map(),
      maxLevel: new Map(),
      spawns: new Map(),
      zoneID: new Map(),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.size).toBe(0);
  });

  it("should export nothing of an ignored npc", () => {
    const records = emitNpcRecords({
      name: new Map([[6110000, fact(6110000, "Ignored")]]),
      minLevel: new Map([[6110000, fact(6110000, 1)]]),
      maxLevel: new Map([[6110000, fact(6110000, 1)]]),
      spawns: new Map([[6110000, fact(6110000, { 12: [[43.79, 65.9]] })]]),
      zoneID: new Map([[6110000, fact(6110000, 12)]]),
      friendlyToFaction: new Map(),
      rank: new Map(),
      subName: new Map(),
    });
    expect(records.has(6110000)).toBe(false);
  });
});
