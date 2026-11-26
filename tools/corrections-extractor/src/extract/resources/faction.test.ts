import { describe, expect, it } from "vitest";
import { factionIdForName } from "./faction";

describe("factionIdForName", () => {
  it("should resolve a faction name case-insensitively", () => {
    expect(factionIdForName("magram clan centaur")).toBe(93);
  });

  it("should return null for an unknown faction", () => {
    expect(factionIdForName("Not A Faction")).toBeNull();
  });
});
