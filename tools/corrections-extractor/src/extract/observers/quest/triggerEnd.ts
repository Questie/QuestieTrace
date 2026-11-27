// questKeys.triggerEnd - Questie field 9.
// type: table {text, {[zoneID] = {coordPair,...}}
//
// Event objectives are completed by the player in the world rather than by an
// entity interaction. C_QuestLog.GetQuestObjectives exposes their text and
// finished state; correlate a completed sample with the player's map position
// to obtain the location where the objective was completed. Samples repeat the
// finished state long after the actual completion, so a location is recorded
// only on an objective's incomplete->complete transition - or, when the
// objective is first seen already finished, on that first completed sample.
// That sample usually comes from the session start, so its position is where
// the player logged in: it gets low confidence and only counts for quests
// without an observed transition.
//
// Some objectives of type "monster" are credited without any NPC being
// interacted with (Blizzard uses invisible credit NPCs, e.g. "0/1 Pouch of Tomb
// Dust thrown into the sea behind Stromgarde"). Their name matches no NPC the
// player ever saw, so they are exported here too, at medium confidence. Only a
// single-credit objective (numRequired 1) that is seen turning finished counts:
// a first completed sample says nothing about where the player was. Talk
// objectives ("Speak with X", "Elder X met") are matched to their NPC in
// objectives.ts instead.

import { emulate, getParamKeys, getStream } from "../../../core/emulator";
import { getLocaleAt, playerPosAt, playerZoneAt, toQuestieMapPosition } from "../../probes";
import { sessionLabel, type Confidence, type FieldObserver, type Observation } from "../../observation";
import { REDACTED_NAME, monsterObjectiveNamesNpc, observedNpcNames, stripObjectiveProgress, talkObjectiveIcon } from "./objectives";

export type QuestTriggerEndValue = [text: string, locations: Record<number, Array<[number, number]>>];

interface RawObjective {
  type?: unknown;
  text?: unknown;
  finished?: unknown;
  numRequired?: unknown;
}

/** Texts with a redacted player name are not the objective's real text, and optional objectives are no trigger. */
function isTriggerText(text: string): boolean {
  return text.length > 0 && !text.includes(REDACTED_NAME) && !/\(optional\)$/i.test(text);
}

function readObjectiveList(value: unknown): RawObjective[] {
  const objectives = emulate(value);
  if (!Array.isArray(objectives)) return [];
  return objectives.filter(
    (objective): objective is RawObjective =>
      objective !== null && typeof objective === "object" && !Array.isArray(objective),
  );
}

export const observeTriggerEnd: FieldObserver<QuestTriggerEndValue> = (session) => {
  const observations: Observation<QuestTriggerEndValue>[] = [];
  const objectivesRoot = session.functions["C_QuestLog.GetQuestObjectives"];
  if (!objectivesRoot || Array.isArray(objectivesRoot)) return observations;
  let npcNames: Set<string> | undefined;

  for (const questIdKey of getParamKeys(objectivesRoot)) {
    const questID = Number(questIdKey);
    if (!Number.isFinite(questID)) continue;

    const stream = getStream(session, "C_QuestLog.GetQuestObjectives", questIdKey) ?? [];
    // Objective text -> finished state of the previous sample (undefined = not
    // sampled before). Repeated completed samples are stale re-reads, not
    // completions, so only the transition emits. A sample without a position
    // only records an unfinished state: a completion in it is left for the
    // next positioned sample to emit.
    const previousFinished = new Map<string, boolean | undefined>();
    const previousMonsterFinished = new Map<string, boolean | undefined>();

    for (const entry of stream) {
      const locale = getLocaleAt(session, entry.t);
      if (locale !== null && locale !== "enUS") continue;

      const zoneID = playerZoneAt(session, entry.t);
      const position = playerPosAt(session, entry.t);
      const positioned = zoneID !== null && position !== null;
      const emit = (text: string, confidence: Confidence) => {
        if (zoneID === null || position === null) return;
        const questiePosition = toQuestieMapPosition(position);
        observations.push({
          entityId: questID,
          value: [text, { [zoneID]: [[questiePosition.x, questiePosition.y]] }],
          confidence,
          provenance: { session: sessionLabel(session), t: entry.t },
        });
      };

      for (const objective of readObjectiveList(entry.v)) {
        if (objective.type === "monster") {
          if (objective.numRequired !== 1 || objective.finished === undefined || typeof objective.text !== "string") continue;
          const name = stripObjectiveProgress(objective.text).trim();
          if (!isTriggerText(name) || /\sslain$/i.test(name) || talkObjectiveIcon(name)) continue;

          const finished = objective.finished === true;
          if (finished && !positioned) continue;
          const wasFinished = previousMonsterFinished.get(name);
          previousMonsterFinished.set(name, finished);
          if (!finished || wasFinished !== false) continue;

          npcNames ??= observedNpcNames(session);
          if (monsterObjectiveNamesNpc(npcNames, objective.text)) continue;
          emit(name, "medium");
          continue;
        }
        if (objective.type !== "event" || objective.finished === undefined) continue;
        if (typeof objective.text !== "string") continue;
        const text = objective.text.trim();
        if (!isTriggerText(text)) continue;

        const finished = objective.finished === true;
        if (finished && !positioned) continue;
        const wasFinished = previousFinished.get(text);
        previousFinished.set(text, finished);

        if (!finished) continue;
        // Emit on the incomplete->complete transition, or on the first
        // completed sample when the objective was never seen incomplete
        // (e.g. the trace starts with the objective already finished).
        if (wasFinished === true) continue;
        emit(text, wasFinished === false ? "high" : "low");
      }
    }
  }

  return observations;
};
