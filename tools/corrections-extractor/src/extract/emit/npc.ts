// Fact -> named record for the npc entity kind.
//
// Only sets the fields that were actually extracted - this is a sparse
// corrections record (see schema/corrections-writer.ts), not a full DB row;
// fields with no Fact are simply absent, not defaulted. As more npc field
// observers are added (see observers/<entity>/), this function grows to read
// their aggregated Facts too - no other code needs to change.

import type { Fact } from "../aggregate";
import { IGNORED_NPC_IDS, withoutIgnoredEntities } from "./ignored";
import { emitRecords } from "./records";

export interface NpcFacts {
  [field: string]: Map<number, Fact<unknown>>;
  name: Map<number, Fact<string>>;
  subName: Map<number, Fact<string>>;
  minLevel: Map<number, Fact<number>>;
  maxLevel: Map<number, Fact<number>>;
  spawns: Map<number, Fact<Record<number, Array<[number, number]>>>>;
  zoneID: Map<number, Fact<number>>;
  friendlyToFaction: Map<number, Fact<string>>;
  rank: Map<number, Fact<number>>;
}

// NPCs that can be spawned anywhere in the world, so their spawns and zoneID are never exported.
const SPAWN_ANYWHERE_NPC_IDS: ReadonlySet<number> = new Set([
  271929, // Shen'dorei Windwell
  // Profession NPCs players place
  242498, // Engineering, tier 1
  254695, // Engineering, tier 2
  259224, // Mining, tier 2
  260105, // Herbalism, tier 3
]);

function withoutSpawnAnywhere<T>(facts: Map<number, Fact<T>>): Map<number, Fact<T>> {
  return new Map([...facts].filter(([npcId]) => !SPAWN_ANYWHERE_NPC_IDS.has(npcId)));
}

export function emitNpcRecords(facts: NpcFacts): Map<number, Record<string, unknown>> {
  const kept = Object.fromEntries(Object.entries(facts).map(([field, values]) => [field, withoutIgnoredEntities(values, IGNORED_NPC_IDS)])) as NpcFacts;
  return emitRecords({
    ...kept,
    spawns: withoutSpawnAnywhere(kept.spawns),
    zoneID: withoutSpawnAnywhere(kept.zoneID),
  });
}
