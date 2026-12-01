// questKeys.objectives - Questie field 10. Observed in observers/quest/objectives.ts.

import type { Observation } from "../../observation";
import { stripObjectiveProgress, talkObjectiveIcon, type CreatureIcon, type ObjectiveKind, type ObjectiveMatch } from "../../observers/quest/objectives";

// Questie questKeys.objectives positional indices
// {creatureObjective, objectObjective, itemObjective, reputationObjective,
// killCreditObjective, spellObjective}. The spell position is never populated.
export const CREATURE_OBJECTIVE_INDEX = 1;
export const OBJECT_OBJECTIVE_INDEX = 2;
export const ITEM_OBJECTIVE_INDEX = 3;
export const REPUTATION_OBJECTIVE_INDEX = 4;
export const KILL_CREDIT_OBJECTIVE_INDEX = 5;

/** The map icon of an objective: Questie's ICON_TYPE_<icon>. */
export type ObjectiveIcon = CreatureIcon | "slay";

/** One objective credited by any of several NPCs: Questie's {{ids}, baseId, nil, icon}. */
export interface KillCredit {
  ids: number[];
  /** The NPC most characters progressed the objective with. */
  baseId: number;
  icon?: ObjectiveIcon;
}

/** The NPCs a kill credit was built from, for review (output/killCredit-review.json). */
export interface KillCreditReview {
  /** Position of the objective in the quest log. */
  index: number;
  text: string;
  kept: Array<{ id: number; name: string; contributors: number }>;
  dropped: Array<{ id: number; name: string; contributors: number }>;
}

/**
 * Positional Questie objectives table: {1: creatures, 2: objects, 3: items, 4: {faction, value},
 * 5: kill credits}, plus the map icon of the creatures matched by an objective's progress, and the
 * NPCs behind each kill credit for review (not exported).
 */
export type QuestObjectivesValue = Partial<Record<typeof CREATURE_OBJECTIVE_INDEX | typeof OBJECT_OBJECTIVE_INDEX | typeof ITEM_OBJECTIVE_INDEX, number[]>> & {
  [REPUTATION_OBJECTIVE_INDEX]?: [faction: number, value: number];
  [KILL_CREDIT_OBJECTIVE_INDEX]?: KillCredit[];
  creatureIcons?: Record<number, CreatureIcon>;
  killCreditReview?: KillCreditReview[];
};

/**
 * Share of the most common NPC's contributors an NPC needs to be part of a kill credit. A stopgap:
 * an NPC targeted right after the one that made the objective progress is sometimes taken for it,
 * and rare NPCs that do credit the objective are left out with them.
 */
const KILL_CREDIT_MIN_SHARE = 0.25;

/**
 * Share of the contributors who completed an objective that its progress matches must account for.
 * Below it, the NPC was only by chance the one targeted (92872: 3 of 234 had a Stromgarde Cavalryman
 * targeted when they threw the pouch), or the objective is an event few happen to have a target for.
 */
const PROGRESS_MIN_EXPLAINED = 0.2;
/** Contributors a progress-matched objective needs when how many completed it is not known. */
const PROGRESS_MIN_CONTRIBUTORS = 5;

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
/**
 * Words of an objective text that are the done action, when last or followed by a preposition:
 * "Kodos Tamed", "Pouch thrown into the sea". Elsewhere such a word is an adjective ("the Striped Frostsaber").
 */
const PARTICIPLE = /(ed|slain|awoken|found|met|told|fed|taken|given|done|seen|beaten|broken|frozen|stolen|torn|chosen|shown|struck|thrown)$/i;

