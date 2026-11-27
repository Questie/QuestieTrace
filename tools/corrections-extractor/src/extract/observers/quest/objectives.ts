// questKeys.objectives - Questie field 10, positional table
// {creatureObjective, objectObjective, itemObjective, reputationObjective,
// killCreditObjective, spellObjective}. Only the first four are populated
// here, the reputation one as a {faction, value} pair; the others are never
// written (see merge/quest/objectives.ts).
//
// C_QuestLog.GetQuestObjectives exposes the objective type, display text, and
// progress, but not the entity IDs required by Questie. This observer matches
// the three objective types supported by the trace against IDs observed
// elsewhere in the same session:
//   item    -> GetLootSlotLink + GetLootSlotInfo, the turn-in window's
//              GetQuestItemLink("required", i), and GetMerchantItemLink
//   monster -> UnitName + UnitGUID
//   object  -> UnitName + UnitGUID
//
// Matching is by exact (case/whitespace-normalized) name equality against
// evidence collected anywhere in the session - kills/loot for a quest
// typically happen well after the quest was accepted, so evidence is not
// restricted to a time window around the objective sample.
//
// Note: Blizzard's "object" objective type is not limited to "interact with a
// GameObject" objectives - it also covers various in-place actions (emotes,
// casting a quest spell, etc.) whose text never matches a GameObject's display
// name, e.g. "Use the /sit emote near the campfire". Those simply produce no
// match, which is expected and harmless.

import { emulate, getParamKeys, getStream, valueAt } from "../../../core/emulator";
import type { FunctionStreamEntry, SessionRecord } from "../../../core/types";
import { getLocaleAt, unitNameAt } from "../../probes";
import { parseGuid } from "../../guid";
import { parseItemLink } from "../../itemLink";
import { factionIdForName } from "../../resources/faction";
import { sessionLabel, type FieldObserver, type Observation } from "../../observation";

export type ObjectiveKind = "item" | "monster" | "object" | "reputation";

export interface ObjectiveMatch {
  kind: ObjectiveKind;
  name: string;
  text: string;
  /** Entity id; the faction id for reputation objectives. */
  id: number;
  /** Reputation objectives only: the standing value required with the faction. */
  value?: number;
  /** Position in the C_QuestLog.GetQuestObjectives result (0-based). */
  index: number;
  /** Monster objectives completed by talking to the NPC: the map icon for it. */
  icon?: CreatureIcon;
}

export type CreatureIcon = "talk" | "event";

interface RawObjective {
  type?: unknown;
  text?: unknown;
  finished?: unknown;
  numRequired?: unknown;
}

/** What the tracker's privacy filter replaces player names with (Core.SanitizeText). */
export const REDACTED_NAME = "<name>";

interface Evidence {
  kind: "item" | "npc" | "object";
  name: string;
  id: number;
  /**
   * Whether this evidence should win over same-named alternatives for the
   * quest. Items: `GetLootSlotInfo` flags it as a quest item. Units: the
   * `GetQuestID()` (quest-dialog frame) last reported at the interaction's
   * timestamp - a weak "what dialog was open" signal - matches the quest.
   */
  preferredFor: (questId: number) => boolean;
  /**
   * Quest this item starts, from `GetLootSlotInfo`. Such an item ranks below
   * same-named alternatives for that quest, but remains a valid fallback.
   */
  startsQuestId: number | null;
  /** Quest whose turn-in window listed this item as required. Wins over all other evidence. */
  requiredForQuestId: number | null;
}

function normalizeName(name: string): string {
  return name.trim().toLocaleLowerCase();
}

/** Strip the objective's progress counter, in either the prefix ("0/1 Name") or suffix ("Name: 0/1") layout. */
export function stripObjectiveProgress(text: string): string {
  return text.replace(/^\s*\d+\s*\/\s*\d+\s*/, "").replace(/\s*:\s*\d+\s*\/\s*\d+\s*$/, "");
}

/**
 * Strip the objective's progress counter and, for kill objectives, a trailing
 * " slain" suffix. Real enUS Classic objective text uses two different
 * layouts depending on objective kind:
 *   - monster/object: progress *prefix*, e.g. "0/8 Juvenile Vuldren slain",
 *     "0/1 Destroy the Demon Seed"
 *   - item: progress *suffix*, e.g. "Anaya's Pendant: 0/1"
 * Both progress forms are stripped unconditionally since only one can ever
 * match a given text. The " slain" suffix is only stripped for monster
 * objectives so an item/object name that happens to end in "slain" is left
 * untouched.
 */
