// Sessions -> per-locale Questie l10n lookup modules (lookup<Entity>/<locale>.lua).
//
// Uses the same Forever-session filtering as the corrections export (see observe.ts), but
// exports every observed ID, Classic ones included. enUS is skipped: its names already go
// into forever*Traces.lua.

import type { SessionRecord } from "../core/types";
import { addScalarGroup, addToScalarSummary, aggregateAgreedScalarSummary, aggregateNewestNameScalarSummary, aggregateNewestScalarSummary, aggregateScalarSummary, type ScalarGroup, type ScalarSummary } from "./aggregate";
import type { Localized, Observation } from "./observation";
import { LOOKUP_OBSERVERS as OBSERVERS, observeLookupSession, SKIPPED_LOCALE, type LookupObserverKey as ObserverKey, type StagedLookupSession } from "./observe-lookups";
import { itemNameFor } from "./merge/resources/item-names";
import { writeLookupLua } from "./schema/lookup-writer";

export { observeLookupSession, type StagedLookupSession } from "./observe-lookups";

/** Names can change over time (e.g. a renamed NPC), so the newest one wins. */
const NEWEST_WINS = new Set<ObserverKey>(["npcName", "questName", "itemName"]);

/** An NPC that spawns as male and female has both forms of its name, so the choice between them must not depend on the newest session. */
const NAME_VARIANTS = new Set<ObserverKey>(["npcName"]);

/**
 * Subnames rarely change but are sometimes attached to the wrong NPC, so they need agreement between sessions.
 * Object names never change, but a looted object can be named after a neighbour whose tooltip was last shown.
 */
const AGREEMENT_NEEDED = new Set<ObserverKey>(["npcSubName", "objectName"]);

/** Names of rare objects are seen in one session; that is enough when no other name was observed. */
const UNCONTESTED_ACCEPTED = new Set<ObserverKey>(["objectName"]);

/** Per field, a scalar summary per locale. */
export interface LookupAccumulator {
  sessionCount: number;
  summaries: Record<ObserverKey, Map<string, ScalarSummary<unknown>>>;
}

/** Directory name -> locale -> Lua module content. */
export type LookupBundle = Record<string, Record<string, string>>;

export interface FinalizedLookups {
  /** Per lookup directory (lookupItems, ...), the module of each locale. */
  lookups: LookupBundle;
  /** Items without a name in the ItemSparse CSV of a locale they are exported for, so their trace name is used. */
  itemsMissingFromCsv: ItemMissingFromCsv[];
}

/** An exported item and the locales whose ItemSparse CSV has no name for it. */
export interface ItemMissingFromCsv {
  id: number;
  locales: string[];
}

/** Items missing from the CSVs of several locales or lists, as one entry per item with its locales sorted. */
export function mergeItemsMissingFromCsv(...lists: ItemMissingFromCsv[][]): ItemMissingFromCsv[] {
  const locales = new Map<number, Set<string>>();
  for (const { id, locales: missing } of lists.flat()) {
    const set = locales.get(id) ?? new Set<string>();
    for (const locale of missing) set.add(locale);
    locales.set(id, set);
  }
  return [...locales].sort((a, b) => a[0] - b[0]).map(([id, set]) => ({ id, locales: [...set].sort() }));
}

export function createLookupAccumulator(): LookupAccumulator {
  const summaries = {} as LookupAccumulator["summaries"];
  for (const key of Object.keys(OBSERVERS) as ObserverKey[]) {
    summaries[key] = new Map();
  }
  return { sessionCount: 0, summaries };
}

/** Adds a summarized value group of a lookup field under `locale` (see addScalarGroup). */
export function addLookupScalarGroup(acc: LookupAccumulator, field: string, locale: string | null, entityId: number, group: Omit<ScalarGroup<unknown>, "lastSessionKey">): void {
  if (typeof locale !== "string") throw new Error(`Lookup ${field} of entity ${entityId} has no locale`);
  const byLocale = acc.summaries[field as ObserverKey] as Map<string, ScalarSummary<unknown>> | undefined;
  if (!byLocale) throw new Error(`Unknown lookup field ${field}`);
  if (locale === SKIPPED_LOCALE) return;
  let summary = byLocale.get(locale);
  if (!summary) {
    summary = new Map();
    byLocale.set(locale, summary);
  }
  addScalarGroup(summary, entityId, group);
}

