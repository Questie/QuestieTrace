// Merges per-session Observations for a single field into one Fact per entity.
//
// Default (scalar) merge policy: highest confidence wins; ties broken by
// most-frequently-observed value; further ties broken by the newest session
// (server time), then by the most recent time within a session. Fields whose
// correct merge isn't "pick one winner" (e.g. `spawns` accumulating per-zone
// coordinates) can pass a custom `merge` function instead - see decision 21 in
// the extraction plan.

import type { Confidence, Observation } from "./observation";

export interface Fact<T> {
  entityId: number;
  value: T;
  confidence: Confidence;
  observationCount: number;
  /** How many distinct alternative values were seen and NOT picked (scalar merge only; always 0 for custom merges). */
  alternativeCount: number;
}

const CONFIDENCE_RANK: Record<Confidence, number> = { high: 3, medium: 2, low: 1 };

export function highestConfidence(observations: Observation<unknown>[]): Confidence {
  let best: Confidence = "low";
  for (const obs of observations) {
    if (CONFIDENCE_RANK[obs.confidence] > CONFIDENCE_RANK[best]) {
      best = obs.confidence;
    }
  }
  return best;
}

export interface ScalarGroup<T> {
  value: T;
  confidence: Confidence;
  count: number;
  latestT: number;
  /**
   * Distinct sessions (by provenance.sessionKey) with a server time that observed this value.
   * Every folded session has its own key ("#<n>" when it has none), so this is a distinct count.
   */
  timedSessionCount: number;
  lastSessionKey: string | undefined;
  /** Newest provenance.sessionTime among those sessions, null when none had one. */
  newestSessionTime: number | null;
  /** Latest provenance.t among the observations of the sessions at newestSessionTime, null when newestSessionTime is. */
  newestSessionT: number | null;
  /**
   * Distinct contributors that observed this value, a session without one counting as its own; only
   * for the fields in CONTRIBUTOR_FIELDS, as it costs a distinct count per value.
   */
  contributorCount?: number;
  /** The contributors counted while folding; summarized groups (ObservedStore.scalarGroups) carry only the count. */
  contributors?: Set<string>;
}

/**
 * Scalar fields whose values also count distinct contributors. A character is played in many
 * sessions, high-level ones most of all, so a contributor (a browser) stands in for a character.
 */
export const CONTRIBUTOR_FIELDS: ReadonlySet<string> = new Set(["questCharacters", "characterLevels"]);

/**
 * Per entity, the distinct values observed for a scalar field, keyed by their
 * JSON form. Holds everything the scalar merge needs, so raw observations can
 * be dropped as soon as they are added.
 */
export type ScalarSummary<T> = Map<number, Map<string, ScalarGroup<T>>>;

/**
 * Adds a value group summarized elsewhere (e.g. by SQL over stored observations). Groups must
 * come in the order their values were first observed, as addToScalarSummary would add them.
 */
export function addScalarGroup<T>(summary: ScalarSummary<T>, entityId: number, group: Omit<ScalarGroup<T>, "lastSessionKey">): void {
  let groups = summary.get(entityId);
  if (!groups) {
    groups = new Map();
    summary.set(entityId, groups);
  }
  const key = JSON.stringify(group.value);
  // Two groups with one key would mean the summarizing grouped values differently than JSON.stringify.
  if (groups.has(key)) throw new Error(`Value ${key} of entity ${entityId} was summarized twice`);
  groups.set(key, { ...group, lastSessionKey: undefined });
}

export function addToScalarSummary<T>(summary: ScalarSummary<T>, observations: Observation<T>[], countContributors = false): void {
  for (const obs of observations) {
    let groups = summary.get(obs.entityId);
    if (!groups) {
      groups = new Map();
      summary.set(obs.entityId, groups);
    }
    const key = JSON.stringify(obs.value);
    const sessionKey = obs.provenance.sessionKey;
    const sessionTime = obs.provenance.sessionTime ?? null;
    const contributor = obs.provenance.contributorId ?? `session:${sessionKey}`;
    const existing = groups.get(key);
    if (!existing) {
      groups.set(key, {
        value: obs.value,
        confidence: obs.confidence,
        count: 1,
        latestT: obs.provenance.t,
        timedSessionCount: sessionTime === null ? 0 : 1,
        lastSessionKey: sessionKey,
        newestSessionTime: sessionTime,
        newestSessionT: sessionTime === null ? null : obs.provenance.t,
        ...(countContributors && { contributorCount: 1, contributors: new Set([contributor]) }),
      });
      continue;
    }
    existing.count++;
    if (existing.contributors && !existing.contributors.has(contributor)) {
      existing.contributors.add(contributor);
      existing.contributorCount = existing.contributors.size;
    }
    if (CONFIDENCE_RANK[obs.confidence] > CONFIDENCE_RANK[existing.confidence]) {
      existing.confidence = obs.confidence;
    }
    if (obs.provenance.t > existing.latestT) {
      existing.latestT = obs.provenance.t;
    }
    // Observations of one session are added together, so a new key means a new session.
    if (sessionTime !== null && (sessionKey === undefined || sessionKey !== existing.lastSessionKey)) {
      existing.timedSessionCount++;
    }
    existing.lastSessionKey = sessionKey;
    if (sessionTime !== null) {
      if (existing.newestSessionTime === null || sessionTime > existing.newestSessionTime) {
        existing.newestSessionTime = sessionTime;
        existing.newestSessionT = obs.provenance.t;
      } else if (sessionTime === existing.newestSessionTime) {
        existing.newestSessionT = Math.max(existing.newestSessionT ?? -Infinity, obs.provenance.t);
      }
    }
  }
}

