import { describe, expect, it } from "vitest";
import type { Observation } from "../../observation";
import { isFactionSplit, mergeByFaction } from "./factionSplit";

const observation = (value: number, session: string): Observation<number> => ({
  entityId: 1,
  value,
  confidence: "high",
  provenance: { session, sessionKey: session, t: 0 },
});

describe("mergeByFaction", () => {
  const factions: Record<string, "A" | "H"> = { a1: "A", a2: "A", h1: "H" };
  const sum = (observations: Observation<number>[]) =>
    observations.length === 0 ? undefined : observations.reduce((total, obs) => total + obs.value, 0);

  it("should merge the observations of each player faction on their own, leaving out those without a faction", () => {
    const observations = [observation(1, "a1"), observation(2, "a2"), observation(10, "h1"), observation(100, "unknown")];

    expect(mergeByFaction(observations, (obs) => factions[obs.provenance.session], sum)).toEqual({ alliance: 3, horde: 10 });
  });
});

describe("isFactionSplit", () => {
  it("should be a split when both factions decided on different values", () => {
    expect(isFactionSplit({ alliance: [[2566, 75]], horde: [[2587, 75]] })).toBe(true);
  });

  it("should be no split when the factions agree or one of them decided nothing", () => {
    expect(isFactionSplit({ alliance: [[2566, 75]], horde: [[2566, 75]] })).toBe(false);
    expect(isFactionSplit({ alliance: [[2566, 75]], horde: undefined })).toBe(false);
  });
});
