// questKeys.reputationReward - Questie field 26. Observed in observers/quest/reputationReward.ts.
//
// Gains are changed by things the trace cannot see in full, so observations are
// merged strictly:
// - Spillover (25% of another faction's gain) is printed rounded either way by the
//   game, so it is not merged by amount. A spillover faction is kept
//   when it passes the presence and session checks below and spills over from the
//   same decided reward in at least MIN_AMOUNT_SHARE of its turn-ins; its amount is
//   that reward / 4, unrounded. A quest that really rewards about a quarter of
//   another reward is treated as spillover too, so its amount may be off by under 1.
// - A faction is kept when it shows up in at least half of the quest's turn-ins with
//   reputation where it was not capped (at a reputation limit, see the observer), and
//   one amount, seen in at least MIN_SESSIONS sessions, covers at least
//   MIN_AMOUNT_SHARE of the sessions not counted as bonuses (each session once), and no other
//   such amount is seen in MIN_SESSIONS sessions and more than the rest of them. Amounts of the same sign
//   and up to MAX_BONUS_FACTOR times its size are rested/event bonuses, so a gain or
//   loss of that size is never counted against it. Lower amounts still count against it.
// - Some quests reward different factions per player faction, which the static
//   corrections cannot express, so a quest is dropped when both Alliance and Horde
//   turned it in and their results differ, including when one side has too little
//   data to decide. When both sides decided, mergeReputationRewardByFaction gives
//   their rewards for the Dynamic Corrections (see factionSplit.ts).

import type { Observation } from "../../observation";
import type { FactionValues } from "./factionSplit";
import { SPILLOVER_RATIO, type ReputationTurnInValue } from "../../observers/quest/reputationReward";

export type QuestReputationRewardValue = Array<[number, number]>;

const MIN_SESSIONS = 2;
const MIN_AMOUNT_SHARE = 0.8;
const MIN_PRESENCE_SHARE = 0.5;
const MAX_BONUS_FACTOR = 1.1;

/** Whether an amount is the base amount raised by a bonus, which never lowers a gain or a loss. */
function isBonus(amount: number, base: number): boolean {
  if (Math.sign(amount) !== Math.sign(base)) return false;
  return Math.abs(amount) > Math.abs(base) && Math.abs(amount) <= Math.abs(base) * MAX_BONUS_FACTOR;
}

function spilloverAmount(amount: number): number {
  return amount / SPILLOVER_RATIO;
}

/** Turn-ins that could show a faction's change: those where it was not at a reputation limit. */
function uncappedTurnIns(observations: Observation<ReputationTurnInValue>[], factionID: number): number {
  return observations.filter((obs) => !obs.value.capped?.includes(factionID)).length;
}

