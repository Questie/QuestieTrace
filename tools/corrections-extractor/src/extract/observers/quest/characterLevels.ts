// Race and class of the characters played at each level: how common each race and class is at
// a quest's level, against which observers/quest/questCharacters.ts tells a race or class that
// never saw the quest from one that may not take it.
//
// entityId: the character's level; value: [raceId, classId], once per level the session's
// UnitLevel("player") stream had.

import { getStream } from "../../../core/emulator";
import { sessionLabel, type FieldObserver, type Observation } from "../../observation";
import { playerCharacterAt } from "../../probes";
import type { CharacterValue } from "./questCharacters";

export const observeCharacterLevels: FieldObserver<CharacterValue> = (session) => {
  const observations: Observation<CharacterValue>[] = [];
  const seen = new Set<number>();
  for (const entry of getStream(session, "UnitLevel", "player") ?? []) {
    const level = entry.v;
    if (typeof level !== "number" || !Number.isInteger(level) || level <= 0 || seen.has(level)) continue;
    const character = playerCharacterAt(session, entry.t);
    if (!character) continue;
    seen.add(level);
    observations.push({ entityId: level, value: character, confidence: "high", provenance: { session: sessionLabel(session), t: entry.t } });
  }
  return observations;
};
