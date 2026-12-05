// Top-level orchestration: sessions -> per-entity Questie "forever*Traces"
// correction modules.
//
// Wires up all four entity kinds (npc/quest/item/object). Fields are added
// incrementally (see observers/<entity>/ + emit/<entity>.ts).
//
// This produces CORRECTIONS layered on top of Questie's base DB (matching
// `Database/Custom/Fixes/foreverNPCFixes.lua`'s shape), not a full DB dump:
// only fields we actually have an aggregated Fact for are emitted.
//
// Only sessions from WoW Forever builds (interfaceVersion starting with "16")
// are processed. See PlayerIdentity.lua for how interfaceVersion is captured:

import type { SessionRecord } from "../core/types";
import { CONTRIBUTOR_FIELDS, aggregateAgreedScalarSummary, aggregateHighestScalarSummary, aggregateNewestScalarSummary, highestConfidence, aggregateScalarSummary, addScalarGroup, addToScalarSummary, type Fact, type ScalarGroup, type ScalarSummary } from "./aggregate";
import {
  CREATURE_OBJECTIVE_INDEX,
  ITEM_OBJECTIVE_INDEX,
  OBJECT_OBJECTIVE_INDEX,
  REPUTATION_OBJECTIVE_INDEX,
  KILL_CREDIT_OBJECTIVE_INDEX,
  type QuestObjectivesValue,
} from "./merge/quest/objectives";
import type { Observation } from "./observation";
import { ObservationStore } from "./observation-store";
import { emitItemRecords } from "./emit/item";
import { emitNpcRecords } from "./emit/npc";
import { emitObjectRecords } from "./emit/object";
import { emitQuestRecords } from "./emit/quest";
import { mergeNpcDrops, mergeObjectDrops } from "./merge/item/drops";
import { mergeLevelRange as mergeNpcLevelRange, mergeSpawns as mergeNpcSpawns, mergeZoneID as mergeNpcZoneID, mergeFriendlyToFaction, mergeRank as mergeNpcRank } from './merge/npc';
import { invertQuestRelations, type QuestRelations } from "./questRelations";
import { mergeSpawns as mergeObjectSpawns, mergeZoneID as mergeObjectZoneID } from "./merge/object";
import { mergeStartedBy, mergeFinishedBy, turnInPoiSpawns } from "./merge/quest";
import { isIgnoredGiver, withoutIgnoredObjectives } from "./emit/ignored";
import type { TurnInPoiValue } from "./observers/quest/turnInPoi";
import type { SpawnObservationValue } from "./observers/npc/spawns";
import { mergeQuestObjectives, mergeQuestTriggerEnds } from "./merge/quest";
import type { QuestTriggerEndValue } from "./observers/quest";
import { mergeReputationReward, mergeReputationRewardByFaction } from "./merge/quest/reputationReward";
import { mergeQuestXp } from "./merge/quest/questXp";
import type { QuestXpValue } from "./observers/quest/questXp";
import { itemNameFor } from "./merge/resources/item-names";
import { writeQuestieCorrectionsLua, writeQuestieDynamicCorrectionsLua } from "./schema/corrections-writer";
import { isFactionSplit, mergeByFaction, type FactionValues } from "./merge/quest/factionSplit";
import { writeQuestXpLua } from "./schema/quest-xp-writer";
import {mergeRequiredLevel} from './merge/quest/requiredLevel';
import { mergeCharacterRequirements, type CharacterCounts, type CharacterRequirements } from "./merge/quest/characterRequirements";
import type { CharacterValue } from "./observers/quest/questCharacters";
import type { StartedByStarter } from "./observers/quest/startedBy";
import type { FinishedByFinisher } from "./observers/quest/finishedBy";
import type { ObjectiveMatch } from "./observers/quest/objectives";
import type { Faction } from "./observers/npc/friendlyToFaction";
import { MAX_IDS, observeSession, SCALAR_OBSERVERS, type ObservedValue, type ObserverKey, type ScalarObserverKey, type StagedSession } from "./observe";

export { isForeverSession, MAX_IDS, observeSession, type StagedSession } from "./observe";