/** A word after an article is a noun, not the done action: "Bring the Seed to Tharnariun". */
const ARTICLES = new Set(["the", "a", "an"]);
const PREPOSITIONS = new Set(["to", "on", "onto", "into", "in", "at", "with", "by", "from", "for", "behind", "under", "near", "over", "inside", "upon"]);
/** Share of the completions of its objective an NPC named only partly after what was done must explain. */
const PARTLY_NAMED_MIN_EXPLAINED = 0.5;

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
 * Whether the NPC a progress match names can be what the objective is about: "strong" when its
 * name says so, "weak" when it only might, false when not. The observer takes the NPC interacted
 * with that shares most name words with the text, which can be one only standing near the real
 * target ("Tarantula Egg destroyed" while a Greater Tarantula was targeted). So at least half of the
 * NPC's name must be in the text, or its last word, which is the name after a title ("Confront
 * Lorthuna" for High Priestess Lorthuna). In a text naming a thing and what was done to it ("<thing>
 * <done> [to/on/with ...]"), the NPC must be the thing (its last word is in the NPC's name) or be
 * named in full after what was done ("Poultice Delivered to Maruke"). An NPC whose name only starts
 * with the words after it is weak: "to Enho" names Enho Runehoof, but "to Dun Garok" names a place
 * Dun Garok Mountaineers stand at; only how many completions it explains tells them apart.
 */
function progressMatchStrength(text: string, npcName: string): "strong" | "weak" | false {
  const name = stripObjectiveProgress(text).trim();
  const textWords = new Set(words(name));
  const npcNameWords = words(npcName);
  const npcWords = new Set(npcNameWords);
  if (npcWords.size === 0) return false;
  const shared = [...npcWords].filter((word) => textWords.has(word)).length;
  if (shared * 2 < npcWords.size && !textWords.has(npcNameWords[npcNameWords.length - 1])) return false;
  const parts = name.split(/\s+/);
  const done = parts.findIndex(
    (part, i) =>
      i > 0 &&
      !ARTICLES.has(parts[i - 1].toLocaleLowerCase()) &&
      PARTICIPLE.test(part) &&
      (i === parts.length - 1 || PREPOSITIONS.has(parts[i + 1].toLocaleLowerCase())),
  );
  if (done < 0) return "strong";
  const thing = words(parts.slice(0, done).join(" ")).at(-1);
  if (thing !== undefined && npcWords.has(thing)) return "strong";
  const after = words(parts.slice(done + 1).join(" "));
  if (` ${after.join(" ")} `.includes(` ${npcNameWords.join(" ")} `)) return "strong";
  const startsWithAfter = after.length > 0 && after.length < npcNameWords.length && after.every((word, i) => npcNameWords[i] === word);
  return startsWithAfter ? "weak" : false;
}

/**
 * Whether the objective names the NPC as what it is done to, not only a place or something near it:
 * "Recruit the Windshapers" names Windshaper Shamans, "Confront Lorthuna" High Priestess Lorthuna,
 * "Find Shaw's Agent in Theramore" no Theramore Guard. The words before the first preposition are
 * what the objective is about, or, in a text naming a thing and what was done to it, the thing.
 */
function namesNpc(text: string, npcName: string): boolean {
  const parts = stripObjectiveProgress(text).trim().split(/\s+/);
  const done = parts.findIndex(
    (part, i) =>
      i > 0 &&
      !ARTICLES.has(parts[i - 1].toLocaleLowerCase()) &&
      PARTICIPLE.test(part) &&
      (i === parts.length - 1 || PREPOSITIONS.has(parts[i + 1].toLocaleLowerCase())),
  );
  const preposition = parts.findIndex((part, i) => i > 0 && PREPOSITIONS.has(part.toLocaleLowerCase()));
  const end = done >= 0 ? done : preposition >= 0 ? preposition : parts.length;
  const npcWords = new Set(words(npcName));
  return words(parts.slice(0, end).join(" ")).some((word) => npcWords.has(word));
}

/** Distinct words of an NPC's name that are in the objective text. */
function sharedWords(text: string, npcName: string): number {
  const textWords = new Set(words(stripObjectiveProgress(text)));
  return new Set(words(npcName).filter((word) => textWords.has(word))).size;
}

interface Candidate {
  name: string;
  /** Only named partly after what the objective did (see progressMatchStrength). */
  weak: boolean;
  /** Matched by its name. */
  exact: boolean;
  /** Matched by the objective's progress. */
  progressed: boolean;
  sessions: Set<number | string>;
  contributors: Set<number | string>;
}

/**
 * The creatures an objective progressed with that are what it is about, most contributors first
 * (several make a kill credit), and those left out: weak ones explaining too few completions,
 * ones sharing fewer of its words than others, and ones below a quarter of the most common one's
 * contributors. Undefined when those left explain too few completions.
 * @param completed contributors who completed the objective, when known
 */
