// Race and class of the characters that saw a quest, for questKeys.requiredRaces and
// questKeys.requiredClasses (Questie fields 6 and 7). A quest is only offered to, accepted,
// carried or turned in by characters that may take it, so every sighting proves its race and
// class allowed. Merged against the race and class shares of all characters at the quest's
// level (observers/quest/characterLevels.ts).
//
// value: [raceId, classId] of UnitRace/UnitClass("player"), once per quest and session.

import { sessionLabel, type FieldObserver, type Observation } from "../../observation";
import { playerCharacterAt } from "../../probes";
import { questSightings } from "./requiredRaces";

export type CharacterValue = [raceId: number, classId: number];

export const observeQuestCharacters: FieldObserver<CharacterValue> = (session) => {
  const observations: Observation<CharacterValue>[] = [];
  const seen = new Set<number>();
  for (const { questID, t } of questSightings(session)) {
    if (seen.has(questID)) continue;
    const character = playerCharacterAt(session, t);
    if (!character) continue;
    seen.add(questID);
    observations.push({ entityId: questID, value: character, confidence: "high", provenance: { session: sessionLabel(session), t } });
  }
  return observations;
};