export interface ExtractOptions {
  sourceFileNames: string[];
  /** Injectable for deterministic tests; defaults to `new Date()`. */
  now?: Date;
  /** Maximum known IDs per entity from classic data. Entities at or below
   * these thresholds are skipped -- only "new Forever IDs" are exported.
   * Injectable for tests. Only for extractAll: finalize uses the ones the
   * accumulator was created with (see createAccumulator). */
  maxIds?: Partial<typeof MAX_IDS>;
}

export interface FactBundle {
  npcFixes: string;
  questFixes: string;
  itemFixes: string;
  objectFixes: string;
  questXp: string;
  /** Dynamic Corrections of the quest values that differ between Alliance and Horde. */
  questDynamicFixes: string;
  /** JSON: the NPCs behind each exported kill credit, also those its threshold left out, for review. */
  killCreditReview: string;
  /** Exported items without a name in the enUS ItemSparse CSV, so their trace name is used. */
  itemsMissingFromCsv: number[];
}

/**
 * What was collected so far: per-value summaries of the scalar fields, and the raw
 * observations of the other fields in `observations`. Holding only observations (not the
 * sessions they came from) lets callers fold in one trace file at a time.
 */
export interface ExtractAccumulator {
  sessionCount: number;
  maxIds: typeof MAX_IDS;
  scalars: { [K in ScalarObserverKey]: ScalarSummary<ObservedValue<(typeof SCALAR_OBSERVERS)[K]>> };
  observations: ObservationStore;
}

/** `storeDir` keeps the raw observations on disk instead of in memory (see ObservationStore). */
export function createAccumulator(maxIds: Partial<typeof MAX_IDS> = {}, storeDir?: string): ExtractAccumulator {
  const scalars = {} as Record<ScalarObserverKey, ScalarSummary<unknown>>;
  for (const key of Object.keys(SCALAR_OBSERVERS) as ScalarObserverKey[]) {
    scalars[key] = new Map();
  }
  return {
    sessionCount: 0,
    maxIds: { ...MAX_IDS, ...maxIds },
    scalars: scalars as ExtractAccumulator["scalars"],
    observations: new ObservationStore(storeDir),
  };
}


/** Adds a summarized value group of a scalar field (see addScalarGroup). */
export function addStagedScalarGroup(acc: ExtractAccumulator, field: string, entityId: number, group: Omit<ScalarGroup<unknown>, "lastSessionKey">): void {
  const summary = acc.scalars[field as ScalarObserverKey] as ScalarSummary<unknown> | undefined;
  if (!summary) throw new Error(`Unknown scalar field ${field}`);
  addScalarGroup(summary, entityId, group);
}

/** Adds sessions observed with the accumulator's maxIds, in order. */
export function addStagedSessions(acc: ExtractAccumulator, staged: StagedSession[]): void {
  for (const session of staged) {
    acc.sessionCount++;
    const sessionKey = session.sessionKey ?? `#${acc.sessionCount}`;
    const { contributorId } = session;
    for (const [key, observations] of session.scalars) {
      for (const observation of observations) {
        observation.provenance.sessionKey = sessionKey;
        observation.provenance.sessionTime = session.sessionTime;
        if (contributorId !== undefined) observation.provenance.contributorId = contributorId;
      }
      addToScalarSummary(acc.scalars[key] as ScalarSummary<unknown>, observations, CONTRIBUTOR_FIELDS.has(key));
    }
    for (const [key, observations] of session.observations) {
      for (const observation of observations) {
        observation.provenance.sessionKey = sessionKey;
        observation.provenance.sessionTime = session.sessionTime;
        if (contributorId !== undefined) observation.provenance.contributorId = contributorId;
      }
      acc.observations.add(key, observations);
    }
  }
}

/**
 * Runs every observer over `sessions` and adds the results to `acc` (see observeSession).
 * All observers run before anything is added, so a throwing observer leaves `acc` untouched.
 */
export function foldSessions(acc: ExtractAccumulator, sessions: SessionRecord[]): void {
  const staged = sessions.map((session) => observeSession(session, acc.maxIds)).filter((s): s is StagedSession => s !== undefined);
  addStagedSessions(acc, staged);
}

