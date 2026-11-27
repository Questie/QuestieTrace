// questKeys.triggerEnd - Questie field 9. Observed in observers/quest/triggerEnd.ts.

import { highestConfidence } from "../../aggregate";
import type { Observation } from "../../observation";
import type { QuestTriggerEndValue } from "../../observers/quest/triggerEnd";

/** A credited text counts as another objective when seen in at least 1 / MIN_OBJECTIVE_SHARE of the winner's samples. */
const MIN_OBJECTIVE_SHARE = 5;

function coordinateKey(position: [number, number]): string {
  return `${position[0]},${position[1]}`;
}

interface ZoneTally {
  count: number;
  latestT: number;
  coords: Map<string, { position: [number, number]; count: number; latestT: number }>;
}

/**
 * Merge repeated samples of the same completed event objective into Questie's
 * positional triggerEnd table.
 *
 * Questie's triggerEnd carries exactly one zone with exactly one coordinate
 * pair, so the merge always produces `[text, { [zone]: [[x, y]] }]`:
 *
 * 0. Only samples of the highest confidence are considered: event objectives
 *    seen completing beat credited monster objectives, and both beat event
 *    objectives first seen already completed (usually the login position).
 * 1. The text seen most often wins, ties going to the most recent sample.
 *    Credited monster objectives (medium confidence) are only exported when
 *    one objective was credited: with several, the single triggerEnd would
 *    leave the others out, so nothing is exported. Texts seen in fewer than
 *    a fifth of the winner's samples are typo variants, not other objectives.
 *    Only samples sharing the winning text are considered (same rule as
 *    before; the merge is still per-entity, so cross-quest text cannot leak).
 * 2. The zone is picked once for the whole merge: the quest's zoneOrSort zone
 *    (`preferredZone`, the AreaTable/QuestSort header Questie displays the
 *    quest under) wins when any sample observed it; otherwise the zone with
 *    the most observations, tie-broken by the most recent sample and then the
 *    lowest zone id for determinism.
 * 3. Within that zone, coordinate pairs are de-duplicated and the most
 *    frequently observed pair wins; ties break to the most recent sample.
 */
export function mergeQuestTriggerEnds(
  observations: Observation<QuestTriggerEndValue>[],
  preferredZone?: number,
): QuestTriggerEndValue | undefined {
  const confidence = highestConfidence(observations);
  observations = observations.filter((observation) => observation.confidence === confidence);
  const texts = new Map<string, { count: number; latestT: number }>();
  for (const observation of observations) {
    const text = observation.value[0];
    if (text.trim().length === 0) continue;
    const tally = texts.get(text) ?? { count: 0, latestT: 0 };
    tally.count++;
    tally.latestT = Math.max(tally.latestT, observation.provenance.t);
    texts.set(text, tally);
  }
  const ranked = [...texts].sort((a, b) => b[1].count - a[1].count || b[1].latestT - a[1].latestT);
  if (ranked.length === 0) return ["", {}];
  const [winningText, winner] = ranked[0];
  const otherObjectives = ranked.slice(1).filter(([, tally]) => tally.count * MIN_OBJECTIVE_SHARE >= winner.count);
  if (confidence === "medium" && otherObjectives.length > 0) return undefined;

  const zones = new Map<number, ZoneTally>();
  for (const observation of observations) {
    if (observation.value[0] !== winningText) continue;

    for (const [zoneKey, positions] of Object.entries(observation.value[1])) {
      const zoneID = Number(zoneKey);
      if (!Number.isFinite(zoneID)) continue;
      const tally = zones.get(zoneID) ?? { count: 0, latestT: 0, coords: new Map() };
      tally.count++;
      tally.latestT = Math.max(tally.latestT, observation.provenance.t);
      for (const position of positions) {
        const key = coordinateKey(position);
        const coord = tally.coords.get(key) ?? { position, count: 0, latestT: 0 };
        coord.count++;
        coord.latestT = Math.max(coord.latestT, observation.provenance.t);
        tally.coords.set(key, coord);
      }
      zones.set(zoneID, tally);
    }
  }

  let bestZone: { id: number; tally: ZoneTally } | null = null;
  for (const [id, tally] of zones) {
    if (!bestZone || betterZone(id, tally, bestZone.id, bestZone.tally, preferredZone)) {
      bestZone = { id, tally };
    }
  }
  if (!bestZone) return [winningText, {}];

  let bestCoord: { position: [number, number]; count: number; latestT: number } | null = null;
  for (const coord of bestZone.tally.coords.values()) {
    if (
      !bestCoord ||
      coord.count > bestCoord.count ||
      (coord.count === bestCoord.count && coord.latestT > bestCoord.latestT)
    ) {
      bestCoord = coord;
    }
  }
  if (!bestCoord) return [winningText, {}];

  return [winningText, { [bestZone.id]: [bestCoord.position] }];
}

/** Zone selection: preferred zone wins; then more observations, more recent, lower id. */
function betterZone(
  id: number,
  tally: ZoneTally,
  bestId: number,
  best: ZoneTally,
  preferredZone: number | undefined,
): boolean {
  if (preferredZone !== undefined) {
    const isPreferred = id === preferredZone;
    const bestIsPreferred = bestId === preferredZone;
    if (isPreferred !== bestIsPreferred) return isPreferred;
  }
  if (tally.count !== best.count) return tally.count > best.count;
  if (tally.latestT !== best.latestT) return tally.latestT > best.latestT;
  return id < bestId;
}
