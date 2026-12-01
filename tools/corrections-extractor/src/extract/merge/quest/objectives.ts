// questKeys.objectives - Questie field 10. Observed in observers/quest/objectives.ts.

import type { Observation } from "../../observation";
import { stripObjectiveProgress, talkObjectiveIcon, type CreatureIcon, type ObjectiveKind, type ObjectiveMatch } from "../../observers/quest/objectives";

// Questie questKeys.objectives positional indices
// {creatureObjective, objectObjective, itemObjective, reputationObjective,
// killCreditObjective, spellObjective}. Only these three of the six positions
// are ever populated.
export const CREATURE_OBJECTIVE_INDEX = 1;
export const OBJECT_OBJECTIVE_INDEX = 2;
export const ITEM_OBJECTIVE_INDEX = 3;
export const REPUTATION_OBJECTIVE_INDEX = 4;

/**
 * Positional Questie objectives table: {1: creatures, 2: objects, 3: items, 4: {faction, value}}, plus
 * the map icon of the creatures matched by talk objectives.
 */
export type QuestObjectivesValue = Partial<
  Record<typeof CREATURE_OBJECTIVE_INDEX | typeof OBJECT_OBJECTIVE_INDEX | typeof ITEM_OBJECTIVE_INDEX, number[]>
> & { [REPUTATION_OBJECTIVE_INDEX]?: [faction: number, value: number]; creatureIcons?: Record<number, CreatureIcon> };

/** Objectives that have the player watch something happen, which get the event icon like "Listen to". */
const WATCH_OBJECTIVE = /^(watch|observe|witness) /i;
/** Objectives won by talking someone round, which get the talk icon: "Recruit 5 Ogre Miners" is "Ogre Miners recruited". */
const PERSUADE_OBJECTIVE = /^(recruit|convince|persuade) |\s(recruited|convinced|persuaded)$/i;
/** Kill objectives, which keep Questie's default kill icon. */
const KILL_OBJECTIVE = /^(kill|slay|destroy|defeat) |\s(slain|killed|destroyed|defeated)$/i;

/**
 * The map icon of a creature matched by an objective's progress: "talk" or "event" for talk
 * objectives and talking someone round, "event" for watching something, none for kills,
 * "interact" for every other action ("Pinto Horse", "Brie found").
 */
function progressIcon(text: string): CreatureIcon | undefined {
  const name = stripObjectiveProgress(text).trim();
  if (WATCH_OBJECTIVE.test(name)) return "event";
  if (PERSUADE_OBJECTIVE.test(name)) return "talk";
  return talkObjectiveIcon(name) ?? (KILL_OBJECTIVE.test(name) ? undefined : "interact");
}

const STOPWORDS = new Set(["the", "of", "and"]);
/** Last words of an objective text that are the done action: "Kodos Tamed", "Lost One slain". */
const PARTICIPLE = /(ed|slain|awoken|found|met|told|fed|taken|given|done|seen|beaten|broken|frozen|stolen|torn|chosen|shown|struck)$/i;