function progressCandidates(
  candidates: Map<number, Candidate>,
  text: string,
  completed: number | undefined,
): { kept: Array<[number, Candidate]>; dropped: Array<[number, Candidate]> } | undefined {
  candidates = new Map(candidates);
  for (const [id, candidate] of candidates) {
    if (candidate.weak && (completed === undefined || candidate.contributors.size < completed * PARTLY_NAMED_MIN_EXPLAINED)) candidates.delete(id);
  }
  if (candidates.size === 0) return undefined;
  // NPCs standing among the ones the objective is about share fewer of its words (94888: Rog'mar
  // Scouts among the Farholde Scouts to rescue).
  const mostShared = Math.max(...[...candidates.values()].map((candidate) => sharedWords(text, candidate.name)));
  const lessShared = [...candidates].filter(([, candidate]) => sharedWords(text, candidate.name) < mostShared);
  for (const [id] of lessShared) candidates.delete(id);
  // An NPC the objective names is trusted however few completions it explains; one it does not
  // must explain enough of them on its own.
  if (completed !== undefined && [...candidates.values()].some((candidate) => namesNpc(text, candidate.name))) {
    for (const [id, candidate] of candidates) {
      if (!namesNpc(text, candidate.name) && candidate.contributors.size < completed * PROGRESS_MIN_EXPLAINED) candidates.delete(id);
    }
  }
  const ranked = [...candidates].sort((a, b) => b[1].contributors.size - a[1].contributors.size || a[0] - b[0]);
  const most = ranked[0][1].contributors.size;
  const kept = ranked.filter(([, candidate]) => candidate.contributors.size >= most * KILL_CREDIT_MIN_SHARE);
  // What is exported must explain the completions, not what was left out.
  const contributors = new Set(kept.flatMap(([, candidate]) => [...candidate.contributors])).size;
  const named = kept.some(([, candidate]) => namesNpc(text, candidate.name));
  if (completed === undefined ? contributors < PROGRESS_MIN_CONTRIBUTORS : !named && contributors < completed * PROGRESS_MIN_EXPLAINED) return undefined;
  const dropped = [...ranked.slice(kept.length), ...lessShared].sort((a, b) => b[1].contributors.size - a[1].contributors.size || a[0] - b[0]);
  return { kept, dropped };
}

/**
 * Merge matched objectives across observations into Questie's positional buckets.
 * @param completions contributors who completed an objective, by its text without progress: known
 *   for objectives completed by a single credit, from their triggerEnd observations.
 */
