// Fact -> named record for the object entity kind. See emit/npc.ts for the general shape.

import type { Fact } from "../aggregate";
import { IGNORED_OBJECT_IDS, withoutIgnoredEntities } from "./ignored";
import { emitRecords } from "./records";

export interface ObjectFacts {
  [field: string]: Map<number, Fact<unknown>>;
  name: Map<number, Fact<string>>;
  spawns: Map<number, Fact<Record<number, Array<[number, number]>>>>;
  zoneID: Map<number, Fact<number>>;
}

// Objects that can be placed anywhere in the world, so their spawns and zoneID are never exported.
const SPAWN_ANYWHERE_OBJECT_IDS: ReadonlySet<number> = new Set([
  // Profession objects players place
  651953, // First Aid, tier 1
  612091, // First Aid, tier 2
  612110, // First Aid, tier 4
  529161, // Cooking, tier 1
  630660, // Cooking, tier 2
  612073, // Cooking, tier 2
  650137, // Cooking, tier 3
  612132, // Cooking, tier 4
  651954, // Fishing, tier 1
  612090, // Fishing, tier 2
  612092, // Fishing, tier 3
  651948, // Alchemy, tier 1
  612120, // Alchemy, tier 2
  612139, // Alchemy, tier 3
  528996, // Leatherworking, tier 1
  612122, // Leatherworking, tier 2
  612140, // Leatherworking, tier 3
  651952, // Enchanting, tier 1
  612130, // Enchanting, tier 2
  612143, // Enchanting, tier 3
  612145, // Engineering, tier 3
  612350, // Tailoring, tier 1
  612351, // Tailoring, tier 1
  612123, // Tailoring, tier 2
  612142, // Tailoring, tier 4
  651950, // Blacksmithing, tier 1
  612125, // Blacksmithing, tier 2
  612136, // Blacksmithing, tier 3
  651956, // Mining, tier 1
  612134, // Mining, tier 3
  612275, // Skinning, tier 1
  612088, // Skinning, tier 2
  612082, // Skinning, tier 3
  651955, // Herbalism, tier 1
  612087, // Herbalism, tier 2
  // Herbs players plant
  657380, // Silverleaf
  657382, // Peacebloom
  657383, // Earthroot
  657384, // Mageroyal
  657385, // Briarthorn
  657386, // Bruiseweed
  657387, // Wild Steelbloom
  657388, // Kingsblood
  657389, // Grave Moss
  657390, // Liferoot
  657391, // Fadeleaf
  657392, // Khadgar's Whisker
  657393, // Wintersbite
  657394, // Stranglekelp
  657395, // Firebloom
  657396, // Purple Lotus
  657397, // Goldthorn
  657398, // Arthas' Tears
  657399, // Sungrass
  657400, // Blindweed
  657401, // Ghost Mushroom
  657402, // Gromsblood
  657403, // Golden Sansam
  657404, // Dreamfoil
  657405, // Mountain Silversage
  657406, // Icecap
  657408, // Plaguebloom
  657409, // Black Lotus
  657410, // Demonsage
  657411, // Marefoil
  657454, // Wilted Peacebloom
  657455, // Stunted Silverleaf
  657456, // Peacebloom
  657457, // Silverleaf
  657458, // Earthroot
  657459, // Mageroyal
  657460, // Briarthorn
  657461, // Bruiseweed
  657462, // Sungrass
  657463, // Gromsblood
  657464, // Golden Sansam
  657465, // Dreamfoil
  657466, // Mountain Silversage
  657467, // Plaguebloom
  657468, // Arthas' Tears
]);

function withoutSpawnAnywhere<T>(facts: Map<number, Fact<T>>): Map<number, Fact<T>> {
  return new Map([...facts].filter(([objectId]) => !SPAWN_ANYWHERE_OBJECT_IDS.has(objectId)));
}

export function emitObjectRecords(facts: ObjectFacts): Map<number, Record<string, unknown>> {
  const kept = Object.fromEntries(Object.entries(facts).map(([field, values]) => [field, withoutIgnoredEntities(values, IGNORED_OBJECT_IDS)])) as ObjectFacts;
  return emitRecords({
    ...kept,
    spawns: withoutSpawnAnywhere(kept.spawns),
    zoneID: withoutSpawnAnywhere(kept.zoneID),
  });
}