function mergeForPlayerFaction(observations: Observation<ReputationTurnInValue>[]): QuestReputationRewardValue | undefined {
  if (observations.length === 0) return undefined;
  const sessionsByFaction = new Map<number, Map<number, Set<number | string>>>();
  const turnInsByFaction = new Map<number, number>();
  for (const obs of observations) {
    const session = obs.provenance.sessionKey ?? obs.provenance.session;
    for (const [key, amount] of Object.entries(obs.value.gains)) {
      const factionID = Number(key);
      turnInsByFaction.set(factionID, (turnInsByFaction.get(factionID) ?? 0) + 1);
      const amounts = sessionsByFaction.get(factionID) ?? new Map<number, Set<number | string>>();
      const sessions = amounts.get(amount) ?? new Set<number | string>();
      sessions.add(session);
      amounts.set(amount, sessions);
      sessionsByFaction.set(factionID, amounts);
    }
  }

  const rewards: QuestReputationRewardValue = [];
  for (const [factionID, amounts] of sessionsByFaction) {
    if ((turnInsByFaction.get(factionID) ?? 0) < uncappedTurnIns(observations, factionID) * MIN_PRESENCE_SHARE) continue;
    const supported = [...amounts.entries()].filter(([, sessions]) => sessions.size >= MIN_SESSIONS);
    if (supported.length === 0) continue;
    const [mostCommon] = supported.sort((a, b) => b[1].size - a[1].size)[0];
    // When bonuses were more common than the base, the most common amount is a bonus of a smaller one.
    const base = supported
      .map(([amount]) => amount)
      .filter((amount) => amount === mostCommon || isBonus(mostCommon, amount))
      .sort((a, b) => Math.abs(a) - Math.abs(b))[0];
    const counted = [...amounts.entries()].filter(([amount]) => !isBonus(amount, base));
    const countedSessions = new Set(counted.flatMap(([, sessions]) => [...sessions])).size;
    if ((amounts.get(base)?.size ?? 0) < countedSessions * MIN_AMOUNT_SHARE) continue;
    // Another amount that is no bonus contradicts the base when seen in enough sessions of its own
    // (sessions can see both, when they turned the quest in more than once).
    const contradicted = counted.some(
      ([amount, sessions]) => amount !== base && sessions.size >= MIN_SESSIONS && countedSessions - sessions.size < countedSessions * MIN_AMOUNT_SHARE,
    );
    if (contradicted) continue;
    rewards.push([factionID, base]);
  }

  const decided = new Map(rewards);
  const spilloverSources = new Map<number, Map<number, number>>();
  const spilloverSessions = new Map<number, Set<number | string>>();
  for (const obs of observations) {
    const session = obs.provenance.sessionKey ?? obs.provenance.session;
    for (const [key, source] of Object.entries(obs.value.spillover)) {
      const factionID = Number(key);
      const sources = spilloverSources.get(factionID) ?? new Map<number, number>();
      sources.set(source, (sources.get(source) ?? 0) + 1);
      spilloverSources.set(factionID, sources);
      const sessions = spilloverSessions.get(factionID) ?? new Set<number | string>();
      sessions.add(session);
      spilloverSessions.set(factionID, sessions);
    }
  }
  for (const [factionID, sources] of spilloverSources) {
    if (decided.has(factionID)) continue;
    const turnIns = [...sources.values()].reduce((sum, count) => sum + count, 0);
    if (turnIns < uncappedTurnIns(observations, factionID) * MIN_PRESENCE_SHARE) continue;
    if ((spilloverSessions.get(factionID)?.size ?? 0) < MIN_SESSIONS) continue;
    const [source, count] = [...sources.entries()].sort((a, b) => b[1] - a[1])[0];
    const sourceAmount = decided.get(source);
    if (sourceAmount === undefined || count < turnIns * MIN_AMOUNT_SHARE) continue;
    rewards.push([factionID, spilloverAmount(sourceAmount)]);
  }
  if (rewards.length === 0) return undefined;
  // Gains come before losses, each sorted by faction id.
  return rewards.sort((a, b) => Number(b[1] > 0) - Number(a[1] > 0) || a[0] - b[0]);
}

/** The reward of each player faction on its own, for quests that reward different factions per side. */
export function mergeReputationRewardByFaction(observations: Observation<ReputationTurnInValue>[]): FactionValues<QuestReputationRewardValue> {
  return {
    alliance: mergeForPlayerFaction(observations.filter((obs) => obs.value.playerFaction === "A")),
    horde: mergeForPlayerFaction(observations.filter((obs) => obs.value.playerFaction === "H")),
  };
}

/** Returns undefined when no reliable reward could be derived. */
export function mergeReputationReward(observations: Observation<ReputationTurnInValue>[]): QuestReputationRewardValue | undefined {
  const allianceObservations = observations.filter((obs) => obs.value.playerFaction === "A");
  const hordeObservations = observations.filter((obs) => obs.value.playerFaction === "H");
  const alliance = mergeForPlayerFaction(allianceObservations);
  const horde = mergeForPlayerFaction(hordeObservations);
  if (allianceObservations.length > 0 && hordeObservations.length > 0 && JSON.stringify(alliance) !== JSON.stringify(horde)) {
    return undefined;
  }
  return alliance ?? horde;
}