export function extractAll(sessions: SessionRecord[], options: ExtractOptions): FactBundle {
  const acc = createAccumulator(options.maxIds);
  foldSessions(acc, sessions);
  return finalize(acc, options);
}

/** aggregateField over a stored field, followed per entity by the observations of `extraKey`. */
function aggregateStoredField<T, R>(
  store: ObservationStore,
  key: ObserverKey,
  merge: (observations: Observation<T>[]) => R,
  extraKey?: string,
): Map<number, Fact<R>> {
  const facts = new Map<number, Fact<R>>();
  for (const byEntity of store.groups<T>(extraKey === undefined ? [key] : [key, extraKey])) {
    for (const [entityId, observations] of byEntity) {
      facts.set(entityId, {
        entityId,
        value: merge(observations),
        confidence: highestConfidence(observations),
        observationCount: observations.length,
        alternativeCount: 0,
      });
    }
  }
  return facts;
}

function matchedObjectiveCount(objectives: QuestObjectivesValue | undefined): number {
  if (!objectives) return 0;
  return (
    (objectives[CREATURE_OBJECTIVE_INDEX]?.length ?? 0) +
    (objectives[OBJECT_OBJECTIVE_INDEX]?.length ?? 0) +
    (objectives[ITEM_OBJECTIVE_INDEX]?.length ?? 0) +
    (objectives[REPUTATION_OBJECTIVE_INDEX] ? 1 : 0) +
    (objectives[KILL_CREDIT_OBJECTIVE_INDEX]?.length ?? 0)
  );
}

/**
 * Keeps a quest's objectives and triggerEnd only when together they cover every objective the API
 * reports. Event objectives are not counted by the API, so their triggerEnds (high and low
 * confidence) are always kept. A triggerEnd of a credited monster objective (medium confidence)
 * stands for exactly one objective: when the matched ids already cover every objective, its
 * sessions just never targeted the NPC they killed; when more than one objective is left, the
 * quest cannot be told completely, so neither is exported.
 */
function withAllObjectivesCovered(
  objectives: Map<number, Fact<QuestObjectivesValue>>,
  triggerEnds: Map<number, Fact<QuestTriggerEndValue>>,
  objectiveCounts: Map<number, Fact<number>>,
): { objectives: Map<number, Fact<QuestObjectivesValue>>; triggerEnds: Map<number, Fact<QuestTriggerEndValue>> } {
  const isCredit = (questId: number) => triggerEnds.get(questId)?.confidence === "medium";
  const covers = (questId: number, credit: boolean) =>
    matchedObjectiveCount(objectives.get(questId)?.value) + (credit ? 1 : 0) === objectiveCounts.get(questId)?.value;

  const coveredObjectives = new Map<number, Fact<QuestObjectivesValue>>();
  for (const [questId, fact] of objectives) {
    if (covers(questId, false) || (isCredit(questId) && covers(questId, true))) coveredObjectives.set(questId, fact);
  }
  const coveredTriggerEnds = new Map<number, Fact<QuestTriggerEndValue>>();
  for (const [questId, fact] of triggerEnds) {
    if (!isCredit(questId) || covers(questId, true)) coveredTriggerEnds.set(questId, fact);
  }
  return { objectives: coveredObjectives, triggerEnds: coveredTriggerEnds };
}

/** Names from the locale's ItemSparse CSV, which have no random suffix ("of the Bear"); trace names only for items it lacks. */
export function withItemSparseNames(names: Map<number, Fact<string>>, locale: string): Map<number, Fact<string>> {
  return mapFactsWithId(names, (id, name) => itemNameFor(locale, id) ?? name);
}

type StoredField = <T, R>(key: ObserverKey, merge: (observations: Observation<T>[]) => R, extraKey?: string) => Map<number, Fact<R>>;

type Giver = StartedByStarter | FinishedByFinisher;

/** A merge of a quest's starters or finishers without the observations of ignored NPCs and objects (emit/ignored.ts). */
function withoutIgnoredGivers<T extends Giver, R>(merge: (observations: Observation<T>[]) => R | undefined) {
  return (observations: Observation<T>[]) => merge(observations.filter((observation) => !isIgnoredGiver(observation.value)));
}

