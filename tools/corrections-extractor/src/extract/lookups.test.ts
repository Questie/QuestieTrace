import { describe, expect, it } from "vitest";
import type { SessionRecord } from "../core/types";
import { createLookupAccumulator, finalizeLookups, foldLookupSessions } from "./lookups";

function makeSession(functions: SessionRecord["functions"]): SessionRecord {
  return {
    schemaVersion: 9,
    name: "test-session",
    startedAt: 0,
    startedAtPrecise: 0,
    events: [],
    functions,
    functionsDelta: {},
  };
}

function itemSession(locale: string, link: string, interfaceVersion = 16001, serverTime?: number): SessionRecord {
  return makeSession({
    ...(serverTime === undefined ? {} : { GetServerTime: [{ t: 0, tp: 0, v: serverTime }] }),
    GetBuildInfo: { player: [{ t: 0, tp: 0, v: interfaceVersion }] },
    GetLocale: { player: [{ t: 0, tp: 0, v: locale }] },
    GetLootSlotLink: { 1: [{ t: 1, tp: 1, v: link }] },
  });
}

const ITEM_LINK_DE = "|cffffffff|Hitem:30000::::::::1:::::::|h[Schwert]|h|r";
const ITEM_LINK_FR = "|cffffffff|Hitem:30000::::::::1:::::::|h[Épée]|h|r";

function run(sessions: SessionRecord[]) {
  const acc = createLookupAccumulator();
  foldLookupSessions(acc, sessions);
  return finalizeLookups(acc).lookups;
}

function missingFromCsv(sessions: SessionRecord[]) {
  const acc = createLookupAccumulator();
  foldLookupSessions(acc, sessions);
  return finalizeLookups(acc).itemsMissingFromCsv;
}

