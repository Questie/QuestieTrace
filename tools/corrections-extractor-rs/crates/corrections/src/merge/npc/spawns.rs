//! The merges of npc spawns and npc zoneID. Port of `extract/merge/npc/spawns.ts`.
//!
//! spawns: per zone, the observed coordinates clustered within 20 yards of each cluster's centre,
//! centres placed on the densest spots.
//! zoneID: the zone with the most observations, weighted by token.
//!
//! Both receive, per NPC, its observed spawns followed by the quest turn-in POIs attached to it
//! (token `questpoi`).

use crate::aggregate::Num;
use crate::js;
use crate::merge::npc::zone_sizes::zone_size_yards;
use crate::merge::spawn::{
    best_coordinates_by_zone, compare_coords, compare_numbers, coord_key, distinct_coordinates_by_zone, find_exclusive_token, in_js_property_order,
    min_cluster_sessions, round_2_decimals, CoordKey,
};
use crate::observation::{Observation, SessionId};
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use indexmap::IndexMap;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Identical to the object merge in TS.
pub use crate::merge::spawn::{merge_zone_id, Spawns};

/// Tokens whose coordinates replace all other sources, in priority order.
const EXCLUSIVE_TOKENS: [SpawnToken; 2] = [SpawnToken::QuestPoi, SpawnToken::QuestNpc];

/// Spawn positions are recorded from where the player stood, up to ~28 yards from the unit, so
/// positions closer together than this radius (in yards from a cluster's centre) can't be told
/// apart. Map units cover very different distances per zone, so the radius is converted per zone
/// and axis.
const SPAWN_CLUSTER_RADIUS_YARDS: f64 = 20.0;
/// Zones without a known size use 40 yards per map unit, which makes the npc radius 0.5 map units.
const FALLBACK_YARDS_PER_UNIT: f64 = 40.0;
/// The share of the sessions that saw an NPC in a zone that must have interacted with it there
/// for it to count as interacted with. Real interactions are far above: in December 2026, 1113 of
/// the 1210 NPC zones with any npc observation had them in at least 25% of their sessions, while
/// 69 strays had them in under 0.1%.
const MIN_INTERACTION_SESSION_SHARE: f64 = 0.05;
/// Grid cells per radius, which is also how finely a cluster centre can be placed before it is
/// refined.
const CELLS_PER_RADIUS: f64 = 5.0;

/// Merges spawn observations into the Questie spawns table.
///
/// questpoi observations (quest turn-in POIs from C_QuestLog.GetQuestsOnMap) overrule all
/// others, then questnpc: when present, only that token's coordinates are kept. questnpc fires
/// during quest interactions, which need the player next to the NPC; target and npc can fire
/// from a distance. Without either, each coordinate keeps its highest-priority token. An NPC
/// with npc observations (an interaction window was open) in enough of a zone's sessions (see
/// MIN_INTERACTION_SESSION_SHARE) then gets a single spawn per zone; in zones where it was
/// interacted with, only those positions are used.
///
/// Clusters seen in a single session are dropped when the NPC's strongest cluster was seen in
/// many (see `min_cluster_sessions`). With `single_spawn_per_zone` (quest givers and enders,
/// which stand still) only the remaining cluster with the most observations is kept per zone.
///
/// The dungeons an NPC was looted in (`instance` observations) are added to the zones it was seen
/// in: it can be in both, as the creatures of a dungeon that also stand outside.
pub fn merge_spawns(observations: &[Observation<SpawnObservation>], single_spawn_per_zone: bool) -> Spawns {
    if !observations.iter().any(|obs| obs.value.token == SpawnToken::Instance) {
        return merge_positions(observations, single_spawn_per_zone);
    }
    let (dungeons, seen): (Vec<_>, Vec<_>) = observations.iter().cloned().partition(|obs| obs.value.token == SpawnToken::Instance);
    let mut spawns = merge_positions(&seen, single_spawn_per_zone);
    for dungeon in dungeons {
        if !spawns.iter().any(|(zone, _)| *zone == dungeon.value.zone_id) {
            spawns.push((dungeon.value.zone_id, vec![[-1.0, -1.0]]));
        }
    }
    spawns.sort_by(|a, b| compare_numbers(a.0, b.0));
    spawns
}

fn merge_positions(observations: &[Observation<SpawnObservation>], single_spawn_per_zone: bool) -> Spawns {
    let exclusive_token = find_exclusive_token(observations, &EXCLUSIVE_TOKENS);
    // An NPC the player opened an interaction window with (gossip, vendor, innkeeper, ...) has a
    // single spawn per zone: where it was interacted with, else its strongest cluster. A zone
    // counts only when enough of its sessions interacted: a stray `npc` sighting of a creature
    // most sessions only targeted must not replace its spawns.
    let interaction_zones = interaction_zones(observations);
    let is_used = |spawn: &SpawnObservation| match exclusive_token {
        Some(token) => spawn.token == token,
        None => spawn.token == SpawnToken::Npc || !interaction_zones.contains(&Num(spawn.zone_id)),
    };
    let used: Vec<&Observation<SpawnObservation>> = observations.iter().filter(|obs| is_used(&obs.value)).collect();

    let mut support: HashMap<CoordKey, CoordSupport> = HashMap::new();
    for obs in &used {
        let coord = support.entry(coord_key(obs.value.zone_id, obs.value.x, obs.value.y)).or_default();
        coord.observations += 1;
        coord.sessions.insert(obs.session);
    }

    let spawns = used.iter().map(|obs| &obs.value);
    match exclusive_token {
        Some(_) => cluster_by_zone(
            distinct_coordinates_by_zone(spawns),
            &support,
            single_spawn_per_zone,
            SPAWN_CLUSTER_RADIUS_YARDS,
        ),
        None => {
            let interactable = !interaction_zones.is_empty();
            cluster_by_zone(
                best_coordinates_by_zone(spawns),
                &support,
                single_spawn_per_zone || interactable,
                SPAWN_CLUSTER_RADIUS_YARDS,
            )
        }
    }
}