export function mergeQuestObjectives(observations: Observation<ObjectiveMatch[]>[], completions: Map<string, number> = new Map()): QuestObjectivesValue {
  // Order by the objective's index in the C_QuestLog.GetQuestObjectives result,
  // since unmatched objectives leave gaps in each observation's match list.
  // Different observations may resolve the same objective slot to different
  // ids (e.g. several creatures sharing a name), so a slot matched by name is
  // reduced to a single id: the one matched in the most sessions, lowest id on
  // ties. A slot matched by its progress keeps every NPC that made it progress
  // often enough: with several, it is one objective credited by any of them.
  const candidatesBySlot: Record<Exclude<ObjectiveKind, "reputation">, Map<number, Map<number, Candidate>>> = {
    monster: new Map(),
    object: new Map(),
    item: new Map(),
  };
  const progressSlots = new Map<number, string>();
  const reputationSessions = new Map<string, { pair: [number, number]; sessions: Set<number | string> }>();
  for (const observation of observations) {
    const session = observation.provenance.sessionKey ?? observation.provenance.session;
    const contributor = observation.provenance.contributorId ?? `session:${session}`;
    for (const match of observation.value) {
      const strength = match.progress ? progressMatchStrength(match.text, match.name) : "strong";
      if (!strength) continue;
      if (match.kind === "reputation") {
        const key = `${match.id}:${match.value}`;
        const entry = reputationSessions.get(key) ?? { pair: [match.id, match.value ?? 0], sessions: new Set() };
        entry.sessions.add(session);
        reputationSessions.set(key, entry);
        continue;
      }
      if (match.progress) progressSlots.set(match.index, stripObjectiveProgress(match.text).trim());
      const slots = candidatesBySlot[match.kind];
      const candidates = slots.get(match.index) ?? new Map<number, Candidate>();
      const candidate = candidates.get(match.id) ?? {
        name: match.name,
        weak: strength === "weak",
        exact: false,
        progressed: false,
        sessions: new Set(),
        contributors: new Set(),
      };
      if (match.progress) candidate.progressed = true;
      else candidate.exact = true;
      candidate.sessions.add(session);
      candidate.contributors.add(contributor);
      candidates.set(match.id, candidate);
      slots.set(match.index, candidates);
    }
  }

  const pick = (candidates: Map<number, Candidate>) => [...candidates].sort((a, b) => b[1].sessions.size - a[1].sessions.size || a[0] - b[0])[0][0];

  const killCredits: KillCredit[] = [];
  const killCreditReview: KillCreditReview[] = [];
  const creatureSlots: Array<{ id: number; icon?: CreatureIcon }> = [];
  for (const [index, candidates] of [...candidatesBySlot.monster].sort((a, b) => a[0] - b[0])) {
    const text = progressSlots.get(index);
    if (text === undefined) {
      creatureSlots.push({ id: pick(candidates) });
      continue;
    }
    // Creatures matched by their name are what the objective is about whatever its progress shows;
    // those its progress made must pass progressCandidates.
    const exact = new Map([...candidates].filter(([, candidate]) => candidate.exact));
    const progressed = progressCandidates(new Map([...candidates].filter(([, candidate]) => candidate.progressed)), text, completions.get(text));
    const icon = progressIcon(text);
    if (exact.size > 0 && (progressed?.kept.length ?? 0) < 2) {
      creatureSlots.push({ id: pick(new Map([...exact, ...(progressed?.kept ?? [])])), ...(icon && { icon }) });
      continue;
    }
    if (!progressed) continue;
    const dropped = progressed.dropped.filter(([id]) => !exact.has(id));
    // Creatures matched by name are part of a kill credit next to those its progress made.
    const kept = [...progressed.kept, ...[...exact].filter(([id]) => !progressed.kept.some(([keptId]) => keptId === id))];
    if (kept.length === 1) {
      creatureSlots.push({ id: kept[0][0], ...(icon && { icon }) });
      continue;
    }
    const entry = ([id, candidate]: [number, Candidate]) => ({ id, name: candidate.name, contributors: candidate.contributors.size });
    const creditIcon = KILL_OBJECTIVE.test(text) ? "slay" : icon;
    killCredits.push({ ids: kept.map(([id]) => id).sort((a, b) => a - b), baseId: kept[0][0], ...(creditIcon && { icon: creditIcon }) });
    killCreditReview.push({ index, text, kept: kept.map(entry), dropped: dropped.map(entry) });
  }

  const ordered = (kind: "object" | "item") => {
    const ids = [...candidatesBySlot[kind]].sort((a, b) => a[0] - b[0]).map(([, candidates]) => pick(candidates));
    return [...new Set(ids)];
  };

  const creatures = [...new Set(creatureSlots.map(({ id }) => id))];
  const objects = ordered("object");
  const items = ordered("item");

  const value: QuestObjectivesValue = {};
  if (creatures.length > 0) value[CREATURE_OBJECTIVE_INDEX] = creatures;
  if (objects.length > 0) value[OBJECT_OBJECTIVE_INDEX] = objects;
  if (items.length > 0) value[ITEM_OBJECTIVE_INDEX] = items;
  const reputation = [...reputationSessions.values()].sort((a, b) => b.sessions.size - a.sessions.size || a.pair[0] - b.pair[0] || a.pair[1] - b.pair[1])[0];
  if (reputation) value[REPUTATION_OBJECTIVE_INDEX] = reputation.pair;
  if (killCredits.length > 0) {
    value[KILL_CREDIT_OBJECTIVE_INDEX] = killCredits;
    value.killCreditReview = killCreditReview;
  }
  const icons = new Map<number, CreatureIcon>();
  for (const { id, icon } of creatureSlots) if (icon && !icons.has(id)) icons.set(id, icon);
  const creatureIcons = Object.fromEntries(icons);
  if (Object.keys(creatureIcons).length > 0) value.creatureIcons = creatureIcons;
  return value;
}
