import { describe, expect, it } from "vitest";
import type { Observation } from "./observation";
import {
  addToScalarSummary,
  aggregateField,
  aggregateAgreedScalarSummary,
  aggregateNewestNameScalarSummary,
  aggregateNewestScalarSummary,
  aggregateScalarSummary,
  type ScalarSummary,
} from "./aggregate";

function obs<T>(entityId: number, value: T, confidence: Observation<T>["confidence"], t: number): Observation<T> {
  return { entityId, value, confidence, provenance: { session: "s", t } };
}

describe("aggregateField", () => {
  it("should return one Fact per distinct entityId", () => {
    const facts = aggregateField([obs(1, "a", "high", 0), obs(2, "b", "high", 0)]);
    expect([...facts.keys()].sort()).toEqual([1, 2]);
  });

  it("should pick the highest-confidence value when observations disagree", () => {
    const facts = aggregateField([obs(1, "low-value", "low", 0), obs(1, "high-value", "high", 1)]);
    expect(facts.get(1)).toMatchObject({ value: "high-value", confidence: "high", alternativeCount: 1 });
  });

  it("should break ties by most-frequently-observed value at equal confidence", () => {
    const facts = aggregateField([
      obs(1, "rare", "high", 0),
      obs(1, "common", "high", 1),
      obs(1, "common", "high", 2),
    ]);
    expect(facts.get(1)).toMatchObject({ value: "common", confidence: "high", observationCount: 3, alternativeCount: 1 });
  });

  it("should break remaining ties by most-recent observation", () => {
    const facts = aggregateField([obs(1, "older", "high", 0), obs(1, "newer", "high", 10)]);
    expect(facts.get(1)?.value).toBe("newer");
  });

  it("should report observationCount and confidence even with a single observation", () => {
    const facts = aggregateField([obs(1, "only", "medium", 5)]);
    expect(facts.get(1)).toMatchObject({ value: "only", confidence: "medium", observationCount: 1, alternativeCount: 0 });
  });

  it("should use a custom merge function when provided, bypassing scalar tie-break", () => {
    const facts = aggregateField(
      [obs(1, 10, "low", 0), obs(1, 20, "low", 1)],
      (observationsForEntity) => observationsForEntity.reduce((sum, o) => sum + o.value, 0),
    );
    expect(facts.get(1)).toMatchObject({ value: 30, confidence: "low", observationCount: 2, alternativeCount: 0 });
  });
});

describe("scalar summary", () => {
  it("should produce the same Facts when observations are added in batches as aggregateField does at once", () => {
    const batchA = [obs(1, "common", "medium", 1), obs(2, { x: 1 }, "low", 1), obs(1, "rare", "medium", 2)];
    const batchB = [obs(1, "common", "high", 3), obs(2, { x: 1 }, "low", 4), obs(1, "rare", "medium", 5)];
    const summary: ScalarSummary<unknown> = new Map();

    addToScalarSummary(summary, batchA);
    addToScalarSummary(summary, batchB);

    expect(aggregateScalarSummary(summary)).toEqual(aggregateField<unknown>([...batchA, ...batchB]));
  });

  it("should keep one entry per distinct value instead of every observation", () => {
    const summary: ScalarSummary<string> = new Map();

    addToScalarSummary(summary, [obs(1, "a", "high", 0), obs(1, "a", "high", 1), obs(1, "b", "low", 2)]);

    expect(summary.get(1)?.size).toBe(2);
    expect(aggregateScalarSummary(summary).get(1)).toMatchObject({ value: "a", observationCount: 3, alternativeCount: 1 });
  });
});

function sessionObs<T>(entityId: number, value: T, sessionKey: number, sessionTime: number | null): Observation<T> {
  return { entityId, value, confidence: "high", provenance: { session: `s${sessionKey}`, sessionKey: `k${sessionKey}`, sessionTime, t: 0 } };
}

describe("aggregateNewestScalarSummary", () => {
  it("should pick the value of the newest session over a more frequent older value", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [1, 2, 3].map((key) => sessionObs(1, "Old Name", key, key * 100)));
    addToScalarSummary(summary, [4, 5].map((key) => sessionObs(1, "New Name", key, key * 100)));

    expect(aggregateNewestScalarSummary(summary).get(1)).toMatchObject({ value: "New Name", observationCount: 5, alternativeCount: 1 });
  });

  it("should not let a newest value seen in only one session win", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [1, 2].map((key) => sessionObs(1, "Old Name", key, key * 100)));
    addToScalarSummary(summary, [sessionObs(1, "New Name", 3, 300)]);

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("Old Name");
  });

  it("should count repeated observations within one session as one session", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [1, 2].map((key) => sessionObs(1, "Old Name", key, key * 100)));
    addToScalarSummary(summary, [sessionObs(1, "New Name", 3, 300), sessionObs(1, "New Name", 3, 300)]);

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("Old Name");
  });

  it("should fall back to the default merge when no value has a server time", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [1, 2, 3].map((key) => sessionObs(1, "Frequent", key, null)));
    addToScalarSummary(summary, [4, 5].map((key) => sessionObs(1, "Rare", key, null)));

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("Frequent");
  });

  it("should pick the only value even when it was seen in a single session", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [sessionObs(1, "Only Name", 1, 100)]);

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("Only Name");
  });

  it("should pick the newest value regardless of the order sessions were added in", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [4, 5].map((key) => sessionObs(1, "New Name", key, key * 100)));
    addToScalarSummary(summary, [1, 2, 3].map((key) => sessionObs(1, "Old Name", key, key * 100)));

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("New Name");
  });

  it("should only count sessions with a server time towards the newest value", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [1, 2].map((key) => sessionObs(1, "Old Name", key, key * 100)));
    addToScalarSummary(summary, [sessionObs(1, "New Name", 3, null), sessionObs(1, "New Name", 4, 400)]);

    expect(aggregateNewestScalarSummary(summary).get(1)?.value).toBe("Old Name");
  });
});