/// The zones in which at least MIN_INTERACTION_SESSION_SHARE of the sessions that saw the NPC
/// there interacted with it.
fn interaction_zones(observations: &[Observation<SpawnObservation>]) -> HashSet<Num> {
    let mut sessions: HashMap<Num, (HashSet<SessionId>, HashSet<SessionId>)> = HashMap::new();
    for obs in observations {
        let (all, interacted) = sessions.entry(Num(obs.value.zone_id)).or_default();
        all.insert(obs.session);
        if obs.value.token == SpawnToken::Npc {
            interacted.insert(obs.session);
        }
    }
    sessions
        .into_iter()
        .filter(|(_, (all, interacted))| interacted.len() as f64 >= all.len() as f64 * MIN_INTERACTION_SESSION_SHARE)
        .filter(|(_, (_, interacted))| !interacted.is_empty())
        .map(|(zone, _)| zone)
        .collect()
}

/// What backs one coordinate key: its used observations and the sessions they came from.
#[derive(Default)]
pub(crate) struct CoordSupport {
    pub observations: usize,
    pub sessions: HashSet<SessionId>,
}

/// A coordinate in yards, weighted by the sessions that saw it.
struct WeightedPoint {
    x: f64,
    y: f64,
    weight: f64,
}

/// A cluster's centre in yards and its points, as indexes of the points clustered, ascending.
struct Cluster {
    x: f64,
    y: f64,
    members: Vec<usize>,
}

/// The weighted median: the value where half the weight lies on either side, or the mean of the
/// two values the halfway point falls between.
fn weighted_median(mut values: Vec<(f64, f64)>) -> f64 {
    values.sort_by(|a, b| compare_numbers(a.0, b.0));
    let half = values.iter().fold(0.0, |sum, &(_, weight)| sum + weight) / 2.0;
    let mut cumulative = 0.0;
    for (index, &(value, weight)) in values.iter().enumerate() {
        cumulative += weight;
        if cumulative > half + 1e-9 {
            return value;
        }
        if (cumulative - half).abs() <= 1e-9 {
            // JS reads past the end as undefined, which makes NaN.
            return (value + values.get(index + 1).map_or(f64::NAN, |next| next.0)) / 2.0;
        }
    }
    values.last().map_or(f64::NAN, |last| last.0)
}

/// A candidate centre in the max-heap: the most weight first, then the candidate made first.
#[derive(PartialEq)]
struct Candidate {
    bound: f64,
    index: usize,
}

impl Eq for Candidate {}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.bound.total_cmp(&other.bound).then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The grid cell key `(ix + 100000) * 200000 + (iy + 100000)`, as TypeScript computes it.
fn cell_key(ix: i64, iy: i64) -> i64 {
    (ix + 100_000) * 200_000 + (iy + 100_000)
}

/// A grid cell holding points: its position and its points, in the order they were sorted.
struct Cell {
    ix: i64,
    iy: i64,
    points: Vec<usize>,
    weight: f64,
}