function defaultOrder<T>(a: ScalarGroup<T>, b: ScalarGroup<T>): number {
  if (CONFIDENCE_RANK[b.confidence] !== CONFIDENCE_RANK[a.confidence]) {
    return CONFIDENCE_RANK[b.confidence] - CONFIDENCE_RANK[a.confidence];
  }
  if (b.count !== a.count) {
    return b.count - a.count;
  }
  // `latestT` is relative to the start of its session, so it only compares values of one session.
  const aTime = a.newestSessionTime ?? -Infinity;
  const bTime = b.newestSessionTime ?? -Infinity;
  if (aTime !== bTime) {
    return bTime - aTime;
  }
  // Only the observations of the newest session are comparable; untimed groups fall back to the overall latestT.
  if (a.newestSessionT !== null && b.newestSessionT !== null) {
    return b.newestSessionT - a.newestSessionT;
  }
  return b.latestT - a.latestT;
}

function toFact<T>(entityId: number, winner: ScalarGroup<T>, groups: ScalarGroup<T>[]): Fact<T> {
  return {
    entityId,
    value: winner.value,
    confidence: winner.confidence,
    observationCount: groups.reduce((total, group) => total + group.count, 0),
    alternativeCount: groups.length - 1,
  };
}

/** Picks one Fact per entity from a scalar summary (see the default merge policy above). */
export function aggregateScalarSummary<T>(summary: ScalarSummary<T>): Map<number, Fact<T>> {
  const facts = new Map<number, Fact<T>>();
  for (const [entityId, groups] of summary) {
    const sorted = [...groups.values()].sort(defaultOrder);
    facts.set(entityId, toFact(entityId, sorted[0], sorted));
  }
  return facts;
}

/** Sessions a value needs before it can win by being the highest. */
const HIGHEST_MIN_SESSIONS = 2;

/**
 * Like aggregateScalarSummary, for numbers that grow while an entity is observed (e.g. a quest
 * revealing its objectives in stages): the highest value seen in at least HIGHEST_MIN_SESSIONS
 * sessions with a server time wins, so a single odd sample cannot. Without such a value, the
 * default merge policy decides.
 */
export function aggregateHighestScalarSummary(summary: ScalarSummary<number>): Map<number, Fact<number>> {
  const facts = new Map<number, Fact<number>>();
  for (const [entityId, groups] of summary) {
    const all = [...groups.values()];
    const highest = all.filter((group) => group.timedSessionCount >= HIGHEST_MIN_SESSIONS).sort((a, b) => b.value - a.value)[0];
    facts.set(entityId, toFact(entityId, highest ?? [...all].sort(defaultOrder)[0], all));
  }
  return facts;
}

/** Sessions a value needs before it can win by being the newest. */
const NEWEST_MIN_SESSIONS = 2;

function newestWinner<T>(all: ScalarGroup<T>[]): ScalarGroup<T> {
  const candidates = all
    .filter((group) => group.timedSessionCount >= NEWEST_MIN_SESSIONS)
    .sort((a, b) => (b.newestSessionTime as number) - (a.newestSessionTime as number) || defaultOrder(a, b));
  return candidates[0] ?? [...all].sort(defaultOrder)[0];
}

/**
 * Like aggregateScalarSummary, but for values that change over time (e.g. a
 * renamed NPC): among the values seen in at least NEWEST_MIN_SESSIONS sessions
 * with a server time, the one seen in the newest session wins. Without such a
 * value, the default merge policy decides. Requires provenance.sessionKey, as
 * set by foldSessions.
 */
export function aggregateNewestScalarSummary<T>(summary: ScalarSummary<T>): Map<number, Fact<T>> {
  const facts = new Map<number, Fact<T>>();
  for (const [entityId, groups] of summary) {
    const all = [...groups.values()];
    facts.set(entityId, toFact(entityId, newestWinner(all), all));
  }
  return facts;
}

/** Sessions a name needs to count as a variant, and its share of the sessions of the best supported name. */
const VARIANT_MIN_SESSIONS = 5;
const VARIANT_MIN_SHARE = 0.25;
/** Gendered forms of one name differ by an ending or two ("Kanonier"/"Kanonierin"). */
const VARIANT_MAX_EDIT_DISTANCE = 3;