/**
 * A merge of a quest's starters or finishers as seen, which decides its faction splits and turn-in points, and
 * without the ignored NPCs and objects, which is exported.
 */
function seenAndExported<T extends Giver, R>(merge: (observations: Observation<T>[]) => R | undefined) {
  return (observations: Observation<T>[]) => ({ seen: merge(observations), exported: withoutIgnoredGivers(merge)(observations) });
}

/**
 * Merges a quest's starters or finishers once per player faction. The faction of a session comes
 * from its questFactions observation of the same quest, read along as `extraKey`.
 */
function giversByFaction<T extends object, R>(merge: (observations: Observation<T>[]) => R | undefined) {
  return (observations: Observation<T | Faction>[]): FactionValues<R> => {
    const sessionOf = (observation: Observation<unknown>) => observation.provenance.sessionKey ?? observation.provenance.session;
    // A session that saw the quest as both factions (a faction change) is left out.
    const factionBySession = new Map<string, Faction | null>();
    const givers: Observation<T>[] = [];
    for (const observation of observations) {
      if (observation.value === "A" || observation.value === "H") {
        const known = factionBySession.get(sessionOf(observation));
        factionBySession.set(sessionOf(observation), known === undefined || known === observation.value ? observation.value : null);
      } else {
        givers.push(observation as Observation<T>);
      }
    }
    return mergeByFaction(givers, (observation) => factionBySession.get(sessionOf(observation)) ?? undefined, merge);
  };
}

/**
 * The quest fields above `maxQuestId` whose Alliance and Horde values differ, as one record per quest
 * and faction. Quests known from Classic already have their faction corrections in QuestieDB.
 * The givers split when those seen or those exported differ; the values exported leave out the ignored NPCs
 * and objects (emit/ignored.ts), so a faction left with no giver has no value of that field.
 */
function factionSplitQuestValues(
  field: StoredField,
  maxQuestId: number,
): { alliance: Map<number, Record<string, unknown>>; horde: Map<number, Record<string, unknown>> } {
  const alliance = new Map<number, Record<string, unknown>>();
  const horde = new Map<number, Record<string, unknown>>();
  // Quests known from Classic are not merged at all, which saves most of the work.
  const aboveMax =
    <T, R>(merge: (observations: Observation<T>[]) => FactionValues<R>) =>
    (observations: Observation<T>[]): FactionValues<R> =>
      (observations[0]?.entityId ?? 0) > maxQuestId ? merge(observations) : { alliance: undefined, horde: undefined };
  const givers: [string, Map<number, Fact<FactionValues<{ seen: unknown; exported: unknown }>>>][] = [
    ["finishedBy", field("finishedBy", aboveMax(giversByFaction(seenAndExported(mergeFinishedBy))), "questFactions")],
    ["startedBy", field("startedBy", aboveMax(giversByFaction(seenAndExported(mergeStartedBy))), "questFactions")],
  ];
  const others: [string, Map<number, Fact<FactionValues<unknown>>>][] = [
    ["reputationReward", field("reputationReward", aboveMax(mergeReputationRewardByFaction))],
  ];
  const add = (name: string, questId: number, values: FactionValues<unknown>) => {
    for (const [records, value] of [
      [alliance, values.alliance],
      [horde, values.horde],
    ] as const) {
      records.set(questId, { ...records.get(questId), ...(value === undefined ? {} : { [name]: value }) });
    }
  };
  for (const [name, facts] of givers) {
    for (const [questId, fact] of facts) {
      const seen = { alliance: fact.value.alliance?.seen, horde: fact.value.horde?.seen };
      const exported = { alliance: fact.value.alliance?.exported, horde: fact.value.horde?.exported };
      if (questId > maxQuestId && (isFactionSplit(seen) || isFactionSplit(exported))) add(name, questId, exported);
    }
  }
  for (const [name, facts] of others) {
    for (const [questId, fact] of facts) {
      if (questId > maxQuestId && isFactionSplit(fact.value)) add(name, questId, fact.value);
    }
  }
  return { alliance, horde };
}