/** Lower-case words of three or more letters, without stopwords, a possessive "'s" and a plural "s". */
function words(text: string): string[] {
  return text
    .toLocaleLowerCase()
    .split(/[^\p{L}'-]+/u)
    .map((word) => word.replace(/'s$/, ""))
    .filter((word) => word.length >= 3 && !STOPWORDS.has(word))
    .map((word) => (word.length > 3 && word.endsWith("s") && !word.endsWith("ss") ? word.slice(0, -1) : word));
}

/**
 * Whether the NPC a progress match names can be what the objective is about. The observer takes the
 * NPC interacted with that shares most name words with the text, which can be one only standing near
 * the real target ("Tarantula Egg destroyed" while a Greater Tarantula was targeted). So at least half
 * of the NPC's name must be in the text, or its last word, which is the name after a title ("Confront
 * Lorthuna" for High Priestess Lorthuna); and in a text naming a thing and what was done to it
 * ("<thing> <done>"), the thing's last word must be in the NPC's name.
 */
function plausibleProgressMatch(text: string, npcName: string): boolean {
  const name = stripObjectiveProgress(text).trim();
  const textWords = new Set(words(name));
  const npcNameWords = words(npcName);
  const npcWords = new Set(npcNameWords);
  if (npcWords.size === 0) return false;
  const shared = [...npcWords].filter((word) => textWords.has(word)).length;
  if (shared * 2 < npcWords.size && !textWords.has(npcNameWords[npcNameWords.length - 1])) return false;
  const parts = name.split(/\s+/);
  if (parts.length < 2 || !PARTICIPLE.test(parts[parts.length - 1])) return true;
  const thing = words(parts.slice(0, -1).join(" ")).at(-1);
  return thing !== undefined && npcWords.has(thing);
}

/** Merge matched objectives across observations into Questie's positional buckets. */
export function mergeQuestObjectives(observations: Observation<ObjectiveMatch[]>[]): QuestObjectivesValue {
  // Order by the objective's index in the C_QuestLog.GetQuestObjectives result,
  // since unmatched objectives leave gaps in each observation's match list.
  // Different observations may resolve the same objective slot to different
  // ids (e.g. several creatures sharing a name), so each slot is reduced to a
  // single id: the one matched in the most sessions, lowest id on ties.
  const sessionsBySlot: Record<Exclude<ObjectiveKind, "reputation">, Map<number, Map<number, Set<number | string>>>> = {
    monster: new Map(),
    object: new Map(),
    item: new Map(),
  };
  const reputationSessions = new Map<string, { pair: [number, number]; sessions: Set<number | string> }>();
  const icons = new Map<number, CreatureIcon>();
  for (const observation of observations) {
    for (const match of observation.value) {
      if (match.progress && !plausibleProgressMatch(match.text, match.name)) continue;
      const icon = match.progress ? progressIcon(match.text) : undefined;
      if (icon) icons.set(match.id, icon);
      if (match.kind === "reputation") {
        const key = `${match.id}:${match.value}`;
        const entry = reputationSessions.get(key) ?? { pair: [match.id, match.value ?? 0], sessions: new Set() };
        entry.sessions.add(observation.provenance.sessionKey ?? observation.provenance.session);
        reputationSessions.set(key, entry);
        continue;
      }
      const slots = sessionsBySlot[match.kind];
      const candidates = slots.get(match.index) ?? new Map<number, Set<number | string>>();
      const sessions = candidates.get(match.id) ?? new Set<number | string>();
      sessions.add(observation.provenance.sessionKey ?? observation.provenance.session);
      candidates.set(match.id, sessions);
      slots.set(match.index, candidates);
    }
  }

  const pick = (candidates: Map<number, Set<number | string>>) =>
    [...candidates].sort((a, b) => b[1].size - a[1].size || a[0] - b[0])[0][0];

  const ordered = (kind: Exclude<ObjectiveKind, "reputation">) => {
    const ids = [...sessionsBySlot[kind]].sort((a, b) => a[0] - b[0]).map(([, candidates]) => pick(candidates));
    return [...new Set(ids)];
  };

  const creatures = ordered("monster");
  const objects = ordered("object");
  const items = ordered("item");

  const value: QuestObjectivesValue = {};
  if (creatures.length > 0) value[CREATURE_OBJECTIVE_INDEX] = creatures;
  if (objects.length > 0) value[OBJECT_OBJECTIVE_INDEX] = objects;
  if (items.length > 0) value[ITEM_OBJECTIVE_INDEX] = items;
  const reputation = [...reputationSessions.values()].sort(
    (a, b) => b.sessions.size - a.sessions.size || a.pair[0] - b.pair[0] || a.pair[1] - b.pair[1],
  )[0];
  if (reputation) value[REPUTATION_OBJECTIVE_INDEX] = reputation.pair;
  const creatureIcons = Object.fromEntries(creatures.filter((id) => icons.has(id)).map((id) => [id, icons.get(id)!]));
  if (Object.keys(creatureIcons).length > 0) value.creatureIcons = creatureIcons;
  return value;
}
