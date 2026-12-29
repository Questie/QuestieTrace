//! What the npc and object spawn merges share: the zoneID merge and the clustering both place
//! spawns with.
//!
//! The npc and object merges were one merge in TS; they are two copies there now, which differ
//! in which observations they use and where they place a cluster. What they still share is here.

use crate::aggregate::Num;
use crate::js;
use crate::observation::Observation;
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use indexmap::map::Entry;
use indexmap::IndexMap;
use std::cmp::Ordering;
use std::collections::HashSet;

/// A spawns table `{[zoneID]: [[x, y], ...]}`: per zone (AreaTable areaID) its spawn points in
/// Questie 0-100 map coordinates. Zones are in JS property order (integer ids ascending), the
/// order `Object.entries` gives the Lua writer.
pub type Spawns = Vec<(f64, Vec<[f64; 2]>)>;

/// The zone the most observations were made in: questnpc and loot count 3, npc and softinteract 2, target and instance 1. When
/// questpoi observations exist only they count. 0 (the schema default) without observations.
/// The npc and object merges' mergeZoneID are identical.
pub fn merge_zone_id(observations: &[Observation<SpawnObservation>]) -> f64 {
    if observations.is_empty() {
        return 0.0;
    }
    let has_questpoi = observations.iter().any(|obs| obs.value.token == SpawnToken::QuestPoi);
    let mut zone_weights: IndexMap<Num, u32> = IndexMap::new();
    for obs in observations {
        if has_questpoi && obs.value.token != SpawnToken::QuestPoi {
            continue;
        }
        // A JS Map stores a -0 key as +0.
        *zone_weights.entry(Num(obs.value.zone_id + 0.0)).or_insert(0) += obs.value.token.priority();
    }
    let (mut best_zone, mut best_weight) = (0.0, 0);
    for (zone, weight) in zone_weights {
        if weight > best_weight {
            best_weight = weight;
            best_zone = zone.0;
        }
    }
    best_zone
}

/// `merge` over the positions seen, plus each dungeon the entity was looted in (`instance`
/// observations) as `[-1, -1]`, unless it was seen in that zone: it can be in a dungeon and
/// outside of it. Zones stay in JS property order. A single looting is enough for an instance
/// spawn: it is not clustered or held to the minimum of sessions the seen positions are, as the
/// loot itself shows the entity is in that dungeon.
pub(crate) fn with_instances(observations: &[Observation<SpawnObservation>], merge: impl FnOnce(&[Observation<SpawnObservation>]) -> Spawns) -> Spawns {
    if !observations.iter().any(|obs| obs.value.token == SpawnToken::Instance) {
        return merge(observations);
    }
    let (instances, seen): (Vec<_>, Vec<_>) = observations.iter().cloned().partition(|obs| obs.value.token == SpawnToken::Instance);
    let mut spawns = merge(&seen);
    for instance in instances {
        if !spawns.iter().any(|(zone, _)| *zone == instance.value.zone_id) {
            spawns.push((instance.value.zone_id, vec![[-1.0, -1.0]]));
        }
    }
    spawns.sort_by(|a, b| compare_numbers(a.0, b.0));
    spawns
}

/// The first of `tokens` (in priority order) any observation has: its coordinates replace all
/// other sources.
pub(crate) fn find_exclusive_token(observations: &[Observation<SpawnObservation>], tokens: &[SpawnToken]) -> Option<SpawnToken> {
    tokens.iter().copied().find(|&token| observations.iter().any(|obs| obs.value.token == token))
}

/// Each zone's distinct coordinates, zones in the order first seen. Coordinates of an exclusive
/// token: identical ones are kept once.
pub(crate) fn distinct_coordinates_by_zone<'o>(spawns: impl Iterator<Item = &'o SpawnObservation>) -> IndexMap<Num, Vec<[f64; 2]>> {
    let mut by_zone: IndexMap<Num, Vec<[f64; 2]>> = IndexMap::new();
    // TS scans the zone's coordinates (`c[0] === x && c[1] === y`), which is quadratic in the
    // loots of an object; a set gives the same answer: -0 equals 0, and NaN equals nothing.
    let mut seen: HashSet<(Num, u64, u64)> = HashSet::new();
    for &SpawnObservation { zone_id, x, y, .. } in spawns {
        // A JS Map stores a -0 key as +0.
        let zone = Num(zone_id + 0.0);
        let coords = by_zone.entry(zone).or_default();
        if x.is_nan() || y.is_nan() || seen.insert((zone, (x + 0.0).to_bits(), (y + 0.0).to_bits())) {
            coords.push([x, y]);
        }
    }
    by_zone
}