/** The quest records with the starters and finishers of each faction's split values added. */
function withFactionGivers(
  quests: Map<number, Record<string, unknown>>,
  splits: ReturnType<typeof factionSplitQuestValues>,
): Map<number, Record<string, unknown>> {
  type Givers = { creatures: number[]; objects: number[] };
  const merged = new Map(quests);
  for (const [questId, alliance] of splits.alliance) {
    const horde = splits.horde.get(questId) ?? {};
    const record = { ...merged.get(questId) };
    for (const name of ["startedBy", "finishedBy"]) {
      const sides = [record[name], alliance[name], horde[name]].filter(Boolean) as Givers[];
      if (sides.length === 0) continue;
      const union = (key: keyof Givers) => [...new Set(sides.flatMap((side) => side[key] ?? []))].sort((a, b) => a - b);
      record[name] = { creatures: union("creatures"), objects: union("objects") };
    }
    merged.set(questId, record);
  }
  return merged;
}

/**
 * Characters per "<raceId>:<classId>" of a scalar summary's value groups: their distinct contributors,
 * as a character is played in many sessions (high-level ones most of all).
 */
function characterCounts(groups: Map<string, ScalarGroup<CharacterValue>>): CharacterCounts {
  const counts: CharacterCounts = new Map();
  for (const group of groups.values()) {
    const key = `${group.value[0]}:${group.value[1]}`;
    counts.set(key, (counts.get(key) ?? 0) + (group.contributorCount ?? group.count));
  }
  return counts;
}

/**
 * Characters played per "<raceId>:<classId>": the most contributors the combination had at any one level,
 * as a character is seen at every level it played.
 */
function playedCounts(characterLevels: ScalarSummary<CharacterValue>): CharacterCounts {
  const counts: CharacterCounts = new Map();
  for (const groups of characterLevels.values()) {
    for (const [key, count] of characterCounts(groups)) counts.set(key, Math.max(counts.get(key) ?? 0, count));
  }
  return counts;
}

/** requiredRaces and requiredClasses of every quest the characters of the sessions saw. */
function mergeAllCharacterRequirements(
  questCharacters: ScalarSummary<CharacterValue>,
  characterLevels: ScalarSummary<CharacterValue>,
): Map<number, Fact<CharacterRequirements>> {
  const played = playedCounts(characterLevels);
  const facts = new Map<number, Fact<CharacterRequirements>>();
  for (const [questId, groups] of questCharacters) {
    const sightings = characterCounts(groups);
    const value = mergeCharacterRequirements(sightings, played);
    const observationCount = [...sightings.values()].reduce((sum, count) => sum + count, 0);
    facts.set(questId, { entityId: questId, value, confidence: "high", observationCount, alternativeCount: 0 });
  }
  return facts;
}

/** The facts whose mapped value is defined. */
function mapDefinedFacts<T, R>(facts: Map<number, Fact<T>>, map: (value: T) => R | undefined): Map<number, Fact<R>> {
  const out = new Map<number, Fact<R>>();
  for (const [id, fact] of facts) {
    const value = map(fact.value);
    if (value !== undefined) out.set(id, { ...fact, value });
  }
  return out;
}

/**
 * mergeQuestObjectives over a quest's objectives observations, read along with its triggerEnd
 * observations: those of credited objectives (medium confidence) tell how many contributors
 * completed each, which progress matches must explain a share of. A lower bound: completions not
 * seen unfinished first, or without a position, have no such observation.
 */
function mergeObjectivesWithCompletions(observations: Observation<ObjectiveMatch[] | QuestTriggerEndValue>[]): QuestObjectivesValue {
  const matches: Observation<ObjectiveMatch[]>[] = [];
  const completedBy = new Map<string, Set<string>>();
  for (const observation of observations) {
    const value = observation.value;
    if (typeof value[0] === "string") {
      if (observation.confidence !== "medium") continue;
      const contributors = completedBy.get(value[0]) ?? new Set<string>();
      contributors.add(observation.provenance.contributorId ?? `session:${observation.provenance.sessionKey ?? observation.provenance.session}`);
      completedBy.set(value[0], contributors);
    } else {
      matches.push(observation as Observation<ObjectiveMatch[]>);
    }
  }
  return withoutIgnoredObjectives(mergeQuestObjectives(matches, new Map([...completedBy].map(([text, contributors]) => [text, contributors.size]))));
}