describe("aggregateNewestNameScalarSummary", () => {
  /** Sessions per name, in the given order; each session is one time step newer than the one before. */
  function summaryOf(sessions: Array<[string, number]>): ScalarSummary<string> {
    const summary: ScalarSummary<string> = new Map();
    let key = 0;
    for (const [value, count] of sessions) {
      for (let i = 0; i < count; i++) {
        key++;
        addToScalarSummary(summary, [sessionObs(1, value, key, key * 100)]);
      }
    }
    return summary;
  }

  it.each([
    [[["Kanonier von Stormwind", 8], ["Kanonierin von Stormwind", 10]]],
    [[["Kanonierin von Stormwind", 10], ["Kanonier von Stormwind", 8]]],
  ] as Array<[Array<[string, number]>]>)("should pick the shortest of two well supported variants whichever is newest", (sessions) => {
    expect(aggregateNewestNameScalarSummary(summaryOf(sessions)).get(1)).toMatchObject({ value: "Kanonier von Stormwind", alternativeCount: 1 });
  });

  it("should pick the alphabetically first of two variants of equal length", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Magicus", 6], ["Magicum", 6]])).get(1)?.value).toBe("Magicum");
  });

  it("should pick the newest name when a variant has too little support", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Kanonier", 40], ["Kanonierin", 4]])).get(1)?.value).toBe("Kanonierin");
  });

  it("should pick the newest name when a variant has too small a share of the best supported name", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Kanonier", 100], ["Kanonierin", 10]])).get(1)?.value).toBe("Kanonierin");
  });

  it("should pick the newest name when the names are not variants of each other", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Axle Smoothslice", 10], ["Edine Sharphorn", 10]])).get(1)?.value).toBe("Edine Sharphorn");
  });

  it("should treat a name with exactly the minimum sessions and share as a variant", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Kanonier", 20], ["Kanonierin", 5]])).get(1)?.value).toBe("Kanonier");
  });

  it("should treat names exactly 3 edits apart as variants, but not 4", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Wache", 10], ["Wachenab", 10]])).get(1)?.value).toBe("Wache");
    expect(aggregateNewestNameScalarSummary(summaryOf([["Wache", 10], ["Wachenabc", 10]])).get(1)?.value).toBe("Wachenabc");
  });

  it.each([
    [[["Wachenab", 10], ["Wache", 10], ["Wachenabcd", 10]]],
    [[["Wache", 10], ["Wachenabcd", 10], ["Wachenab", 10]]],
  ] as Array<[Array<[string, number]>]>)("should pick the same variant of a chain of variants whichever end of the chain is newest", (sessions) => {
    expect(aggregateNewestNameScalarSummary(summaryOf(sessions)).get(1)?.value).toBe("Wache");
  });

  it("should pick the shortest of three variants", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Kanonierin", 10], ["Kanonier", 10], ["Kanoniere", 10]])).get(1)?.value).toBe("Kanonier");
  });

  it("should prefer the shorter of two well supported names even when a close longer one is a rename", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Wache", 20], ["Wachen", 20]])).get(1)?.value).toBe("Wache");
  });

  it("should leave a single name alone", () => {
    expect(aggregateNewestNameScalarSummary(summaryOf([["Kanonier", 1]])).get(1)).toMatchObject({ value: "Kanonier", alternativeCount: 0 });
  });
});