function addLocalized(byLocale: Map<string, ScalarSummary<unknown>>, observations: Observation<Localized<unknown>>[]): void {
  for (const obs of observations) {
    if (obs.value.locale === SKIPPED_LOCALE) continue;
    let summary = byLocale.get(obs.value.locale);
    if (!summary) {
      summary = new Map();
      byLocale.set(obs.value.locale, summary);
    }
    addToScalarSummary(summary, [{ ...obs, value: obs.value.value }]);
  }
}

/** All observers run before anything is added, so a throwing observer leaves `acc` untouched. */
export function foldLookupSessions(acc: LookupAccumulator, sessions: SessionRecord[]): void {
  const staged = sessions.map(observeLookupSession).filter((s): s is StagedLookupSession => s !== undefined);
  addStagedLookupSessions(acc, staged);
}

/** Adds observed sessions, in order. */
export function addStagedLookupSessions(acc: LookupAccumulator, staged: StagedLookupSession[]): void {
  for (const session of staged) {
    acc.sessionCount++;
    const sessionKey = session.sessionKey ?? `#${acc.sessionCount}`;
    for (const [key, observations] of session.observations) {
      for (const observation of observations) {
        observation.provenance.sessionKey = sessionKey;
        observation.provenance.sessionTime = session.sessionTime;
        if (session.contributorId !== undefined) observation.provenance.contributorId = session.contributorId;
      }
      addLocalized(acc.summaries[key], observations);
    }
  }
}

export function finalizeLookups(acc: LookupAccumulator): FinalizedLookups {
  function valuesFor(key: ObserverKey, locale: string): Map<number, unknown> {
    const values = new Map<number, unknown>();
    const summary = acc.summaries[key].get(locale);
    if (!summary) return values;
    const aggregate = AGREEMENT_NEEDED.has(key)
      ? (scalars: ScalarSummary<unknown>) => aggregateAgreedScalarSummary(scalars, { acceptUncontested: UNCONTESTED_ACCEPTED.has(key) })
      : NAME_VARIANTS.has(key) ? (scalars: ScalarSummary<unknown>) => aggregateNewestNameScalarSummary(scalars as ScalarSummary<string>)
      : NEWEST_WINS.has(key) ? aggregateNewestScalarSummary : aggregateScalarSummary;
    for (const [id, fact] of aggregate(summary)) {
      values.set(id, fact.value);
    }
    return values;
  }

  function locales(...keys: ObserverKey[]): string[] {
    return [...new Set(keys.flatMap((key) => [...acc.summaries[key].keys()]))].sort();
  }

  const bundle: LookupBundle = { lookupNpcs: {}, lookupQuests: {}, lookupItems: {}, lookupObjects: {} };

  for (const locale of locales("npcName")) {
    const names = valuesFor("npcName", locale);
    const subNames = valuesFor("npcSubName", locale);
    // "" means the NPC has no subname.
    const entries = new Map([...names].map(([id, name]) => [id, [name, subNames.get(id) || null]]));
    if (entries.size > 0) bundle.lookupNpcs[locale] = writeLookupLua("npcNameLookup", locale, entries);
  }

  for (const locale of locales("questName")) {
    const names = valuesFor("questName", locale);
    const objectives = valuesFor("objectivesText", locale);
    // Quests without an observed title are left out: Questie needs the title.
    const entries = new Map([...names].map(([id, name]) => [id, [name, objectives.get(id) ?? null]]));
    if (entries.size > 0) bundle.lookupQuests[locale] = writeLookupLua("questLookup", locale, entries);
  }

  const itemsMissingFromCsv: ItemMissingFromCsv[] = [];
  for (const locale of locales("itemName")) {
    // Names from the locale's ItemSparse CSV have no random suffix ("des Bären"); trace names only for items it lacks.
    const entries = new Map<number, string>();
    for (const [id, name] of valuesFor("itemName", locale)) {
      const csvName = itemNameFor(locale, id);
      if (csvName === undefined) itemsMissingFromCsv.push({ id, locales: [locale] });
      entries.set(id, csvName ?? (name as string));
    }
    if (entries.size > 0) bundle.lookupItems[locale] = writeLookupLua("itemLookup", locale, entries);
  }

  for (const locale of locales("objectName")) {
    const entries = valuesFor("objectName", locale);
    if (entries.size > 0) bundle.lookupObjects[locale] = writeLookupLua("objectLookup", locale, entries);
  }

  return { lookups: bundle, itemsMissingFromCsv: mergeItemsMissingFromCsv(itemsMissingFromCsv) };
}