/** Drops objectives facts left without any objective, e.g. when every match of a quest was rejected. */
function withObjectives(facts: Map<number, Fact<QuestObjectivesValue>>): Map<number, Fact<QuestObjectivesValue>> {
  return new Map([...facts].filter(([, fact]) => matchedObjectiveCount(fact.value) > 0));
}

/** Drops facts whose merge decided not to export a value. */
function onlyDefinedFacts<T>(facts: Map<number, Fact<T | undefined>>): Map<number, Fact<T>> {
  const out = new Map<number, Fact<T>>();
  for (const [id, fact] of facts) {
    if (fact.value !== undefined) out.set(id, fact as Fact<T>);
  }
  return out;
}

function mapFactsWithId<T, R>(facts: Map<number, Fact<T>>, map: (id: number, value: T) => R): Map<number, Fact<R>> {
  const out = new Map<number, Fact<R>>();
  for (const [id, fact] of facts) out.set(id, { ...fact, value: map(id, fact.value) });
  return out;
}

function mapFacts<T, R>(facts: Map<number, Fact<T>>, map: (value: T) => R): Map<number, Fact<R>> {
  const out = new Map<number, Fact<R>>();
  for (const [id, fact] of facts) out.set(id, { ...fact, value: map(fact.value) });
  return out;
}