describe("finalizeLookups", () => {
  it("should take item names from the ItemSparse CSV of the locale over the trace", () => {
    const bundle = run([itemSession("deDE", "|cffffffff|Hitem:2589::::::::1:::::::|h[Leinenstoff des Bären]|h|r")]);

    expect(bundle.lookupItems.deDE).toContain('[2589] = "Leinenstoff",');
  });

  it("should report items the locale's ItemSparse CSV does not have", () => {
    expect(missingFromCsv([itemSession("deDE", ITEM_LINK_DE)])).toEqual([{ id: 30000, locales: ["deDE"] }]);
  });

  it("should write the item name of the newest sessions", () => {
    const renamed = "|cffffffff|Hitem:30000::::::::1:::::::|h[Neues Schwert]|h|r";
    const bundle = run([
      itemSession("deDE", ITEM_LINK_DE, 16001, 1000),
      itemSession("deDE", ITEM_LINK_DE, 16001, 2000),
      itemSession("deDE", ITEM_LINK_DE, 16001, 3000),
      itemSession("deDE", renamed, 16001, 4000),
      itemSession("deDE", renamed, 16001, 5000),
    ]);

    expect(bundle.lookupItems.deDE).toContain('"Neues Schwert"');
    expect(bundle.lookupItems.deDE).not.toContain('"Schwert"');
  });

  it("should write one item lookup per non-enUS locale", () => {
    const bundle = run([itemSession("deDE", ITEM_LINK_DE), itemSession("frFR", ITEM_LINK_FR)]);

    expect(bundle.lookupItems.deDE).toBe(
      [
        'if GetLocale() ~= "deDE" then',
        "    return",
        "end",
        "",
        "---@type l10n",
        'local l10n = QuestieLoader:ImportModule("l10n")',
        "",
        'l10n.itemLookup["deDE"] = loadstring([[return {',
        '[30000] = "Schwert",',
        "}]])",
        "",
      ].join("\n"),
    );
    expect(bundle.lookupItems.frFR).toContain('[30000] = "Épée",');
  });

  it("should skip enUS and non-Forever sessions", () => {
    const bundle = run([
      itemSession("enUS", ITEM_LINK_DE),
      itemSession("frFR", ITEM_LINK_FR, 11507),
    ]);

    expect(bundle.lookupItems).toEqual({});
  });

  it("should write lookups for IDs known from Classic too", () => {
    const bundle = run([itemSession("deDE", "|cffffffff|Hitem:25::::::::1:::::::|h[Kurzschwert]|h|r")]);

    expect(bundle.lookupItems.deDE).toContain('[25] = "Abgenutztes Kurzschwert",');
  });

  it("should write quest titles together with their objectives text", () => {
    const bundle = run([
      makeSession({
        GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
        GetQuestID: [{ t: 3, tp: 3, v: 90001 }],
        GetTitleText: [{ t: 3, tp: 3, v: "Eine Quest" }],
        GetQuestLogQuestText: { 90001: [{ t: 4, tp: 4, v: { 1: "Beschreibung", 2: "Tötet 5.\n\nKehrt zurück.", n: 2 } }] },
      }),
    ]);

    expect(bundle.lookupQuests.deDE).toContain('l10n.questLookup["deDE"] = loadstring([[return {');
    expect(bundle.lookupQuests.deDE).toContain('[90001] = {"Eine Quest", {"Tötet 5.","","Kehrt zurück."}},');
  });

  it("should write npc names with a nil subname when none was observed", () => {
    const bundle = run([
      makeSession({
        GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
        UnitGUID: { target: [{ t: 3, tp: 3, v: "Creature-0-5208-0-7-30000-000031" }] },
        UnitName: { target: [{ t: 3, tp: 3, v: { 1: "Koboldgezücht", n: 2 } }] },
      }),
    ]);

    expect(bundle.lookupNpcs.deDE).toContain('l10n.npcNameLookup["deDE"] = loadstring([[return {');
    expect(bundle.lookupNpcs.deDE).toContain('[30000] = {"Koboldgezücht",nil},');
  });

  describe("npc name variants", () => {
    const sighting = (name: string, serverTime: number) =>
      makeSession({
        GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
        GetServerTime: [{ t: 0, tp: 0, v: serverTime }],
        GetBuildInfo: { player: [{ t: 0, tp: 0, v: 16001 }] },
        UnitGUID: { target: [{ t: 3, tp: 3, v: "Creature-0-5208-0-7-215-000031" }] },
        UnitName: { target: [{ t: 3, tp: 3, v: { 1: name, n: 2 } }] },
      });
    const sightings = (name: string, count: number, firstTime: number) => Array.from({ length: count }, (_, i) => sighting(name, firstTime + i));

    it.each([
      ["female", [...sightings("Nachtläufer der Defias", 6, 1000), ...sightings("Nachtläuferin der Defias", 6, 2000)]],
      ["male", [...sightings("Nachtläuferin der Defias", 6, 1000), ...sightings("Nachtläufer der Defias", 6, 2000)]],
    ] as const)("should write the shorter variant of a name whose %s form is the newest", (_, sessions) => {
      expect(run([...sessions]).lookupNpcs.deDE).toContain('[215] = {"Nachtläufer der Defias",nil},');
    });

    it("should still write the newest name of a renamed npc", () => {
      const bundle = run([...sightings("Axle Smoothslice", 6, 1000), ...sightings("Edine Sharphorn", 6, 2000)]);

      expect(bundle.lookupNpcs.deDE).toContain('[215] = {"Edine Sharphorn",nil},');
    });
  });

  describe("npc subnames", () => {
    const sighting = (subName: string, serverTime: number) =>
      makeSession({
        GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
        GetServerTime: [{ t: 0, tp: 0, v: serverTime }],
        GetBuildInfo: { player: [{ t: 0, tp: 0, v: 16001 }] },
        UnitGUID: { target: [{ t: 3, tp: 3, v: "Creature-0-5208-0-7-30000-000031" }] },
        UnitName: { target: [{ t: 3, tp: 3, v: { 1: "Grimm", n: 2 } }] },
        UnitSubName: { mouseover: [{ t: 4, tp: 4.1, v: subName }] },
        UnitSubNameGUID: { mouseover: [{ t: 4, tp: 4.1, v: "Creature-0-5208-0-7-30000-000031" }] },
      });

    it("should write npc names with their subname seen in two sessions", () => {
      const bundle = run([sighting("Waffenhändler", 1000), sighting("Waffenhändler", 2000)]);

      expect(bundle.lookupNpcs.deDE).toContain('[30000] = {"Grimm","Waffenhändler"},');
    });

    it("should write a nil subname for one that was seen in only one session", () => {
      const bundle = run([sighting("Waffenhändler", 1000)]);

      expect(bundle.lookupNpcs.deDE).toContain('[30000] = {"Grimm",nil},');
    });

    it("should write the subname most sessions agree on, not the newest", () => {
      const bundle = run([sighting("Waffenhändler", 1000), sighting("Waffenhändler", 2000), sighting("Schneider", 3000)]);

      expect(bundle.lookupNpcs.deDE).toContain('[30000] = {"Grimm","Waffenhändler"},');
    });
  });

  describe("object names", () => {
    const sighting = (name: string, serverTime: number) =>
      makeSession({
        GetServerTime: [{ t: 0, tp: 0, v: serverTime }],
        GetBuildInfo: { player: [{ t: 0, tp: 0, v: 16001 }] },
        GetLocale: { player: [{ t: 0, tp: 0, v: "deDE" }] },
        UnitGUID: { target: [{ t: 3, tp: 3, v: "GameObject-0-5208-0-7-2843-0000399" }] },
        UnitName: { target: [{ t: 3, tp: 3, v: { 1: name, n: 1 } }] },
      });

    it("should write the object name most sessions agree on, not the newest", () => {
      const bundle = run([sighting("Verdächtige Truhe", 1000), sighting("Verdächtige Truhe", 2000), sighting("Stuhl", 3000)]);

      expect(bundle.lookupObjects.deDE).toContain('[2843] = "Verdächtige Truhe",');
    });

    it("should write an object name seen in only one session when no other name was seen", () => {
      expect(run([sighting("Verdächtige Truhe", 1000)]).lookupObjects.deDE).toContain('[2843] = "Verdächtige Truhe",');
    });

    it("should not write an object name when two names were seen in one session each", () => {
      expect(run([sighting("Verdächtige Truhe", 1000), sighting("Stuhl", 2000)]).lookupObjects).toEqual({});
    });
  });

  it("should leave the accumulator untouched when an observer throws for a later session", () => {
    const broken = itemSession("frFR", ITEM_LINK_FR);
    broken.functions = new Proxy(broken.functions, {
      get(target, key) {
        if (key === "GetLootSlotLink") throw new Error("corrupt stream");
        return Reflect.get(target, key);
      },
    });
    const acc = createLookupAccumulator();

    expect(() => foldLookupSessions(acc, [itemSession("deDE", ITEM_LINK_DE), broken])).toThrow("corrupt stream");
    expect(acc).toEqual(createLookupAccumulator());
  });
});
