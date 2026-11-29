import { describe, expect, it } from "vitest";
import { itemNameFor } from "./item-names";

describe("itemNameFor", () => {
  it.each([
    ["enUS", 2589, "Linen Cloth"],
    ["deDE", 2589, "Leinenstoff"],
    ["esES", 118, "Poción de curación menor"],
    ["esMX", 118, "Poción de sanación menor"],
    ["frFR", 6948, "Pierre de foyer"],
    ["koKR", 6948, "귀환석"],
    ["ptBR", 6948, "Pedra de Regresso"],
    ["ruRU", 6948, "Камень возвращения"],
    ["zhCN", 6948, "炉石"],
    ["zhTW", 6948, "爐石"],
  ])("should read the %s name of item %i", (locale, id, name) => {
    expect(itemNameFor(locale, id)).toBe(name);
  });

  it("should keep quotes inside quoted names", () => {
    expect(itemNameFor("enUS", 247886)).toBe('Sack of "Picture" Books');
  });

  it("should return undefined for items and locales without a CSV entry", () => {
    expect(itemNameFor("enUS", 999999)).toBeUndefined();
    expect(itemNameFor("xxXX", 2589)).toBeUndefined();
  });
});
