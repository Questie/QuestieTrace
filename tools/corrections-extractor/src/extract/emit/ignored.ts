// NPCs and objects nothing is exported for: neither their own record nor where other records name them
// (item drops, quest starters and enders, quest objectives, the kill credit review).

import type { Fact } from "../aggregate";
import { CREATURE_OBJECTIVE_INDEX, KILL_CREDIT_OBJECTIVE_INDEX, OBJECT_OBJECTIVE_INDEX, type QuestObjectivesValue } from "../merge/quest/objectives";

export const IGNORED_NPC_IDS: ReadonlySet<number> = new Set([6110000]);
export const IGNORED_OBJECT_IDS: ReadonlySet<number> = new Set([7983211]);

/** The facts of every entity but the ignored ones. */
export function withoutIgnoredEntities<T>(facts: Map<number, Fact<T>>, ignored: ReadonlySet<number>): Map<number, Fact<T>> {
  return new Map([...facts].filter(([id]) => !ignored.has(id)));
}

/** The facts with the ignored ids taken out of their values; facts left with no id are dropped. */
export function withoutIgnoredIds(facts: Map<number, Fact<number[]>>, ignored: ReadonlySet<number>): Map<number, Fact<number[]>> {
  const out = new Map<number, Fact<number[]>>();
  for (const [id, fact] of facts) {
    const value = fact.value.filter((other) => !ignored.has(other));
    if (value.length > 0) out.set(id, { ...fact, value });
  }
  return out;
}

/** Whether a quest starter or ender observation names an ignored NPC or object. */
export function isIgnoredGiver(giver: { creatureId?: number; objectId?: number }): boolean {
  return (giver.creatureId !== undefined && IGNORED_NPC_IDS.has(giver.creatureId)) || (giver.objectId !== undefined && IGNORED_OBJECT_IDS.has(giver.objectId));
}

/** Quest objectives without the ignored NPCs and objects; a kill credit based on an ignored NPC is dropped. */
export function withoutIgnoredObjectives(objectives: QuestObjectivesValue): QuestObjectivesValue {
  const out: QuestObjectivesValue = { ...objectives };
  const creatures = objectives[CREATURE_OBJECTIVE_INDEX]?.filter((id) => !IGNORED_NPC_IDS.has(id));
  const objects = objectives[OBJECT_OBJECTIVE_INDEX]?.filter((id) => !IGNORED_OBJECT_IDS.has(id));
  const killCredits = objectives[KILL_CREDIT_OBJECTIVE_INDEX]?.filter((credit) => !IGNORED_NPC_IDS.has(credit.baseId)).map((credit) => ({
    ...credit,
    ids: credit.ids.filter((id) => !IGNORED_NPC_IDS.has(id)),
  }));
  delete out[CREATURE_OBJECTIVE_INDEX];
  delete out[OBJECT_OBJECTIVE_INDEX];
  delete out[KILL_CREDIT_OBJECTIVE_INDEX];
  if (creatures?.length) out[CREATURE_OBJECTIVE_INDEX] = creatures;
  if (objects?.length) out[OBJECT_OBJECTIVE_INDEX] = objects;
  if (killCredits?.length) out[KILL_CREDIT_OBJECTIVE_INDEX] = killCredits;
  if (objectives.creatureIcons) {
    out.creatureIcons = Object.fromEntries(Object.entries(objectives.creatureIcons).filter(([id]) => !IGNORED_NPC_IDS.has(Number(id))));
  }
  if (objectives.killCreditReview) {
    out.killCreditReview = objectives.killCreditReview.map((review) => ({
      ...review,
      kept: review.kept.filter(({ id }) => !IGNORED_NPC_IDS.has(id)),
      dropped: review.dropped.filter(({ id }) => !IGNORED_NPC_IDS.has(id)),
    }));
  }
  return out;
}
