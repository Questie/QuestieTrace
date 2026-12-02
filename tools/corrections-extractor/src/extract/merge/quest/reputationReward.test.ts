import { describe, expect, it } from "vitest";
import type { Observation } from "../../observation";
import type { ReputationTurnInValue } from "../../observers/quest/reputationReward";
import { mergeReputationReward, mergeReputationRewardByFaction } from "./reputationReward";

function vote(
  sessionKey: number,
  playerFaction: "A" | "H",
  gains: Record<number, number>,
  spillover: Record<number, number> = {},
  capped?: number[],
): Observation<ReputationTurnInValue> {
  return {
    entityId: 1,
    value: { playerFaction, gains, spillover, capped },
    confidence: "high",
    provenance: { session: `s${sessionKey}`, sessionKey: `k${sessionKey}`, t: 0 },
  };
}

describe("mergeReputationReward", () => {
  it("should return the reward agreed on by at least two sessions", () => {
    expect(mergeReputationReward([vote(1, "H", { 68: 100 }), vote(2, "H", { 68: 100 })])).toEqual([[68, 100]]);
  });

  it("should return undefined when only one session was observed", () => {
    expect(mergeReputationReward([vote(1, "H", { 68: 100 }), vote(1, "H", { 68: 100 })])).toBeUndefined();
  });

  it("should tolerate a minority of bonus amounts", () => {
    const observations = [1, 2, 3, 4].map((key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(5, "H", { 68: 110 }));
    expect(mergeReputationReward(observations)).toEqual([[68, 100]]);
  });

  it("should ignore bonus amounts up to 10% above the most common amount however many there are", () => {
    const observations = [1, 2, 3].map((key) => vote(key, "A", { 2779: 50 }));
    observations.push(
      vote(4, "A", { 2779: 55 }),
      vote(5, "A", { 2779: 55 }),
      vote(6, "A", { 2779: 51 }),
      vote(7, "A", { 2779: 54 }),
    );
    expect(mergeReputationReward(observations)).toEqual([[2779, 50]]);
  });

  it("should return the base amount when its bonus amount is seen more often", () => {
    const observations = [1, 2, 3, 4, 5].map((key) => vote(key, "H", { 68: 110 }));
    observations.push(vote(6, "H", { 68: 100 }), vote(7, "H", { 68: 100 }));
    expect(mergeReputationReward(observations)).toEqual([[68, 100]]);
  });

  it("should count lower amounts against the base amount next to bonus amounts", () => {
    const observations = [1, 2, 3].map((key) => vote(key, "H", { 68: 50 }));
    observations.push(...[4, 5, 6, 7].map((key) => vote(key, "H", { 68: 55 })), vote(8, "H", { 68: 40 }));
    expect(mergeReputationReward(observations)).toBeUndefined();
  });

  it("should count a session that saw the base amount and a lower one once", () => {
    const observations = [1, 2, 3].map((key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(1, "H", { 68: 50 }));
    expect(mergeReputationReward(observations)).toEqual([[68, 100]]);
  });

  it("should keep the base amount next to a lower one seen in a few of many sessions", () => {
    const observations = Array.from({ length: 50 }, (_, key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(50, "H", { 68: 50 }), vote(51, "H", { 68: 50 }));
    expect(mergeReputationReward(observations)).toEqual([[68, 100]]);
  });

  it("should keep the base amount next to a lower one seen in exactly a fifth of the sessions", () => {
    // Sessions 1 and 2 saw both amounts: 2 of 10 sessions saw 50, 10 of 10 saw 100.
    const observations = Array.from({ length: 10 }, (_, key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(1, "H", { 68: 50 }), vote(2, "H", { 68: 50 }));
    expect(mergeReputationReward(observations)).toEqual([[68, 100]]);
  });

  it("should drop the base amount next to a lower one seen in more than a fifth of the sessions", () => {
    const observations = Array.from({ length: 10 }, (_, key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(1, "H", { 68: 50 }), vote(2, "H", { 68: 50 }), vote(3, "H", { 68: 50 }));
    expect(mergeReputationReward(observations)).toBeUndefined();
  });

  it("should still count a session that only saw a lower amount against the base amount", () => {
    const observations = [1, 2, 3].map((key) => vote(key, "H", { 68: 100 }));
    observations.push(vote(1, "H", { 68: 50 }), vote(4, "H", { 68: 50 }));
    expect(mergeReputationReward(observations)).toBeUndefined();
  });

  it("should ignore bonus amounts of a reputation loss", () => {
    const observations = [1, 2, 3].map((key) => vote(key, "H", { 87: -100 }));
    observations.push(vote(4, "H", { 87: -110 }), vote(5, "H", { 87: -105 }));
    expect(mergeReputationReward(observations)).toEqual([[87, -100]]);
  });

  it("should not count losses more than 10% above the most common loss as bonus", () => {
    expect(
      mergeReputationReward([vote(1, "H", { 87: -100 }), vote(2, "H", { 87: -100 }), vote(3, "H", { 87: -111 })]),
    ).toBeUndefined();
  });

  it("should not count amounts more than 10% above the most common amount as bonus", () => {
    expect(
      mergeReputationReward([vote(1, "H", { 68: 100 }), vote(2, "H", { 68: 100 }), vote(3, "H", { 68: 111 })]),
    ).toBeUndefined();
  });

  it("should keep a reputation gain and loss of the same quest together", () => {
    expect(
      mergeReputationReward([
        vote(1, "H", { 92: -5000, 93: 1000 }),
        vote(2, "H", { 92: -5000, 93: 1000 }),
        vote(3, "A", { 92: -5000, 93: 1000 }),
        vote(4, "A", { 92: -5000, 93: 1000 }),
      ]),
    ).toEqual([
      [93, 1000],
      [92, -5000],
    ]);
  });

  it("should not count turn-ins with a capped faction against its presence", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 92: -5000, 93: 1000 }),
        vote(2, "A", { 92: -5000, 93: 1000 }),
        vote(3, "A", { 93: 1000 }, {}, [92]),
        vote(4, "A", { 93: 1000 }, {}, [92]),
        vote(5, "A", { 93: 1000 }, {}, [92]),
      ]),
    ).toEqual([
      [93, 1000],
      [92, -5000],
    ]);
  });

  it("should not count turn-ins with a capped faction against its spillover presence", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 69: 100 }, { 47: 69 }),
        vote(2, "A", { 69: 100 }, { 47: 69 }),
        vote(3, "A", { 69: 100 }, {}, [47]),
        vote(4, "A", { 69: 100 }, {}, [47]),
        vote(5, "A", { 69: 100 }, {}, [47]),
      ]),
    ).toEqual([
      [47, 25],
      [69, 100],
    ]);
  });

  it("should still drop a faction missing from most turn-ins without being capped", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 92: -5000, 93: 1000 }),
        vote(2, "A", { 92: -5000, 93: 1000 }),
        vote(3, "A", { 93: 1000 }, {}, [92]),
        vote(4, "A", { 93: 1000 }),
        vote(5, "A", { 93: 1000 }),
        vote(6, "A", { 93: 1000 }),
      ]),
    ).toEqual([[93, 1000]]);
  });

  it("should return undefined when amounts disagree too often", () => {
    expect(
      mergeReputationReward([vote(1, "H", { 68: 100 }), vote(2, "H", { 68: 100 }), vote(3, "H", { 68: 50 })]),
    ).toBeUndefined();
  });

  it("should drop a faction when two amounts both reach the session thresholds", () => {
    const observations = [1, 2, 3].flatMap((key) => [vote(key, "H", { 68: 100 }), vote(key, "H", { 68: 150 })]);
    expect(mergeReputationReward(observations)).toBeUndefined();
  });

  it("should drop a faction when two amounts are seen equally often", () => {
    expect(
      mergeReputationReward([vote(1, "H", { 68: 100 }), vote(2, "H", { 68: 100 }), vote(3, "H", { 68: 50 }), vote(4, "H", { 68: 50 })]),
    ).toBeUndefined();
  });

  it("should drop a faction that shows up in less than half of the turn-ins", () => {
    expect(
      mergeReputationReward([
        vote(1, "H", { 68: 100, 87: 5 }),
        vote(2, "H", { 68: 100, 87: 5 }),
        vote(3, "H", { 68: 100 }),
        vote(4, "H", { 68: 100 }),
        vote(5, "H", { 68: 100 }),
      ]),
    ).toEqual([[68, 100]]);
  });

  it("should return undefined when alliance and horde rewards differ", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 2778: 50 }),
        vote(2, "A", { 2778: 50 }),
        vote(3, "H", { 2779: 50 }),
        vote(4, "H", { 2779: 50 }),
      ]),
    ).toBeUndefined();
  });

  it("should return the shared reward when alliance and horde agree", () => {
    expect(
      mergeReputationReward([vote(1, "A", { 59: 75 }), vote(2, "A", { 59: 75 }), vote(3, "H", { 59: 75 }), vote(4, "H", { 59: 75 })]),
    ).toEqual([[59, 75]]);
  });

  it("should add spillover as an unrounded quarter of its decided source reward", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 69: 75 }, { 47: 69, 54: 69 }),
        vote(2, "A", { 69: 75 }, { 47: 69, 54: 69 }),
        vote(3, "A", { 69: 75 }, { 47: 69 }),
      ]),
    ).toEqual([
      [47, 18.75],
      [54, 18.75],
      [69, 75],
    ]);
  });

  it("should keep the sign of negative spillover", () => {
    expect(mergeReputationReward([vote(1, "H", { 87: -150 }, { 21: 87 }), vote(2, "H", { 87: -150 }, { 21: 87 })])).toEqual([
      [21, -37.5],
      [87, -150],
    ]);
  });

  it("should prefer a decided base reward over spillover for the same faction", () => {
    expect(
      mergeReputationReward([
        vote(1, "A", { 69: 100, 47: 25 }),
        vote(2, "A", { 69: 100, 47: 25 }),
        vote(3, "A", { 69: 100 }, { 47: 69 }),
      ]),
    ).toEqual([
      [47, 25],
      [69, 100],
    ]);
  });

  it("should drop spillover seen in only one session", () => {
    expect(mergeReputationReward([vote(1, "A", { 69: 100 }, { 47: 69 }), vote(2, "A", { 69: 100 })])).toEqual([[69, 100]]);
  });

  it("should drop spillover whose source reward was not decided", () => {
    expect(
      mergeReputationReward([vote(1, "A", { 69: 100 }, { 47: 69 }), vote(2, "A", { 69: 50 }, { 47: 69 })]),
    ).toBeUndefined();
  });

  it("should sort rewards by faction id", () => {
    expect(mergeReputationReward([vote(1, "H", { 87: -25, 68: 100 }), vote(2, "H", { 87: -25, 68: 100 })])).toEqual([
      [68, 100],
      [87, -25],
    ]);
  });

  it("should list gains before losses, each sorted by faction id", () => {
    const gains = { 92: -5000, 93: 1000, 94: 500, 95: -500 };
    expect(mergeReputationReward([vote(1, "A", gains), vote(2, "A", gains)])).toEqual([
      [93, 1000],
      [94, 500],
      [92, -5000],
      [95, -500],
    ]);
  });
});

describe("mergeReputationRewardByFaction", () => {
  it("should merge the turn-ins of each player faction on their own", () => {
    expect(
      mergeReputationRewardByFaction([
        vote(1, "A", { 2566: 75 }),
        vote(2, "A", { 2566: 75 }),
        vote(3, "H", { 2587: 75 }),
        vote(4, "H", { 2587: 75 }),
      ]),
    ).toEqual({ alliance: [[2566, 75]], horde: [[2587, 75]] });
  });
});