/// Greedy density cover of weighted points (in yards): repeatedly takes the spot with the most
/// uncovered weight within the radius, moves it to the weighted median of the points it covers
/// and removes those, until every point is covered. Unlike sweeping through the points in order,
/// the clusters sit on the densest spots and every point of a cluster is within the radius of its
/// centre.
fn cover_clusters(points: &[WeightedPoint], radius: f64) -> Vec<Cluster> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&a, &b| compare_coords(&[points[a].x, points[a].y], &[points[b].x, points[b].y]));
    let res = radius / CELLS_PER_RADIUS;
    let reach = (radius / res).ceil() as i64 + 1;
    let mut offsets: Vec<(i64, i64)> = Vec::new();
    for dx in -reach..=reach {
        for dy in -reach..=reach {
            if ((dx * dx + dy * dy) as f64).sqrt() * res <= radius + res {
                offsets.push((dx, dy));
            }
        }
    }
    let cell_of = |x: f64| (x / res).floor() as i64;

    // Cells holding points
    let mut occupied: IndexMap<i64, Cell> = IndexMap::new();
    for &i in &order {
        let (ix, iy) = (cell_of(points[i].x), cell_of(points[i].y));
        let cell = occupied.entry(cell_key(ix, iy)).or_insert_with(|| Cell {
            ix,
            iy,
            points: Vec::new(),
            weight: 0.0,
        });
        cell.points.push(i);
        cell.weight += points[i].weight;
    }

    // Candidate centres: every cell near a point, scored with the weight of the cells around it.
    // The reach is a cell wider than the radius, so the score never falls short of the weight
    // really within the radius.
    let mut candidate_index: HashMap<i64, usize> = HashMap::new();
    let mut candidate_cell: Vec<(i64, i64)> = Vec::new();
    let mut score: Vec<f64> = Vec::new();
    for cell in occupied.values() {
        for &(dx, dy) in &offsets {
            let (ix, iy) = (cell.ix + dx, cell.iy + dy);
            let candidate = *candidate_index.entry(cell_key(ix, iy)).or_insert_with(|| {
                candidate_cell.push((ix, iy));
                score.push(0.0);
                score.len() - 1
            });
            score[candidate] += cell.weight;
        }
    }

    // Max-heap of (upper bound of the weight a candidate covers, candidate). Covered weight only
    // falls as points are removed, so the bound is replaced by the exact weight when a candidate is
    // popped.
    let mut heap: BinaryHeap<Candidate> = score.iter().enumerate().map(|(index, &bound)| Candidate { bound, index }).collect();

    let mut alive = vec![true; points.len()];
    let alive_points_near = |alive: &[bool], x: f64, y: f64| -> Vec<usize> {
        let (ix, iy) = (cell_of(x), cell_of(y));
        let mut found = Vec::new();
        for dx in -reach..=reach {
            for dy in -reach..=reach {
                let Some(cell) = occupied.get(&cell_key(ix + dx, iy + dy)) else { continue };
                for &i in &cell.points {
                    if alive[i] && js::hypot(points[i].x - x, points[i].y - y) <= radius + 1e-9 {
                        found.push(i);
                    }
                }
            }
        }
        found.sort_unstable();
        found
    };

    let mut clusters = Vec::new();
    let mut uncovered = points.len();
    while uncovered > 0 {
        let Some(Candidate { bound, index: candidate }) = heap.pop() else { break };
        let (cell_x, cell_y) = candidate_cell[candidate];
        let (mut x, mut y) = ((cell_x as f64 + 0.5) * res, (cell_y as f64 + 0.5) * res);
        let mut members = alive_points_near(&alive, x, y);
        let exact = members.iter().fold(0.0, |sum, &i| sum + points[i].weight);
        if exact <= 0.0 {
            continue;
        }
        if exact < bound {
            heap.push(Candidate {
                bound: exact,
                index: candidate,
            });
            continue;
        }

        for _ in 0..3 {
            let refined_x = weighted_median(members.iter().map(|&i| (points[i].x, points[i].weight)).collect());
            let refined_y = weighted_median(members.iter().map(|&i| (points[i].y, points[i].weight)).collect());
            let refined = alive_points_near(&alive, refined_x, refined_y);
            // The medians of an uneven spread can sit away from every member: keep the last centre
            // that covers some
            if refined.is_empty() {
                break;
            }
            (x, y, members) = (refined_x, refined_y, refined);
        }
        for &i in &members {
            alive[i] = false;
        }
        uncovered -= members.len();
        clusters.push(Cluster { x, y, members });
        // Refinement may have left points near the original candidate uncovered: rescore it
        heap.push(Candidate {
            bound: exact,
            index: candidate,
        });
    }
    clusters
}

/// One zone's coordinates and clusters, before weakly supported clusters are dropped.
struct ZoneClusters<'s> {
    zone_id: f64,
    yards_per: [f64; 2],
    /// Per coordinate, what backs it.
    supports: Vec<Option<&'s CoordSupport>>,
    /// The clusters, each with the number of sessions that saw one of its points.
    candidates: Vec<(Cluster, usize)>,
    /// The sessions that saw any of the zone's coordinates.
    sessions: HashSet<SessionId>,
}