function objectiveName(text: string, kind: ObjectiveKind): string | null {
  const withoutSuffix = stripObjectiveProgress(text);
  const withoutKillSuffix = kind === "monster" ? withoutSuffix.replace(/\s+slain$/i, "") : withoutSuffix;
  const trimmed = withoutKillSuffix.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * "slain" is only the most common kill verb: Blizzard also writes e.g.
 * "0/6 Roiling Winds destroyed" or "0/5 Sickly Gazelle cured". When the full
 * name matches nothing, monster/object objectives retry without a trailing
 * past-tense word. Items are excluded: names like "Cured Ham" end in -ed too.
 */
function nameWithoutTrailingVerb(name: string, kind: ObjectiveKind): string | null {
  if (kind === "item") return null;
  const stripped = name.replace(/\s+\S+ed$/i, "").trim();
  return stripped.length > 0 && stripped !== name ? stripped : null;
}

// Standing thresholds as written in Questie's reputationObjective. Standings
// without an entry (e.g. Neutral, hostile ones) are not exported.
const STANDING_VALUES: Array<[label: string, value: number]> = [
  ["Friendly", 3000],
  ["Honored", 9000],
  ["Revered", 21000],
  ["Exalted", 42000],
];

/**
 * Blizzard's QUEST_FACTION_NEEDED is "%2$s / %3$s %1$s" (current standing /
 * required standing + faction name) and QUEST_FACTION_NEEDED_NOPROGRESS is
 * "%2$s %1$s". The current standing depends on the player, so only the
 * required one is read.
 */
function parseReputationObjective(text: string): { faction: number; value: number } | null {
  const required = text.includes(" / ") ? text.slice(text.indexOf(" / ") + 3) : text;
  for (const [label, value] of STANDING_VALUES) {
    if (!required.toLocaleLowerCase().startsWith(`${label.toLocaleLowerCase()} `)) continue;
    const faction = factionIdForName(required.slice(label.length + 1));
    return faction === null ? null : { faction, value };
  }
  return null;
}

function objectiveKind(type: unknown): ObjectiveKind | null {
  if (type === "reputation") return "reputation";
  if (type === "item") return "item";
  if (type === "monster") return "monster";
  if (type === "object") return "object";
  return null;
}

function questIdAt(session: SessionRecord, t: number): number | null {
  const value = valueAt(getStream(session, "GetQuestID") ?? [], t);
  return typeof value === "number" && value !== 0 ? value : null;
}

/** Unfiltered so array positions keep matching the API's objective indices. */
function readObjectiveList(value: unknown): unknown[] {
  const objectives = emulate(value);
  return Array.isArray(objectives) ? objectives : [];
}

function isRawObjective(objective: unknown): objective is RawObjective {
  return objective !== null && typeof objective === "object" && !Array.isArray(objective);
}

function collectItemEvidence(session: SessionRecord): Evidence[] {
  const linkStreams = session.functions["GetLootSlotLink"];
  if (!linkStreams) return [];

  // Older traces stored these as one flat stream. Newer traces may store them
  // as streams keyed by loot slot, so support both representations. Keyed
  // streams must be paired by the same slot; filtering each root separately
  // would shift info from another slot onto links with no matching samples.
  const infoRoot = session.functions["GetLootSlotInfo"];
  const linkGroups: Array<{ links: FunctionStreamEntry[]; infos: FunctionStreamEntry[] }> = Array.isArray(linkStreams)
    ? [{ links: linkStreams, infos: Array.isArray(infoRoot) ? infoRoot : [] }]
    : getParamKeys(linkStreams)
        .map((slot) => ({
          links: getStream(session, "GetLootSlotLink", slot) ?? [],
          infos: infoRoot && !Array.isArray(infoRoot) ? getStream(session, "GetLootSlotInfo", slot) ?? [] : [],
        }))
        .filter(({ links }) => links.length > 0);

  const evidence: Evidence[] = [];
  for (const { links: linkEntries, infos: infoEntries } of linkGroups) {
    for (const linkEntry of linkEntries) {
      if (typeof linkEntry.v !== "string") continue;
      const parsed = parseItemLink(linkEntry.v);
      if (!parsed) continue;

      // GetLootSlotInfo returns (icon, name, quantity, currencyID, quality,
      // locked, isQuestItem, questID, isActive); questID is the quest the item starts.
      const info = infoEntries.length > 0 ? emulate(valueAt(infoEntries, linkEntry.t)) : null;
      const isQuestItem = Array.isArray(info) && info[6] === true;
      const startsQuestId = Array.isArray(info) && typeof info[7] === "number" && info[7] !== 0 ? info[7] : null;
      evidence.push({
        kind: "item",
        name: parsed.name,
        id: parsed.itemID,
        preferredFor: () => isQuestItem,
        startsQuestId,
        requiredForQuestId: null,
      });
    }
  }
  return evidence;
}

/** Item links of one function keyed by index, e.g. GetMerchantItemLink[index] or GetQuestItemLink.required[index]. */
function linkEntriesByIndex(session: SessionRecord, functionName: string, ...prefix: string[]): FunctionStreamEntry[] {
  let root: unknown = session.functions[functionName];
  for (const key of prefix) root = root && !Array.isArray(root) ? (root as Record<string, unknown>)[key] : undefined;
  if (!root || Array.isArray(root) || typeof root !== "object") return [];
  return Object.keys(root).flatMap((index) => getStream(session, functionName, ...prefix, index) ?? []);
}

/**
 * Required items of a quest's turn-in window (with the quest from GetQuestID)
 * and items a merchant sells, e.g. vendor-bought objectives like Empty Vial.
 */
function collectLinkEvidence(session: SessionRecord): Evidence[] {
  const evidence: Evidence[] = [];
  for (const entry of linkEntriesByIndex(session, "GetQuestItemLink", "required")) {
    const parsed = typeof entry.v === "string" ? parseItemLink(entry.v) : null;
    if (!parsed) continue;
    evidence.push({
      kind: "item",
      name: parsed.name,
      id: parsed.itemID,
      preferredFor: () => false,
      startsQuestId: null,
      requiredForQuestId: questIdAt(session, entry.t),
    });
  }
  for (const entry of linkEntriesByIndex(session, "GetMerchantItemLink")) {
    const parsed = typeof entry.v === "string" ? parseItemLink(entry.v) : null;
    if (!parsed) continue;
    evidence.push({
      kind: "item",
      name: parsed.name,
      id: parsed.itemID,
      preferredFor: () => false,
      startsQuestId: null,
      requiredForQuestId: null,
    });
  }
  return evidence;
}

/** Normalized names of the NPCs the player targeted, moused over or talked to in the session. */
export function observedNpcNames(session: SessionRecord): Set<string> {
  return new Set(
    collectUnitEvidence(session, [...UNIT_EVIDENCE_TOKENS, "mouseover"])
      .filter((evidence) => evidence.kind === "npc")
      .map((evidence) => normalizeName(evidence.name)),
  );
}

/** Whether a monster objective's text names one of `npcNames`, also without a trailing past-tense verb. */
export function monsterObjectiveNamesNpc(npcNames: Set<string>, text: string): boolean {
  const name = objectiveName(text, "monster");
  if (name === null) return false;
  const shortName = nameWithoutTrailingVerb(name, "monster");
  return npcNames.has(normalizeName(name)) || (shortName !== null && npcNames.has(normalizeName(shortName)));
}

const UNIT_EVIDENCE_TOKENS = ["target", "npc", "questnpc"];

function collectUnitEvidence(session: SessionRecord, tokens: readonly string[] = UNIT_EVIDENCE_TOKENS): Evidence[] {
  const evidence: Evidence[] = [];
  for (const token of tokens) {
    const guidStream = getStream(session, "UnitGUID", token);
    if (!guidStream) continue;

    for (const entry of guidStream) {
      if (typeof entry.v !== "string") continue;
      const parsed = parseGuid(entry.v);
      if (!parsed?.id || (parsed.kind !== "npc" && parsed.kind !== "object")) continue;

      const name = unitNameAt(session, token, entry.t);
      if (!name) continue;

      const dialogQuestId = questIdAt(session, entry.t);
      evidence.push({
        kind: parsed.kind === "npc" ? "npc" : "object",
        name,
        id: parsed.id,
        preferredFor: (questId) => dialogQuestId === questId,
        startsQuestId: null,
        requiredForQuestId: null,
      });
    }
  }
  return evidence;
}

/**
 * Find the best evidence match by exact normalized name, ranked: items the
 * quest's turn-in window requires, then preferred evidence (see
 * `Evidence.preferredFor`), then other evidence, then items that
 * start the quest. Starter items stay eligible since some quests ask to bring
 * back the very item that started them. Remaining ties go to the lowest id.
 */
function candidateForObjective(objective: { kind: ObjectiveKind; name: string }, evidence: Evidence[], questId: number): number | null {
  let best: { id: number; rank: number } | null = null;

  const evidenceKind = objective.kind === "item" ? "item" : objective.kind === "monster" ? "npc" : "object";
  const wantedName = normalizeName(objective.name);
  for (const item of evidence) {
    if (item.kind !== evidenceKind) continue;
    if (normalizeName(item.name) !== wantedName) continue;

    const rank = item.requiredForQuestId === questId ? 3 : item.preferredFor(questId) ? 2 : item.startsQuestId === questId ? 0 : 1;
    if (!best || rank > best.rank || (rank === best.rank && item.id < best.id)) {
      best = { id: item.id, rank };
    }
  }

  return best?.id ?? null;
}

// Talk objectives are "monster" objectives credited by talking to an NPC, e.g. "0/1 Speak with
// Elrick and learn more" or "0/1 Elder Mistpaw met". Their text is no NPC name. When it has the
// full name (two or more words) of an NPC seen in the session before the completion ("Listen to
// Rathiril Sunlance"), that NPC is matched: a quest giver can speak for a while after the quest
// was accepted. Otherwise the NPC is the
// one the player had the mouse over (or targeted, or talked to) right before the objective
// completed whose name shares the most words with the text. On real traces, that NPC is recorded
// mostly within 8 seconds before the completion, but up to 20 seconds when the dialog was read.
const TALK_OBJECTIVES: Array<[pattern: RegExp, icon: CreatureIcon]> = [
  [/^listen to /i, "event"],
  [/^(speak|talk) (with|to) |^report (back )?to |^meet |^return to |\smet$/i, "talk"],
];
const TALK_TOKENS = ["mouseover", "target", "npc", "questnpc"];
/** Longest time (seconds) between the NPC being seen and the talk objective completing. */
const TALK_WINDOW_SECONDS = 30;
const NAME_STOPWORDS = new Set(["the", "of", "and"]);

/** The map icon of a talk objective, or null when the objective text is no talk objective. */
export function talkObjectiveIcon(name: string): CreatureIcon | null {
  return TALK_OBJECTIVES.find(([pattern]) => pattern.test(name))?.[1] ?? null;
}

function nameWords(text: string): string[] {
  return text
    .toLocaleLowerCase()
    .split(/[^\p{L}'-]+/u)
    .filter((word) => word.length >= 3 && !NAME_STOPWORDS.has(word));
}

interface NpcSighting {
  id: number;
  name: string;
  t: number;
}

/** Every NPC recorded on the talk tokens in the session, with when it was recorded. */
function npcSightings(session: SessionRecord): NpcSighting[] {
  const sightings: NpcSighting[] = [];
  for (const token of TALK_TOKENS) {
    for (const entry of getStream(session, "UnitGUID", token) ?? []) {
      if (typeof entry.v !== "string") continue;
      const parsed = parseGuid(entry.v);
      if (!parsed?.id || parsed.kind !== "npc") continue;
      const name = unitNameAt(session, token, entry.t);
      if (name) sightings.push({ id: parsed.id, name, t: entry.t });
    }
  }
  return sightings;
}

/**
 * The NPC with the longest name of two or more words that `text` has in full, among the
 * sightings up to `until`; of NPCs sharing that name, the one seen last. One-word names
 * ("Peasant", "Guard") are too generic to be matched without the time window.
 */
function npcNamedIn(sightings: NpcSighting[], text: string, until: number): { id: number; name: string } | null {
  const normalized = ` ${nameWords(text).join(" ")} `;
  let best: (NpcSighting & { length: number }) | null = null;
  for (const sighting of sightings) {
    if (sighting.t > until) continue;
    const words = nameWords(sighting.name);
    if (words.length < 2 || !normalized.includes(` ${words.join(" ")} `)) continue;
    const length = words.join(" ").length;
    if (!best || length > best.length || (length === best.length && sighting.t > best.t)) best = { ...sighting, length };
  }
  return best && { id: best.id, name: best.name };
}

/** The NPC seen between `from` and `to` whose name shares the most words with `text`; the latest on ties. */
function talkPartner(sightings: NpcSighting[], text: string, from: number, to: number): { id: number; name: string } | null {
  const textWords = new Set(nameWords(text));
  let best: (NpcSighting & { score: number }) | null = null;
  for (const sighting of sightings) {
    if (sighting.t < from || sighting.t > to) continue;
    const score = nameWords(sighting.name).filter((word) => textWords.has(word)).length;
    if (score === 0) continue;
    if (!best || score > best.score || (score === best.score && sighting.t > best.t)) best = { ...sighting, score };
  }
  return best && { id: best.id, name: best.name };
}

/** Talk objectives of one quest's objective stream, by their text without progress, matched at their completion. */
function talkObjectiveMatches(
  session: SessionRecord,
  stream: FunctionStreamEntry[],
  sessionNpcs: () => NpcSighting[],
): Map<string, { id: number; name: string; icon: CreatureIcon }> {
  const matches = new Map<string, { id: number; name: string; icon: CreatureIcon }>();
  const previous = new Map<string, { finished: boolean; t: number }>();
  for (const entry of stream) {
    const locale = getLocaleAt(session, entry.t);
    if (locale !== null && locale !== "enUS") continue;
    for (const objective of readObjectiveList(entry.v)) {
      if (!isRawObjective(objective) || objective.type !== "monster" || objective.numRequired !== 1) continue;
      if (typeof objective.text !== "string" || objective.text.includes(REDACTED_NAME)) continue;
      const name = stripObjectiveProgress(objective.text).trim();
      const icon = talkObjectiveIcon(name);
      if (!icon) continue;

      const finished = objective.finished === true;
      const before = previous.get(name);
      previous.set(name, { finished, t: entry.t });
      if (!finished || before?.finished !== false || matches.has(name)) continue;
      const sightings = sessionNpcs();
      const partner =
        npcNamedIn(sightings, name, entry.t + 1) ?? talkPartner(sightings, name, Math.max(before.t, entry.t - TALK_WINDOW_SECONDS), entry.t + 1);
      if (partner) matches.set(name, { ...partner, icon });
    }
  }
  return matches;
}

export const observeObjectives: FieldObserver<ObjectiveMatch[]> = (session) => {
  const observations: Observation<ObjectiveMatch[]>[] = [];
  const itemEvidence = [...collectItemEvidence(session), ...collectLinkEvidence(session)];
  const unitEvidence = collectUnitEvidence(session);
  let sightings: NpcSighting[] | undefined;
  const allSessionNpcs = () => (sightings ??= npcSightings(session));

  const objectivesRoot = session.functions["C_QuestLog.GetQuestObjectives"];
  if (!objectivesRoot || Array.isArray(objectivesRoot)) return observations;

  for (const questIdKey of getParamKeys(objectivesRoot)) {
    const questID = Number(questIdKey);
    if (!Number.isFinite(questID)) continue;

    const stream = getStream(session, "C_QuestLog.GetQuestObjectives", questIdKey) ?? [];
    const talkMatches = talkObjectiveMatches(session, stream, allSessionNpcs);
    for (const entry of stream) {
      const locale = getLocaleAt(session, entry.t);
      // Older traces may not contain GetLocale. Explicit non-enUS sessions are
      // still rejected; absent locale is treated as the legacy enUS default.
      if (locale !== null && locale !== "enUS") continue;

      const objectiveList = readObjectiveList(entry.v);
      const matches: ObjectiveMatch[] = [];

      for (const [index, rawObjective] of objectiveList.entries()) {
        if (!isRawObjective(rawObjective)) continue;
        const kind = objectiveKind(rawObjective.type);
        const text = typeof rawObjective.text === "string" ? rawObjective.text : null;
        if (kind === "reputation") {
          const reputation = text ? parseReputationObjective(text) : null;
          if (text && reputation) matches.push({ kind, name: text, text, id: reputation.faction, value: reputation.value, index });
          continue;
        }
        const name = kind && text ? objectiveName(text, kind) : null;
        if (!kind || !text || !name) continue;

        const source = kind === "item" ? itemEvidence : unitEvidence;
        const id = candidateForObjective({ kind, name }, source, questID);
        if (id !== null) {
          matches.push({ kind, name, text, id, index });
          continue;
        }
        const shortName = nameWithoutTrailingVerb(name, kind);
        const shortId = shortName ? candidateForObjective({ kind, name: shortName }, source, questID) : null;
        if (shortName && shortId !== null) {
          matches.push({ kind, name: shortName, text, id: shortId, index });
          continue;
        }
        const talk = kind === "monster" ? talkMatches.get(stripObjectiveProgress(text).trim()) : undefined;
        if (talk) matches.push({ kind, name: talk.name, text, id: talk.id, index, icon: talk.icon });
      }

      if (matches.length > 0) {
        observations.push({
          entityId: questID,
          value: matches,
          confidence: "low",
          provenance: { session: sessionLabel(session), t: entry.t },
        });
      }
    }
  }

  return observations;
};