function editDistance(a: string, b: string): number {
  if (a === b) return 0;
  let previous = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const row = [i];
    for (let j = 1; j <= b.length; j++) {
      row[j] = Math.min(previous[j] + 1, row[j - 1] + 1, previous[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    previous = row;
  }
  return previous[b.length];
}

/**
 * Like aggregateNewestScalarSummary, for names that exist in several variants at once (a creature
 * spawning as male and as female is named "Nachtläufer" or "Nachtläuferin"): when the newest name
 * has well supported near-identical variants (directly or through other such variants), the shortest of them wins (alphabetically on equal
 * length), so the result does not change with whichever session is newest. A name without such
 * variants, such as a rename, is decided as in aggregateNewestScalarSummary.
 */
export function aggregateNewestNameScalarSummary(summary: ScalarSummary<string>): Map<number, Fact<string>> {
  const facts = new Map<number, Fact<string>>();
  for (const [entityId, groups] of summary) {
    const all = [...groups.values()];
    const best = Math.max(...all.map((group) => group.timedSessionCount));
    const isStrong = (group: ScalarGroup<string>) => group.timedSessionCount >= VARIANT_MIN_SESSIONS && group.timedSessionCount >= best * VARIANT_MIN_SHARE;
    const winner = newestWinner(all);
    if (!isStrong(winner)) {
      facts.set(entityId, toFact(entityId, winner, all));
      continue;
    }
    // The variants connected to the winner through any chain of close strong names, so the group is the same whichever of them is newest.
    const strong = all.filter(isStrong);
    const variants = [winner];
    for (let i = 0; i < variants.length; i++) {
      for (const group of strong) {
        if (!variants.includes(group) && editDistance(group.value, variants[i].value) <= VARIANT_MAX_EDIT_DISTANCE) variants.push(group);
      }
    }
    variants.sort((a, b) => a.value.length - b.value.length || (a.value < b.value ? -1 : a.value > b.value ? 1 : 0));
    facts.set(entityId, toFact(entityId, variants[0], all));
  }
  return facts;
}

/** Sessions a value needs before it can win by agreement. */
const AGREED_MIN_SESSIONS = 2;
/** How many times more sessions than the runner-up the winning value needs. */
const AGREED_MIN_LEAD = 2;

/**
 * For values that rarely change but are sometimes observed wrongly (e.g. an NPC subname that was
 * attached to a neighbouring NPC): the value seen in the most sessions wins, but only when at
 * least AGREED_MIN_SESSIONS sessions saw it and it has AGREED_MIN_LEAD times the sessions of the
 * runner-up. Entities without such a value are left out. Only sessions with a server time are counted.
 *
 * With `acceptUncontested`, a value nothing else was observed against wins even when it is seen
 * in a single session: nothing contradicts it, and a rare entity would otherwise get no value.
 */
export function aggregateAgreedScalarSummary<T>(summary: ScalarSummary<T>, { acceptUncontested = false } = {}): Map<number, Fact<T>> {
  const facts = new Map<number, Fact<T>>();
  for (const [entityId, groups] of summary) {
    const all = [...groups.values()];
    if (acceptUncontested && all.length === 1) {
      facts.set(entityId, toFact(entityId, all[0], all));
      continue;
    }
    const [winner, runnerUp] = [...all].sort((a, b) => b.timedSessionCount - a.timedSessionCount || defaultOrder(a, b));
    if (winner.timedSessionCount < AGREED_MIN_SESSIONS) continue;
    if (runnerUp && winner.timedSessionCount < AGREED_MIN_LEAD * runnerUp.timedSessionCount) continue;
    facts.set(entityId, toFact(entityId, winner, all));
  }
  return facts;
}

/**
 * Aggregates all Observations for one field (across every session) into one
 * Fact per entity id.
 *
 * When `customMerge` is provided, it receives all observations for one entity
 * and returns the merged value. The return type R may differ from the
 * observation value type T (e.g. observations carry individual pieces, merge
 * combines them into an array or compound object).
 */
export function aggregateField<T>(observations: Observation<T>[]): Map<number, Fact<T>>;
export function aggregateField<T, R>(
  observations: Observation<T>[],
  customMerge: (observationsForEntity: Observation<T>[]) => R,
): Map<number, Fact<R>>;
export function aggregateField<T, R>(
  observations: Observation<T>[],
  customMerge?: (observationsForEntity: Observation<T>[]) => R,
): Map<number, Fact<T> | Fact<R>> {
  if (!customMerge) {
    const summary: ScalarSummary<T> = new Map();
    addToScalarSummary(summary, observations);
    return aggregateScalarSummary(summary);
  }

  const byEntity = new Map<number, Observation<T>[]>();
  for (const obs of observations) {
    const list = byEntity.get(obs.entityId);
    if (list) {
      list.push(obs);
    } else {
      byEntity.set(obs.entityId, [obs]);
    }
  }

  const facts = new Map<number, Fact<R>>();
  for (const [entityId, entityObservations] of byEntity) {
    facts.set(entityId, {
      entityId,
      value: customMerge(entityObservations),
      confidence: highestConfidence(entityObservations),
      observationCount: entityObservations.length,
      alternativeCount: 0,
    });
  }
  return facts;
}
