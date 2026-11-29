// Quests whose value differs by the player's faction, e.g. the Craftsman's Writs rewarding
// 2566 for Alliance and 2587 for Horde. One static value cannot hold both, so such a field
// is merged once per faction and exported as a Dynamic Correction (see
// schema/corrections-writer.ts writeQuestieDynamicCorrectionsLua).

import type { Observation } from "../../observation";
import type { Faction } from "../../observers/npc/friendlyToFaction";

export interface FactionValues<R> {
  alliance: R | undefined;
  horde: R | undefined;
}

/** Merges the observations of each player faction on their own; those without a known faction are left out. */
export function mergeByFaction<T, R>(
  observations: Observation<T>[],
  factionOf: (observation: Observation<T>) => Faction | undefined,
  merge: (observations: Observation<T>[]) => R | undefined,
): FactionValues<R> {
  return {
    alliance: merge(observations.filter((observation) => factionOf(observation) === "A")),
    horde: merge(observations.filter((observation) => factionOf(observation) === "H")),
  };
}

/** Whether both factions decided on a value and the values differ, so each needs its own correction. */
export function isFactionSplit<R>(values: FactionValues<R>): boolean {
  return values.alliance !== undefined && values.horde !== undefined && JSON.stringify(values.alliance) !== JSON.stringify(values.horde);
}