describe("aggregateAgreedScalarSummary", () => {
  function summaryOf(counts: Record<string, number>): ScalarSummary<string> {
    const summary: ScalarSummary<string> = new Map();
    let key = 0;
    for (const [value, sessions] of Object.entries(counts)) {
      for (let i = 0; i < sessions; i++) {
        key++;
        addToScalarSummary(summary, [sessionObs(1, value, key, key * 100)]);
      }
    }
    return summary;
  }

  it("should pick the value of the most sessions, not the newest", () => {
    const facts = aggregateAgreedScalarSummary(summaryOf({ Tailor: 3, Leatherworker: 1 }));

    expect(facts.get(1)).toMatchObject({ value: "Tailor", observationCount: 4, alternativeCount: 1 });
  });

  it("should leave out a value seen in only one session", () => {
    expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 1 })).has(1)).toBe(false);
  });

  it("should accept a value with exactly twice the sessions of the runner-up", () => {
    expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 4, Leatherworker: 2 })).get(1)?.value).toBe("Tailor");
  });

  it("should leave out a value without a clear lead", () => {
    expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 3, Leatherworker: 2 })).has(1)).toBe(false);
  });

  it("should only count sessions with a server time", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [sessionObs(1, "Tailor", 1, null), sessionObs(1, "Tailor", 2, 200)]);

    expect(aggregateAgreedScalarSummary(summary).has(1)).toBe(false);
  });

  describe("with acceptUncontested", () => {
    const uncontested = { acceptUncontested: true };

    it("should accept a value seen in a single session when nothing else was observed", () => {
      expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 1 }), uncontested).get(1)).toMatchObject({ value: "Tailor", alternativeCount: 0 });
    });

    it("should accept a value seen only in sessions without a server time when nothing else was observed", () => {
      const summary: ScalarSummary<string> = new Map();
      addToScalarSummary(summary, [sessionObs(1, "Tailor", 1, null)]);

      expect(aggregateAgreedScalarSummary(summary, uncontested).get(1)?.value).toBe("Tailor");
    });

    it("should still leave out a single-session value that another value was observed against", () => {
      expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 1, Leatherworker: 1 }), uncontested).has(1)).toBe(false);
    });

    it("should still require a clear lead when several values were observed", () => {
      expect(aggregateAgreedScalarSummary(summaryOf({ Tailor: 3, Leatherworker: 2 }), uncontested).has(1)).toBe(false);
    });
  });
});

describe("aggregateScalarSummary tie-break", () => {
  it("should prefer the value of the newest session over a later time within an older session", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [{ ...sessionObs(1, "Older", 1, 100), provenance: { session: "s1", sessionKey: "k1", sessionTime: 100, t: 3000 } }]);
    addToScalarSummary(summary, [{ ...sessionObs(1, "Newer", 2, 200), provenance: { session: "s2", sessionKey: "k2", sessionTime: 200, t: 10 } }]);

    expect(aggregateScalarSummary(summary).get(1)?.value).toBe("Newer");
  });

  it("should rank a value without a session time below one with a session time", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [{ ...sessionObs(1, "Untimed", 1, null), provenance: { session: "s1", sessionKey: "k1", sessionTime: null, t: 3000 } }]);
    addToScalarSummary(summary, [{ ...sessionObs(1, "Timed", 2, 200), provenance: { session: "s2", sessionKey: "k2", sessionTime: 200, t: 10 } }]);

    expect(aggregateScalarSummary(summary).get(1)?.value).toBe("Timed");
  });

  it("should compare the time within the newest session, not the latest time of any session", () => {
    const summary: ScalarSummary<string> = new Map();
    const at = (value: string, key: number, sessionTime: number, t: number): Observation<string> => ({
      ...sessionObs(1, value, key, sessionTime),
      provenance: { session: `s${key}`, sessionKey: `k${key}`, sessionTime, t },
    });
    addToScalarSummary(summary, [at("A", 1, 100, 3000), at("A", 2, 200, 10)]);
    addToScalarSummary(summary, [at("B", 3, 150, 5), at("B", 4, 200, 50)]);

    expect(aggregateScalarSummary(summary).get(1)?.value).toBe("B");
  });

  it("should still use the time within a session when no session has a server time", () => {
    const summary: ScalarSummary<string> = new Map();
    addToScalarSummary(summary, [{ ...sessionObs(1, "Early", 1, null), provenance: { session: "s1", sessionKey: "k1", sessionTime: null, t: 10 } }]);
    addToScalarSummary(summary, [{ ...sessionObs(1, "Late", 2, null), provenance: { session: "s2", sessionKey: "k2", sessionTime: null, t: 20 } }]);

    expect(aggregateScalarSummary(summary).get(1)?.value).toBe("Late");
  });
});

describe("addToScalarSummary contributors", () => {
  const sighting = (contributorId: string | undefined, sessionKey: string) => ({
    entityId: 1,
    value: [5, 2],
    confidence: "high" as const,
    provenance: { session: sessionKey, sessionKey, contributorId, t: 1 },
  });

  it("should count distinct contributors when asked, a session without one counting as its own", () => {
    const summary = new Map();
    addToScalarSummary(summary, [sighting("c1", "k1"), sighting("c1", "k2"), sighting("c2", "k3"), sighting(undefined, "k4")], true);

    expect(summary.get(1).get("[5,2]").contributorCount).toBe(3);
  });

  it("should not count contributors otherwise", () => {
    const summary = new Map();
    addToScalarSummary(summary, [sighting("c1", "k1")]);

    expect(summary.get(1).get("[5,2]").contributorCount).toBeUndefined();
  });
});