export function finalize(acc: ExtractAccumulator, options: Omit<ExtractOptions, "maxIds">): FactBundle {
  const { scalars, observations: store } = acc;

  const header = {
    sourceFileNames: options.sourceFileNames,
    sessionCount: acc.sessionCount,
    generatedAt: options.now ?? new Date(),
  };

  const effectiveMaxIds = acc.maxIds;
  function filterBelowMax(records: Map<number, Record<string, unknown>>, entity: keyof typeof MAX_IDS): Map<number, Record<string, unknown>> {
    const filtered = new Map<number, Record<string, unknown>>();
    const threshold = effectiveMaxIds[entity];
    if (threshold === undefined) return records;
    for (const [id, record] of records) {
      if (id > threshold) filtered.set(id, record);
    }
    return filtered;
  }

  const zoneOrSortFacts = aggregateScalarSummary(scalars.zoneOrSort);
  const field = <T, R>(key: ObserverKey, merge: (observations: Observation<T>[]) => R, extraKey?: string) =>
    aggregateStoredField<T, R>(store, key, merge, extraKey);
  // The turn-in points are placed on the finishers as seen, though the ignored ones are left out of the export.
  const finishedByBoth = field("finishedBy", seenAndExported(mergeFinishedBy));
  const seenFinishedByFacts = onlyDefinedFacts(mapFacts(finishedByBoth, (value) => value.seen));
  const finishedByFacts = onlyDefinedFacts(mapFacts(finishedByBoth, (value) => value.exported));
  // Quest turn-in POIs are spawns of the quest's single finisher: they join its spawn observations.
  // They are kept apart from the observed spawns, so finalize can run again on the same accumulator.
  store.clear("npcTurnInSpawns");
  store.clear("objectTurnInSpawns");
  for (const pois of store.stream<TurnInPoiValue>("turnInPoi")) {
    const turnInSpawns = turnInPoiSpawns(pois, seenFinishedByFacts);
    store.add("npcTurnInSpawns", turnInSpawns.npcs);
    store.add("objectTurnInSpawns", turnInSpawns.objects);
  }
  const questLevelFacts = aggregateScalarSummary(scalars.questLevel);
  const questXpRows = new Map<number, { level: number; xp: number }>();
  const questXpFacts = field<QuestXpValue, number | undefined>("questXp", (observations) =>
    mergeQuestXp(observations, questLevelFacts.get(observations[0].entityId)?.value),
  );
  for (const [questId, fact] of questXpFacts) {
    if (fact.value !== undefined) questXpRows.set(questId, { level: questLevelFacts.get(questId)!.value, xp: fact.value });
  }
  const startedByFacts = onlyDefinedFacts(field("startedBy", withoutIgnoredGivers(mergeStartedBy)));
  const characterRequirements = mergeAllCharacterRequirements(scalars.questCharacters, scalars.characterLevels);
  const covered = withAllObjectivesCovered(
    withObjectives(field("objectives", mergeObjectivesWithCompletions, "triggerEnd")),
    onlyDefinedFacts(
      field<QuestTriggerEndValue, ReturnType<typeof mergeQuestTriggerEnds>>("triggerEnd", (observations) =>
        mergeQuestTriggerEnds(observations, zoneOrSortFacts.get(observations[0]?.entityId)?.value),
      ),
    ),
    aggregateHighestScalarSummary(scalars.objectiveCount),
  );
  const questRecords = emitQuestRecords({
    name: aggregateNewestScalarSummary(scalars.questName),
    questLevel: questLevelFacts,
    requiredLevel: field("requiredLevel", mergeRequiredLevel),
    zoneOrSort: zoneOrSortFacts,
    objectives: covered.objectives,
    objectivesText: aggregateScalarSummary(scalars.objectivesText),
    triggerEnd: covered.triggerEnds,
    startedBy: startedByFacts,
    requiredRaces: mapDefinedFacts(characterRequirements, (value) => value.requiredRaces),
    requiredClasses: mapDefinedFacts(characterRequirements, (value) => value.requiredClasses),
    finishedBy: finishedByFacts,
    reputationReward: onlyDefinedFacts(field("reputationReward", mergeReputationReward)),
  });

  // Quest givers and enders stand still, so they get a single spawn per zone.
  const questNpcIds = new Set<number>();
  const questObjectIds = new Set<number>();
  for (const record of questRecords.values()) {
    for (const field of ["startedBy", "finishedBy"] as const) {
      const relation = record[field] as { creatures: number[]; objects: number[] } | undefined;
      relation?.creatures.forEach((id) => questNpcIds.add(id));
      relation?.objects.forEach((id) => questObjectIds.add(id));
    }
  }

  const npcLevelRanges = onlyDefinedFacts(field("npcLevel", mergeNpcLevelRange));
  const npcRecords = emitNpcRecords({
    name: aggregateNewestScalarSummary(scalars.npcName),
    // "" means the NPC has no subname, which is Questie's default.
    subName: new Map([...aggregateAgreedScalarSummary(scalars.npcSubName)].filter(([, fact]) => fact.value !== "")) as Map<number, Fact<string>>,
    minLevel: mapFacts(npcLevelRanges, (range) => range.min),
    maxLevel: mapFacts(npcLevelRanges, (range) => range.max),
    spawns: field<SpawnObservationValue, ReturnType<typeof mergeNpcSpawns>>("npcSpawns", (obs) => mergeNpcSpawns(obs, questNpcIds.has(obs[0].entityId)), "npcTurnInSpawns"),
    zoneID: field("npcSpawns", mergeNpcZoneID, "npcTurnInSpawns"),
    friendlyToFaction: onlyDefinedFacts(field("npcFriendlyToFaction", mergeFriendlyToFaction)),
    rank: onlyDefinedFacts(field("npcRank", mergeNpcRank)),
  });
  const itemRecords = emitItemRecords({
    name: withItemSparseNames(aggregateNewestScalarSummary(scalars.itemName), "enUS"),
    npcDrops: field("npcDrops", mergeNpcDrops,
    ),
    objectDrops: field("objectDrops", mergeObjectDrops,
    ),
  });
  const objectRecords = emitObjectRecords({
    name: aggregateAgreedScalarSummary(scalars.objectName, { acceptUncontested: true }),
    spawns: field<SpawnObservationValue, ReturnType<typeof mergeObjectSpawns>>("objectSpawns", (obs) => mergeObjectSpawns(obs, questObjectIds.has(obs[0].entityId)), "objectTurnInSpawns"),
    zoneID: field("objectSpawns", mergeObjectZoneID, "objectTurnInSpawns"),
  });

  // Quests below MAX_IDS are already known to Questie, but may be started/finished by new npcs/objects.
  // Those relations are exported on the quest (and below, on the entity) so both sides stay consistent.
  function relationsToNewEntities(record: Record<string, unknown>): Record<string, unknown> {
    const relationOnly: Record<string, unknown> = {};
    for (const field of ["startedBy", "finishedBy"] as const) {
      const relation = record[field] as { creatures: number[]; objects: number[] } | undefined;
      if (!relation) continue;
      const creatures = relation.creatures.filter((id) => id > effectiveMaxIds.npc);
      const objects = relation.objects.filter((id) => id > effectiveMaxIds.object);
      if (creatures.length > 0 || objects.length > 0) {
        relationOnly[field] = field === "startedBy" ? { creatures, objects, items: [] } : { creatures, objects };
      }
    }
    return relationOnly;
  }

  const exportedQuestRecords = new Map<number, Record<string, unknown>>();
  for (const [id, record] of questRecords) {
    const exported = id > effectiveMaxIds.quest ? record : relationsToNewEntities(record);
    if (Object.keys(exported).length > 0) exportedQuestRecords.set(id, exported);
  }
  // Values that differ between Alliance and Horde go into Dynamic Corrections of each faction. The
  // static quest corrections leave them out, but the NPCs and objects keep both factions' relations,
  // also those of givers that only one faction's sessions accept.
  const factionSplits = factionSplitQuestValues(field, effectiveMaxIds.quest);
  const questRelations = invertQuestRelations(withFactionGivers(exportedQuestRecords, factionSplits));

  // Relations are kept even for entities below MAX_IDS, so quests always resolve their starters/finishers.
  function withQuestRelations(
    records: Map<number, Record<string, unknown>>,
    relations: Map<number, QuestRelations>,
    entity: keyof typeof MAX_IDS,
  ): Map<number, Record<string, unknown>> {
    const merged = filterBelowMax(records, entity);
    for (const [id, relation] of relations) {
      merged.set(id, { ...merged.get(id), ...relation });
    }
    return merged;
  }

  const exportedItemRecords = filterBelowMax(itemRecords, "item");

  const staticQuestRecords = new Map<number, Record<string, unknown>>();
  for (const [id, record] of exportedQuestRecords) {
    // A faction left with no giver has no value of the field, so a field is split when either faction has it.
    const splits = [factionSplits.alliance.get(id), factionSplits.horde.get(id)].filter((split) => split !== undefined);
    const kept = splits.length > 0 ? Object.fromEntries(Object.entries(record).filter(([name]) => !splits.some((split) => name in split))) : record;
    if (Object.keys(kept).length > 0) staticQuestRecords.set(id, kept);
  }

  return {
    npcFixes: writeQuestieCorrectionsLua("ForeverNpcTraces", "npcKeys", withQuestRelations(npcRecords, questRelations.npcs, "npc"), header),
    questFixes: writeQuestieCorrectionsLua("ForeverQuestTraces", "questKeys", staticQuestRecords, header),
    itemFixes: writeQuestieCorrectionsLua("ForeverItemTraces", "itemKeys", exportedItemRecords, header),
    objectFixes: writeQuestieCorrectionsLua("ForeverObjectTraces", "objectKeys", withQuestRelations(objectRecords, questRelations.objects, "object"), header),
    questXp: writeQuestXpLua(questXpRows, header),
    questDynamicFixes: writeQuestieDynamicCorrectionsLua(
      "ForeverQuestDynamicTraces",
      "questKeys",
      factionSplits,
      header,
      new Map([...factionSplits.alliance.keys()].flatMap((id) => (typeof questRecords.get(id)?.name === "string" ? [[id, questRecords.get(id)!.name as string]] : []))),
    ),
    killCreditReview: JSON.stringify(
      [...staticQuestRecords]
        .flatMap(([questId, record]) =>
          ((record.objectives as QuestObjectivesValue | undefined)?.killCreditReview ?? []).map((review) => ({ questId, ...review })),
        ),
      null,
      2,
    ),
    itemsMissingFromCsv: [...exportedItemRecords.keys()].filter((id) => itemNameFor("enUS", id) === undefined).sort((a, b) => a - b),
  };
}