/// Each zone's coordinates, zones in the order first seen: per coordinate key the observation of
/// the highest token priority. A replaced observation keeps the position of the first one, as
/// Map.set does.
pub(crate) fn best_coordinates_by_zone<'o>(spawns: impl Iterator<Item = &'o SpawnObservation>) -> IndexMap<Num, Vec<[f64; 2]>> {
    let mut best_per_coord: IndexMap<CoordKey, &SpawnObservation> = IndexMap::new();
    for spawn in spawns {
        match best_per_coord.entry(coord_key(spawn.zone_id, spawn.x, spawn.y)) {
            Entry::Occupied(mut best) => {
                if spawn.token.priority() > best.get().token.priority() {
                    best.insert(spawn);
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(spawn);
            }
        }
    }
    let mut by_zone: IndexMap<Num, Vec<[f64; 2]>> = IndexMap::new();
    for spawn in best_per_coord.values() {
        by_zone.entry(Num(spawn.zone_id + 0.0)).or_default().push([spawn.x, spawn.y]);
    }
    by_zone
}

/// A cluster must be seen in at least this share of the sessions that saw the NPC, which drops
/// stray points from players passing by. Once 20 sessions saw it, single-session
/// clusters are dropped too. The strongest cluster is always kept, so NPCs seen only a few times
/// keep all their spawns.
const MIN_CLUSTER_SESSION_SHARE: f64 = 0.0025;
const MIN_SESSIONS_TO_DROP_SINGLE_SESSION_CLUSTERS: usize = 20;

/// The sessions a cluster must be seen in to be kept: a share of the sessions that saw the
/// entity, which drops stray points from players passing by. Once 20 sessions saw it,
/// single-session clusters are dropped too. The strongest cluster (`strongest` sessions) is always
/// kept, so entities seen only a few times keep all their spawns.
pub(crate) fn min_cluster_sessions(entity_sessions: usize, strongest: usize) -> f64 {
    let single_session_floor = if entity_sessions >= MIN_SESSIONS_TO_DROP_SINGLE_SESSION_CLUSTERS {
        2.0
    } else {
        1.0
    };
    (strongest as f64).min((entity_sessions as f64 * MIN_CLUSTER_SESSION_SHARE).max(single_session_floor))
}

/// `Math.round(value * 100) / 100`: spawn coordinates have 2 decimals.
pub(crate) fn round_2_decimals(value: f64) -> f64 {
    js::round(value * 100.0) / 100.0
}

/// `(a, b) => a - b`, read the way JS sort reads it (NaN is equal).
pub(crate) fn compare_numbers(a: f64, b: f64) -> Ordering {
    let difference = a - b;
    if difference < 0.0 {
        Ordering::Less
    } else if difference > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// `(a, b) => a[0] - b[0] || a[1] - b[1]`, read the way JS sort reads it (NaN is equal).
pub(crate) fn compare_coords(a: &[f64; 2], b: &[f64; 2]) -> Ordering {
    let dx = a[0] - b[0];
    if dx == 0.0 || dx.is_nan() {
        compare_numbers(a[1], b[1])
    } else {
        compare_numbers(a[0], b[0])
    }
}

/// TS `coordKey`: `${zoneID}:${x.toFixed(4)},${y.toFixed(4)}`. Num compares zones the way
/// `String(zoneID)` does (-0 and 0 alike).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct CoordKey(Num, String, String);

pub(crate) fn coord_key(zone_id: f64, x: f64, y: f64) -> CoordKey {
    CoordKey(Num(zone_id), js::to_fixed_4(x), js::to_fixed_4(y))
}

/// The zones in the order a JS object iterates them: array-index keys (integers
/// 0 ..= 2^32 - 2) ascending, then the others in insertion order.
pub(crate) fn in_js_property_order(mut zones: Spawns) -> Spawns {
    let array_index = |zone: f64| (zone.fract() == 0.0 && (0.0..=4_294_967_294.0).contains(&zone)).then_some(zone);
    zones.sort_by(|(a, _), (b, _)| match (array_index(*a), array_index(*b)) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
    zones
}