/// Clusters each zone's distinct coordinates (weighted by the sessions that saw them) within
/// `radius_yards` of each cluster's centre and drops weakly supported clusters. With
/// `single_spawn_per_zone`, only the remaining cluster with the most observations is kept per zone.
pub(crate) fn cluster_by_zone(
    by_zone: IndexMap<Num, Vec<[f64; 2]>>,
    support: &HashMap<CoordKey, CoordSupport>,
    single_spawn_per_zone: bool,
    radius_yards: f64,
) -> Spawns {
    let sessions_of = |supports: &[Option<&CoordSupport>], members: &mut dyn Iterator<Item = usize>| -> HashSet<SessionId> {
        let mut sessions = HashSet::new();
        for i in members {
            if let Some(coord) = supports[i] {
                sessions.extend(coord.sessions.iter().copied());
            }
        }
        sessions
    };
    let zones: Vec<ZoneClusters> = by_zone
        .into_iter()
        .map(|(zone, coords)| {
            let zone_id = zone.0;
            let yards_per = match zone_size_yards(zone_id) {
                Some([width, height]) => [width / 100.0, height / 100.0],
                None => [FALLBACK_YARDS_PER_UNIT; 2],
            };
            let supports: Vec<Option<&CoordSupport>> = coords.iter().map(|&[x, y]| support.get(&coord_key(zone_id, x, y))).collect();
            let points: Vec<WeightedPoint> = coords
                .iter()
                .zip(&supports)
                .map(|(&[x, y], coord)| WeightedPoint {
                    x: x * yards_per[0],
                    y: y * yards_per[1],
                    weight: coord.map_or(1.0, |coord| coord.sessions.len() as f64).max(1.0),
                })
                .collect();
            let candidates = cover_clusters(&points, radius_yards)
                .into_iter()
                .map(|cluster| {
                    let sessions = sessions_of(&supports, &mut cluster.members.iter().copied()).len();
                    (cluster, sessions)
                })
                .collect();
            let sessions = sessions_of(&supports, &mut (0..coords.len()));
            ZoneClusters {
                zone_id,
                yards_per,
                supports,
                candidates,
                sessions,
            }
        })
        .collect();

    // The support is relative to all sessions that saw the NPC, so a zone only a stray session
    // passed through is dropped
    let mut npc_sessions = HashSet::new();
    let mut strongest = 0;
    for zone in &zones {
        npc_sessions.extend(zone.sessions.iter().copied());
        for &(_, sessions) in &zone.candidates {
            strongest = strongest.max(sessions);
        }
    }
    let min_sessions = min_cluster_sessions(npc_sessions.len(), strongest);

    let mut result = Vec::new();
    for zone in zones {
        let ZoneClusters {
            zone_id,
            yards_per,
            supports,
            candidates,
            ..
        } = zone;
        let mut clusters: Vec<Cluster> = candidates
            .into_iter()
            .filter(|&(_, sessions)| sessions as f64 >= min_sessions)
            .map(|(cluster, _)| cluster)
            .collect();
        if clusters.is_empty() {
            continue;
        }
        if single_spawn_per_zone {
            let weight = |cluster: &Cluster| -> usize { cluster.members.iter().map(|&i| supports[i].map_or(1, |coord| coord.observations)).sum() };
            // `reduce`: the first cluster of the highest weight wins.
            let mut best = 0;
            for index in 1..clusters.len() {
                if weight(&clusters[index]) > weight(&clusters[best]) {
                    best = index;
                }
            }
            clusters = vec![clusters.swap_remove(best)];
        }
        // Rounded to 2 decimal places
        let mut spawns: Vec<[f64; 2]> = clusters
            .iter()
            .map(|cluster| [round_2_decimals(cluster.x / yards_per[0]), round_2_decimals(cluster.y / yards_per[1])])
            .collect();
        spawns.sort_by(compare_coords);
        result.push((zone_id, spawns));
    }
    in_js_property_order(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;
    use SpawnToken::{Instance, Npc, QuestNpc, QuestPoi, Target};

    /// An observation of npc 823. Observations left without a session all count as one.
    fn obs(zone_id: f64, x: f64, y: f64, t: f64, token: SpawnToken) -> Observation<SpawnObservation> {
        Observation::new(823, SpawnObservation { zone_id, x, y, token }, Confidence::High, t)
    }

    /// `obs` seen in its own session (TS sets `provenance.sessionKey`).
    fn obs_in(session: u32, zone_id: f64, x: f64, y: f64, t: f64, token: SpawnToken) -> Observation<SpawnObservation> {
        Observation {
            session: SessionId(session),
            ..obs(zone_id, x, y, t, token)
        }
    }

    /// The zone's spawn points; empty when the zone is missing.
    fn zone(spawns: &Spawns, zone_id: f64) -> Vec<[f64; 2]> {
        spawns
            .iter()
            .find(|(id, _)| *id == zone_id)
            .map(|(_, points)| points.clone())
            .unwrap_or_default()
    }

    #[test]
    fn places_an_npc_looted_in_a_dungeon_at_minus_one_in_that_dungeon() {
        let observations = [obs(16871.0, -1.0, -1.0, 1.0, Instance), obs(16871.0, -1.0, -1.0, 2.0, Instance)];
        assert_eq!(merge_spawns(&observations, false), [(16871.0, vec![[-1.0, -1.0]])]);
        assert_eq!(merge_zone_id(&observations), 16871.0);
    }

    #[test]
    fn keeps_the_zones_an_npc_looted_in_a_dungeon_was_seen_in() {
        let observations = [
            obs(16554.0, -1.0, -1.0, 1.0, Instance),
            obs(16.0, 34.2, 25.1, 2.0, Target),
            obs(16.0, 34.2, 25.1, 3.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(16.0, vec![[34.2, 25.1]]), (16554.0, vec![[-1.0, -1.0]])]);
        assert_eq!(
            merge_zone_id(&observations),
            16.0,
            "the seen zone outweighs a dungeon the npc was only looted in"
        );
    }

    #[test]
    fn keeps_the_seen_positions_of_a_zone_that_is_also_the_dungeon_it_was_looted_in() {
        let observations = [obs(40.0, -1.0, -1.0, 1.0, Instance), obs(40.0, 30.01, 86.02, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.01, 86.02]])]);
    }

    #[test]
    fn writes_the_dungeons_in_zone_order_each_once() {
        let observations = [
            obs(16871.0, -1.0, -1.0, 1.0, Instance),
            obs(1581.0, -1.0, -1.0, 2.0, Instance),
            obs(16871.0, -1.0, -1.0, 3.0, Instance),
        ];
        assert_eq!(merge_spawns(&observations, true), [(1581.0, vec![[-1.0, -1.0]]), (16871.0, vec![[-1.0, -1.0]])]);
    }

    #[test]
    fn builds_the_zone_to_coordinates_table() {
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Npc),
            obs(40.0, 30.01, 86.02, 20.0, Npc),
            obs(12.0, 47.46, 62.18, 30.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, false), [(12.0, vec![[47.46, 62.18]]), (40.0, vec![[30.01, 86.02]])]);
    }

    #[test]
    fn clusters_and_averages_nearby_coordinates() {
        // The duplicate (30.01, 86.02) is deduplicated first; (86.02 + 86.03) / 2 rounds to 86.03.
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Npc),
            obs(40.0, 30.01, 86.02, 20.0, Npc),
            obs(40.0, 30.01, 86.03, 30.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.01, 86.03]])]);
    }

    #[test]
    fn prefers_questnpc_over_target_for_the_same_coordinate() {
        let observations = [obs(40.0, 30.01, 86.02, 10.0, Target), obs(40.0, 30.01, 86.02, 20.0, QuestNpc)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.01, 86.02]])]);
    }

    #[test]
    fn questnpc_overrides_all_other_coordinates() {
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Target),
            obs(12.0, 47.46, 62.18, 20.0, Npc),
            obs(40.0, 50.0, 70.0, 30.0, QuestNpc),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[50.0, 70.0]])]);
    }

    #[test]
    fn keeps_every_questnpc_coordinate() {
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, QuestNpc),
            obs(40.0, 31.0, 87.0, 20.0, QuestNpc),
            obs(12.0, 47.46, 62.18, 30.0, QuestNpc),
            obs(40.0, 30.01, 86.02, 40.0, Target),
        ];
        assert_eq!(
            merge_spawns(&observations, false),
            [(12.0, vec![[47.46, 62.18]]), (40.0, vec![[30.01, 86.02], [31.0, 87.0]])]
        );
    }

    #[test]
    fn clusters_nearby_coordinates_into_their_median() {
        let points = [
            (21.83, 45.3),
            (21.83, 45.32),
            (21.83, 45.35),
            (21.84, 45.26),
            (21.84, 45.29),
            (21.84, 45.3),
            (21.84, 45.34),
            (21.84, 45.35),
            (21.86, 45.28),
            (21.86, 45.3),
            (21.87, 45.29),
            (21.87, 45.3),
            (21.88, 45.31),
        ];
        let observations: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| obs(40.0, x, y, i as f64 + 1.0, QuestNpc))
            .collect();
        assert_eq!(zone(&merge_spawns(&observations, false), 40.0), [[21.84, 45.3]]);
    }

    #[test]
    fn keeps_separate_clusters_for_points_far_apart() {
        let observations = [
            obs(40.0, 30.0, 86.0, 1.0, QuestNpc),
            obs(40.0, 30.02, 86.01, 2.0, QuestNpc),
            obs(40.0, 30.04, 86.0, 3.0, QuestNpc),
            obs(40.0, 47.46, 62.18, 4.0, QuestNpc),
            obs(40.0, 47.48, 62.2, 5.0, QuestNpc),
        ];
        assert_eq!(zone(&merge_spawns(&observations, false), 40.0).len(), 2);
    }

    #[test]
    fn collapses_observations_around_a_static_entity_into_one_spawn() {
        let observations = [
            obs(267.0, 62.52, 19.74, 1.0, Target),
            obs(267.0, 62.57, 19.9, 2.0, Target),
            obs(267.0, 62.59, 19.75, 3.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(267.0, vec![[62.57, 19.75]])]);
    }

    #[test]
    fn keeps_only_the_most_observed_cluster_per_zone_for_quest_entities() {
        let observations = [
            obs(40.0, 10.0, 50.0, 1.0, Npc),
            obs(40.0, 30.0, 60.0, 2.0, Npc),
            obs(40.0, 30.2, 60.0, 3.0, Npc),
            obs(12.0, 47.46, 62.18, 4.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, true), [(12.0, vec![[47.46, 62.18]]), (40.0, vec![[30.1, 60.0]])]);
    }

    #[test]
    fn keeps_only_the_most_observed_questnpc_cluster_per_zone_for_quest_entities() {
        let observations = [
            obs(40.0, 10.0, 50.0, 1.0, QuestNpc),
            obs(40.0, 10.2, 50.0, 2.0, QuestNpc),
            obs(40.0, 30.0, 60.0, 3.0, QuestNpc),
        ];
        assert_eq!(merge_spawns(&observations, true), [(40.0, vec![[10.1, 50.0]])]);
    }

    #[test]
    fn counts_repeated_observations_of_one_spot_when_picking_the_quest_entity_spawn() {
        let observations = [
            obs(40.0, 10.0, 50.0, 1.0, Npc),
            obs(40.0, 10.0, 50.0, 2.0, Npc),
            obs(40.0, 10.0, 50.0, 3.0, Npc),
            obs(40.0, 30.0, 60.0, 4.0, Npc),
            obs(40.0, 30.2, 60.0, 5.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, true), [(40.0, vec![[10.0, 50.0]])]);
    }

    #[test]
    fn keeps_every_cluster_for_entities_that_are_not_quest_entities() {
        let observations = [obs(40.0, 10.0, 50.0, 1.0, Target), obs(40.0, 30.0, 60.0, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.0, 50.0], [30.0, 60.0]])]);
    }

    #[test]
    fn merges_clusters_whose_centroids_end_up_within_the_threshold() {
        let observations = [
            obs(40.0, 10.0, 50.0, 1.0, Npc),
            obs(40.0, 10.3, 50.45, 2.0, Npc),
            obs(40.0, 10.31, 50.0, 3.0, Npc),
            obs(40.0, 10.32, 50.4, 4.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.31, 50.2]])]);
    }

    #[test]
    fn groups_the_same_map_distance_more_widely_in_a_small_zone_than_in_a_large_one() {
        let spread = |zone_id| [obs(zone_id, 50.0, 50.0, 1.0, Target), obs(zone_id, 50.8, 50.0, 2.0, Target)];
        // Ironforge is ~8 yards per map unit horizontally, the Barrens ~100
        assert_eq!(merge_spawns(&spread(1537.0), false), [(1537.0, vec![[50.4, 50.0]])]);
        assert_eq!(zone(&merge_spawns(&spread(17.0), false), 17.0).len(), 2);
    }

    #[test]
    fn measures_the_grouping_radius_per_axis() {
        let apart = |dx: f64, dy: f64| [obs(17.0, 50.0, 50.0, 1.0, Target), obs(17.0, 50.0 + dx, 50.0 + dy, 2.0, Target)];
        // The Barrens are ~101 yards per unit horizontally and ~68 vertically: 0.3 units is 30 or 20 yards
        assert_eq!(zone(&merge_spawns(&apart(0.3, 0.0), false), 17.0), [[50.15, 50.0]]);
        assert_eq!(zone(&merge_spawns(&apart(0.8, 0.0), false), 17.0).len(), 2);
        assert_eq!(zone(&merge_spawns(&apart(0.0, 0.8), false), 17.0).len(), 2);
    }

    #[test]
    fn uses_40_yards_per_map_unit_for_zones_of_unknown_size() {
        let apart = |dx: f64| [obs(99999.0, 50.0, 50.0, 1.0, Target), obs(99999.0, 50.0 + dx, 50.0, 2.0, Target)];
        // A 20-yard radius can join points up to 40 yards apart: 1 map unit at 40 yards per unit.
        assert_eq!(zone(&merge_spawns(&apart(0.8), false), 99999.0).len(), 1);
        assert_eq!(zone(&merge_spawns(&apart(1.05), false), 99999.0).len(), 2);
    }

    #[test]
    fn does_not_chain_a_line_of_points_longer_than_the_radius_into_one_cluster() {
        // Zone 40 is 35 yards per unit horizontally: six points 17.5 yards apart span 87.5 yards
        let xs = [10.0, 10.5, 11.0, 11.5, 12.0, 12.5];
        let observations: Vec<_> = xs.iter().enumerate().map(|(i, &x)| obs(40.0, x, 50.0, i as f64, Target)).collect();
        let spawns = zone(&merge_spawns(&observations, false), 40.0);
        assert_eq!(spawns.len(), 2);
        for x in xs {
            let nearest = spawns.iter().map(|spawn| (spawn[0] - x).abs() * 35.0).fold(f64::INFINITY, f64::min);
            assert!(nearest <= 20.0, "{x} is {nearest} yards from its spawn");
        }
    }

    #[test]
    fn gives_the_same_spawns_whatever_order_the_observations_come_in() {
        let observations: Vec<_> = (0..60)
            .map(|i| obs_in(i, 40.0, 20.0 + (i % 10) as f64 * 0.4, 40.0 + (i / 10) as f64 * 0.4, i as f64, Target))
            .collect();
        let reversed: Vec<_> = observations.iter().rev().cloned().collect();
        assert_eq!(merge_spawns(&reversed, false), merge_spawns(&observations, false));
    }

    #[test]
    fn clusters_two_points_that_are_within_the_radius_of_their_shared_centre() {
        // 0.9 units are 31.5 yards in zone 40, so each point is 15.75 yards from the middle
        let observations = [obs(40.0, 30.0, 86.0, 1.0, QuestNpc), obs(40.0, 30.9, 86.0, 2.0, QuestNpc)];
        assert_eq!(zone(&merge_spawns(&observations, false), 40.0), [[30.45, 86.0]]);
    }

    #[test]
    fn does_not_cluster_two_points_that_are_further_apart_than_twice_the_radius() {
        // 1.3 units are 45.5 yards in zone 40
        let observations = [obs(40.0, 30.0, 86.0, 1.0, QuestNpc), obs(40.0, 31.3, 86.0, 2.0, QuestNpc)];
        assert_eq!(zone(&merge_spawns(&observations, false), 40.0).len(), 2);
    }

    #[test]
    fn rounds_a_single_questnpc_coordinate_to_2_decimals() {
        assert_eq!(merge_spawns(&[obs(40.0, 30.123, 86.456, 1.0, QuestNpc)], false), [(40.0, vec![[30.12, 86.46]])]);
    }

    #[test]
    fn rounds_a_single_fallback_coordinate_to_2_decimals() {
        assert_eq!(merge_spawns(&[obs(40.0, 47.123, 62.456, 1.0, Npc)], false), [(40.0, vec![[47.12, 62.46]])]);
    }

    #[test]
    fn zone_id_weights_questnpc_above_two_targets() {
        // Zone 40 weighs 3 (questnpc), zone 12 weighs 2 (two targets).
        let observations = [
            obs(12.0, 47.46, 62.18, 1.0, Target),
            obs(12.0, 48.0, 63.0, 2.0, Target),
            obs(40.0, 30.01, 86.02, 3.0, QuestNpc),
        ];
        assert_eq!(merge_zone_id(&observations), 40.0);
    }

    #[test]
    fn drops_a_single_session_cluster_when_the_strongest_cluster_has_many_sessions() {
        let mut observations: Vec<_> = (0..25).map(|i| obs_in(i, 40.0, 30.0, 30.0, i as f64, Target)).collect();
        observations.push(obs_in(99, 40.0, 60.0, 60.0, 99.0, Target));
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn keeps_a_cluster_seen_in_two_sessions() {
        let mut observations: Vec<_> = (0..25).map(|i| obs_in(i, 40.0, 30.0, 30.0, i as f64, Target)).collect();
        observations.push(obs_in(98, 12.0, 60.0, 60.0, 98.0, Target));
        observations.push(obs_in(99, 12.0, 60.0, 60.0, 99.0, Target));
        assert_eq!(merge_spawns(&observations, false), [(12.0, vec![[60.0, 60.0]]), (40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn keeps_a_weak_cluster_for_rarely_seen_npcs_even_next_to_a_stronger_one() {
        let mut observations: Vec<_> = (0..5).map(|i| obs_in(i, 40.0, 30.0, 30.0, i as f64, Target)).collect();
        observations.push(obs_in(100, 40.0, 60.0, 60.0, 9.0, Target));
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0], [60.0, 60.0]])]);
    }

    #[test]
    fn always_keeps_the_strongest_cluster_of_a_zone() {
        let observations: Vec<_> = (0..40)
            .map(|i| obs_in(i, 40.0, 2.0 + (i % 8) as f64 * 12.0, 5.0 + (i / 8) as f64 * 18.0, i as f64, Target))
            .collect();
        assert_eq!(zone(&merge_spawns(&observations, false), 40.0).len(), 40);
    }

    #[test]
    fn drops_a_cluster_below_a_quarter_percent_of_the_sessions_seen_in_the_zone() {
        let sessions = |first: u32, count: u32, x: f64| (first..first + count).map(move |i| obs_in(i, 40.0, x, 50.0, i as f64, Target));
        // 2,000 sessions: 0.25% is 5 sessions
        let four: Vec<_> = sessions(0, 1992, 20.0).chain(sessions(10_000, 4, 60.0)).collect();
        let five: Vec<_> = sessions(0, 1992, 20.0).chain(sessions(10_000, 5, 60.0)).collect();
        assert_eq!(merge_spawns(&four, false), [(40.0, vec![[20.0, 50.0]])]);
        assert_eq!(merge_spawns(&five, false), [(40.0, vec![[20.0, 50.0], [60.0, 50.0]])]);
    }

    #[test]
    fn drops_a_zone_an_npc_was_only_seen_in_by_a_stray_session_once_many_sessions_saw_it_elsewhere() {
        let seen = |zone_id: f64, first: u32, count: u32, x: f64| (first..first + count).map(move |i| obs_in(i, zone_id, x, 50.0, i as f64, Target));
        let many: Vec<_> = seen(40.0, 0, 30, 20.0).chain(seen(12.0, 1000, 1, 60.0)).collect();
        let few: Vec<_> = seen(40.0, 0, 3, 20.0).chain(seen(12.0, 1000, 1, 60.0)).collect();
        assert_eq!(merge_spawns(&many, false), [(40.0, vec![[20.0, 50.0]])]);
        assert_eq!(merge_spawns(&few, false), [(12.0, vec![[60.0, 50.0]]), (40.0, vec![[20.0, 50.0]])]);
    }

    #[test]
    fn only_drops_single_session_clusters_once_20_sessions_saw_the_npc() {
        let seen = |first: u32, count: u32, x: f64| (first..first + count).map(move |i| obs_in(i, 40.0, x, 50.0, i as f64, Target));
        let eighteen: Vec<_> = seen(0, 18, 20.0).chain(seen(1000, 1, 60.0)).collect();
        let nineteen: Vec<_> = seen(0, 19, 20.0).chain(seen(1000, 1, 60.0)).collect();
        assert_eq!(zone(&merge_spawns(&eighteen, false), 40.0).len(), 2);
        assert_eq!(zone(&merge_spawns(&nineteen, false), 40.0).len(), 1);
    }

    #[test]
    fn leaves_no_kept_observation_further_than_the_radius_from_a_spawn() {
        // 10 sessions only, so no cluster is dropped; zone 40 is 35 x 23.3 yards per unit
        let mut seed = 7.0f64;
        let mut random = || {
            seed = (seed * 16807.0) % 2147483647.0;
            seed / 2147483647.0
        };
        let mut observations = Vec::new();
        for i in 0..400u32 {
            let x = js::round((20.0 + random() * 8.0) * 1000.0) / 1000.0;
            let y = js::round((40.0 + random() * 8.0) * 1000.0) / 1000.0;
            observations.push(obs_in(i % 10, 40.0, x, y, i as f64, Target));
        }
        let spawns = zone(&merge_spawns(&observations, false), 40.0);
        for observation in &observations {
            let (x, y) = (observation.value.x, observation.value.y);
            let nearest = spawns
                .iter()
                .map(|spawn| js::hypot((spawn[0] - x) * 35.0, (spawn[1] - y) * 23.33))
                .fold(f64::INFINITY, f64::min);
            assert!(nearest <= 20.5, "({x}, {y}) is {nearest} yards from the nearest spawn");
        }
    }

    #[test]
    fn does_not_let_one_sessions_many_positions_outweigh_the_sessions_of_another_cluster() {
        let mut observations: Vec<_> = (0..25).map(|i| obs_in(i, 40.0, 30.0, 30.0, i as f64, Target)).collect();
        observations.extend((0..50).map(|i| obs_in(100, 40.0, 60.0, 60.0 + i as f64 * 0.001, 100.0 + i as f64, Target)));
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn picks_the_single_quest_entity_spawn_among_well_supported_clusters() {
        // The cluster at (60, 60) has more observations, but all from one session.
        let mut observations: Vec<_> = (0..25).map(|i| obs_in(i, 40.0, 30.0, 30.0, i as f64, Npc)).collect();
        observations.extend((0..50).map(|i| obs_in(100, 40.0, 60.0, 60.0 + i as f64 * 0.001, 100.0 + i as f64, Npc)));
        assert_eq!(merge_spawns(&observations, true), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn keeps_single_session_clusters_of_rarely_seen_npcs() {
        let observations = [obs_in(1, 40.0, 30.0, 30.0, 1.0, Target), obs_in(2, 40.0, 60.0, 60.0, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0], [60.0, 60.0]])]);
    }

    #[test]
    fn places_a_cluster_at_the_median_so_an_outlier_does_not_pull_it_away() {
        let observations = [
            obs(40.0, 30.0, 30.0, 1.0, Target),
            obs(40.0, 30.1, 30.1, 2.0, Target),
            obs(40.0, 30.2, 30.2, 3.0, Target),
            obs(40.0, 30.4, 30.4, 4.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.15, 30.15]])]);
    }

    #[test]
    fn spawns_of_no_observations_are_empty() {
        assert_eq!(merge_spawns(&[], false), []);
    }

    #[test]
    fn handles_several_zones_with_several_coordinates_each() {
        let observations = [
            obs(40.0, 30.01, 86.02, 1.0, Target),
            obs(12.0, 47.46, 62.18, 2.0, Target),
            obs(40.0, 34.0, 90.0, 3.0, Target),
            obs(12.0, 52.0, 67.0, 4.0, Target),
        ];
        assert_eq!(
            merge_spawns(&observations, false),
            [(12.0, vec![[47.46, 62.18], [52.0, 67.0]]), (40.0, vec![[30.01, 86.02], [34.0, 90.0]])]
        );
    }

    #[test]
    fn reduces_an_interacted_npc_to_a_single_spawn_per_zone_at_its_interaction_positions() {
        let observations = [
            obs(40.0, 50.0, 50.0, 1.0, Npc),
            obs(40.0, 50.2, 50.0, 2.0, Npc),
            obs(40.0, 52.0, 50.0, 3.0, Npc),
            obs(40.0, 58.0, 45.0, 4.0, Target),
            obs(40.0, 58.0, 45.0, 5.0, Target),
            obs(40.0, 58.0, 45.0, 6.0, Target),
            obs(12.0, 20.0, 20.0, 7.0, Npc),
        ];
        assert_eq!(merge_spawns(&observations, false), [(12.0, vec![[20.0, 20.0]]), (40.0, vec![[50.1, 50.0]])]);
    }

    #[test]
    fn does_not_let_ignored_targets_add_support_to_an_interaction_cluster() {
        let observations = [
            obs(40.0, 50.0, 50.0, 1.0, Npc),
            obs(40.0, 50.0, 50.0, 2.0, Npc),
            obs(40.0, 60.0, 60.0, 3.0, Npc),
            obs(40.0, 60.0, 60.0, 4.0, Target),
            obs(40.0, 60.0, 60.0, 5.0, Target),
            obs(40.0, 60.0, 60.0, 6.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[50.0, 50.0]])]);
    }

    #[test]
    fn reduces_an_interacted_npcs_targets_in_a_zone_without_interactions_to_a_single_spawn() {
        let observations = [
            obs(40.0, 50.0, 50.0, 1.0, Npc),
            obs(12.0, 20.0, 20.0, 2.0, Target),
            obs(12.0, 20.1, 20.0, 3.0, Target),
            obs(12.0, 30.0, 30.0, 4.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(12.0, vec![[20.05, 20.0]]), (40.0, vec![[50.0, 50.0]])]);
    }

    #[test]
    fn ignores_interactions_of_too_few_of_a_zones_sessions() {
        // One of 20 sessions is 5%: an interaction. One of 21 is below: the targets stay.
        let targets = |sessions: u32| (1..sessions).flat_map(|s| [obs_in(s, 40.0, 30.0 + f64::from(s % 2) * 20.0, 30.0, 1.0, Target)]);
        let with_interaction = |sessions: u32| -> Vec<_> { targets(sessions).chain([obs_in(sessions, 40.0, 70.0, 70.0, 2.0, Npc)]).collect() };
        assert_eq!(merge_spawns(&with_interaction(20), false), [(40.0, vec![[70.0, 70.0]])]);
        assert_eq!(merge_spawns(&with_interaction(21), false), [(40.0, vec![[30.0, 30.0], [50.0, 30.0]])]);
    }

    #[test]
    fn questpoi_overrides_questnpc_and_all_other_coordinates() {
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Target),
            obs(12.0, 47.46, 62.18, 20.0, QuestNpc),
            obs(40.0, 50.0, 70.0, 30.0, QuestPoi),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[50.0, 70.0]])]);
    }

    // describe("mergeZoneID")

    #[test]
    fn zone_id_is_the_most_observed_zone() {
        let observations = [
            obs(40.0, 30.01, 86.02, 1.0, Npc),
            obs(40.0, 31.0, 87.0, 2.0, Npc),
            obs(12.0, 47.46, 62.18, 3.0, Npc),
            obs(40.0, 32.0, 88.0, 4.0, Npc),
            obs(12.0, 48.0, 63.0, 5.0, Npc),
        ];
        assert_eq!(merge_zone_id(&observations), 40.0);
    }

    #[test]
    fn zone_id_ties_go_to_the_higher_token_priority() {
        // Zone 40 (npc, 2) beats zone 12 (target, 1).
        assert_eq!(merge_zone_id(&[obs(12.0, 47.46, 62.18, 1.0, Target), obs(40.0, 30.01, 86.02, 2.0, Npc)]), 40.0);
    }

    #[test]
    fn zone_id_equal_weights_go_to_the_zone_seen_first() {
        assert_eq!(merge_zone_id(&[obs(12.0, 47.46, 62.18, 1.0, Npc), obs(40.0, 30.01, 86.02, 2.0, Npc)]), 12.0);
    }

    #[test]
    fn zone_id_only_counts_questpoi_zones_when_questpoi_exists() {
        let observations = [
            obs(12.0, 1.0, 1.0, 10.0, QuestNpc),
            obs(12.0, 2.0, 2.0, 20.0, QuestNpc),
            obs(40.0, 50.0, 70.0, 30.0, QuestPoi),
        ];
        assert_eq!(merge_zone_id(&observations), 40.0);
    }

    // Not in the TS tests: the JS behaviour the port has to reproduce.

    #[test]
    fn zones_come_out_in_js_property_order() {
        let observations = [
            obs(1519.0, 1.0, 1.0, 1.0, Target),
            obs(-1.0, 2.0, 2.0, 2.0, Target),
            obs(12.0, 3.0, 3.0, 3.0, Target),
            obs(0.5, 4.0, 4.0, 4.0, Target),
        ];
        let zones: Vec<f64> = merge_spawns(&observations, false).into_iter().map(|(zone, _)| zone).collect();
        assert_eq!(zones, [12.0, 1519.0, -1.0, 0.5]);
    }
}
