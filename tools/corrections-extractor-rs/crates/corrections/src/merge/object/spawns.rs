//! The merges of object spawns and object zoneID. zoneID is a port of
//! `extract/merge/object/spawns.ts`; spawns are clustered as npc spawns are since December 2026.
//!
//! spawns: per zone, the observed coordinates clustered around their densest spots, as npc
//! spawns are (see `npc::spawns`), with a radius for how close a player is to an object when it
//! is observed.
//! zoneID: the zone with the most observations, weighted by token.
//!
//! Both receive, per object, its observed spawns followed by the quest turn-in POIs attached
//! to it (token `questpoi`).

use crate::merge::npc::spawns::{cluster_by_zone, CoordSupport};
use crate::merge::spawn::{best_coordinates_by_zone, coord_key, distinct_coordinates_by_zone, find_exclusive_token, with_instances, CoordKey};
use crate::observation::Observation;
use crate::observers::spawn::{SpawnObservation, SpawnToken};
use std::collections::HashMap;

/// Identical to the npc merge in TS.
pub use crate::merge::spawn::{merge_zone_id, Spawns};

/// Tokens whose coordinates replace all other sources, in priority order. A loot needs the
/// player next to the object, like questnpc.
const EXCLUSIVE_TOKENS: [SpawnToken; 3] = [SpawnToken::QuestPoi, SpawnToken::QuestNpc, SpawnToken::Loot];

/// Positions within this many yards of a cluster's centre are one object, so positions up to twice
/// as far apart can be. Players loot an object, or open its window or quest dialog, from all its
/// sides: in December 2026, 90% of the positions mailboxes were seen from lay within 5 yards of the
/// mailbox, and one looted node's positions spread over about 13 by 9 yards. 5% of the loots of an
/// object id half a minute or more apart in one session (another node) lay within 10 yards of each
/// other: a wider radius merges more nodes standing close together.
const OBJECT_SPAWN_CLUSTER_RADIUS_YARDS: f64 = 10.0;

/// Merges spawn observations into the Questie spawns table.
///
/// questpoi observations overrule all others, then questnpc, then loot: when present, only that
/// token's coordinates are kept. Without any, each coordinate keeps its highest-priority token.
/// The dungeons an object was looted in are added as `[-1, -1]`, see `with_instances`.
///
/// The positions are clustered and the clusters only a few of the object's sessions saw dropped,
/// as npc spawns are. With `single_spawn_per_zone` (quest givers and enders, which stand still)
/// only the cluster with the most observations is kept per zone. Unlike an npc, an object a
/// window was opened for is not reduced to one spawn per zone: one id can stand in many places.
pub fn merge_spawns(observations: &[Observation<SpawnObservation>], single_spawn_per_zone: bool) -> Spawns {
    with_instances(observations, |seen| merge_positions(seen, single_spawn_per_zone))
}

fn merge_positions(observations: &[Observation<SpawnObservation>], single_spawn_per_zone: bool) -> Spawns {
    let exclusive_token = find_exclusive_token(observations, &EXCLUSIVE_TOKENS);
    let used: Vec<&Observation<SpawnObservation>> = observations
        .iter()
        .filter(|obs| exclusive_token.is_none_or(|token| obs.value.token == token))
        .collect();
    let mut support: HashMap<CoordKey, CoordSupport> = HashMap::new();
    for obs in &used {
        let spawn = &obs.value;
        let coord = support.entry(coord_key(spawn.zone_id, spawn.x, spawn.y)).or_default();
        coord.observations += 1;
        coord.sessions.insert(obs.session);
    }
    let spawns = used.iter().map(|obs| &obs.value);
    let by_zone = match exclusive_token {
        Some(_) => distinct_coordinates_by_zone(spawns),
        None => best_coordinates_by_zone(spawns),
    };
    cluster_by_zone(by_zone, &support, single_spawn_per_zone, OBJECT_SPAWN_CLUSTER_RADIUS_YARDS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{Confidence, SessionId};
    use crate::observers::spawn::SpawnToken::{self, Instance, Loot, Npc, QuestNpc, QuestPoi, SoftInteract, Target};

    fn obs(zone_id: f64, x: f64, y: f64, t: f64, token: SpawnToken) -> Observation<SpawnObservation> {
        Observation::new(2843, SpawnObservation { zone_id, x, y, token }, Confidence::High, t)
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
    fn places_an_object_looted_in_a_dungeon_at_minus_one_in_that_dungeon() {
        let observations = [obs(16871.0, -1.0, -1.0, 1.0, Instance)];
        assert_eq!(merge_spawns(&observations, false), [(16871.0, vec![[-1.0, -1.0]])]);
        assert_eq!(merge_zone_id(&observations), 16871.0);
    }

    #[test]
    fn keeps_the_positions_of_an_object_looted_in_a_dungeon_and_seen_outside_it() {
        let observations = [obs(16871.0, -1.0, -1.0, 1.0, Instance), obs(40.0, 30.0, 30.0, 2.0, Loot)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]]), (16871.0, vec![[-1.0, -1.0]])]);
    }

    #[test]
    fn only_keeps_loot_coordinates_when_an_object_was_looted() {
        let observations = [obs(40.0, 30.0, 30.0, 1.0, Loot), obs(40.0, 60.0, 60.0, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn only_keeps_loot_coordinates_when_an_object_was_looted_and_soft_interacted_with() {
        let observations = [obs(40.0, 30.0, 30.0, 1.0, Loot), obs(40.0, 60.0, 60.0, 2.0, SoftInteract)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn keeps_the_soft_interact_position_where_it_shares_a_coordinate_with_a_target() {
        let observations = [obs(40.0, 30.0, 30.0, 1.0, Target), obs(40.0, 30.0, 30.0, 2.0, SoftInteract)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.0, 30.0]])]);
    }

    #[test]
    fn builds_the_zone_to_coordinates_table() {
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Target),
            obs(40.0, 30.01, 86.02, 20.0, Target),
            obs(12.0, 47.46, 62.18, 30.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(12.0, vec![[47.46, 62.18]]), (40.0, vec![[30.01, 86.02]])]);
    }

    #[test]
    fn clusters_nearby_coordinates_into_one_at_their_median() {
        // The duplicate (30.01, 86.02) is deduplicated first; the median of the two left is their
        // mean, (86.02 + 86.03) / 2, which rounds to 86.03.
        let observations = [
            obs(40.0, 30.01, 86.02, 10.0, Target),
            obs(40.0, 30.01, 86.02, 20.0, Target),
            obs(40.0, 30.01, 86.03, 30.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[30.01, 86.03]])]);
    }

    #[test]
    fn spawns_of_no_observations_are_empty() {
        assert_eq!(merge_spawns(&[], false), []);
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
            obs(40.0, 35.0, 90.0, 20.0, QuestNpc),
            obs(12.0, 47.46, 62.18, 30.0, QuestNpc),
            obs(40.0, 30.01, 86.02, 40.0, Target),
        ];
        assert_eq!(
            merge_spawns(&observations, false),
            [(12.0, vec![[47.46, 62.18]]), (40.0, vec![[30.01, 86.02], [35.0, 90.0]])]
        );
    }

    #[test]
    fn places_a_tight_group_at_its_median() {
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
            obs(40.0, 10.0, 50.0, 1.0, Target),
            obs(40.0, 30.0, 60.0, 2.0, Target),
            obs(40.0, 30.2, 60.0, 3.0, Target),
            obs(12.0, 47.46, 62.18, 4.0, Target),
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
            obs(40.0, 10.0, 50.0, 1.0, Target),
            obs(40.0, 10.0, 50.0, 2.0, Target),
            obs(40.0, 10.0, 50.0, 3.0, Target),
            obs(40.0, 30.0, 60.0, 4.0, Target),
            obs(40.0, 30.2, 60.0, 5.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, true), [(40.0, vec![[10.0, 50.0]])]);
    }

    #[test]
    fn keeps_every_cluster_for_entities_that_are_not_quest_entities() {
        let observations = [obs(40.0, 10.0, 50.0, 1.0, Target), obs(40.0, 30.0, 60.0, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.0, 50.0], [30.0, 60.0]])]);
    }

    #[test]
    fn collapses_spawns_a_player_in_range_of_one_object_makes_in_a_small_zone() {
        // Ironforge's mailbox 650593 is seen from 3 spots 6 to 11 yards apart: one object.
        let observations = [
            obs(1537.0, 32.91, 64.71, 1.0, Target),
            obs(1537.0, 33.36, 65.69, 2.0, Target),
            obs(1537.0, 33.45, 63.69, 3.0, Target),
        ];
        assert_eq!(zone(&merge_spawns(&observations, false), 1537.0).len(), 1);
        // The same map distance in Dun Morogh is 80 yards or more: separate objects.
        let observations = [obs(1.0, 32.91, 64.71, 1.0, Target), obs(1.0, 33.45, 61.2, 3.0, Target)];
        assert_eq!(zone(&merge_spawns(&observations, false), 1.0).len(), 2);
    }

    #[test]
    fn makes_one_spawn_of_positions_within_the_radius_of_one_object() {
        let observations = [
            obs(1537.0, 50.0, 50.0, 1.0, Target),
            obs(1537.0, 51.0, 50.0, 2.0, Target),
            obs(1537.0, 50.5, 51.2, 3.0, Target),
        ];
        assert_eq!(merge_spawns(&observations, false), [(1537.0, vec![[50.5, 50.0]])]);
    }

    /// `obs` seen in its own session.
    fn obs_in(session: u32, zone_id: f64, x: f64, y: f64, t: f64, token: SpawnToken) -> Observation<SpawnObservation> {
        Observation {
            session: SessionId(session),
            ..obs(zone_id, x, y, t, token)
        }
    }

    #[test]
    fn drops_clusters_only_a_few_of_the_sessions_saw() {
        // Ironforge's mailbox: 400 sessions stood at one spot, strays passed by elsewhere.
        let mut observations: Vec<_> = (0..400).map(|s| obs_in(s, 1537.0, 33.0, 65.0, 1.0, Target)).collect();
        observations.extend(
            [(26.15, 72.2), (29.87, 62.72), (34.09, 58.33), (38.0, 66.0)]
                .iter()
                .enumerate()
                .map(|(i, &(x, y))| obs_in(1000 + i as u32, 1537.0, x, y, 2.0, Target)),
        );
        assert_eq!(merge_spawns(&observations, false), [(1537.0, vec![[33.0, 65.0]])]);
    }

    #[test]
    fn keeps_a_cluster_enough_of_the_sessions_saw() {
        let mut observations: Vec<_> = (0..400).map(|s| obs_in(s, 40.0, 10.0, 50.0, 1.0, Target)).collect();
        observations.extend((400..420).map(|s| obs_in(s, 40.0, 30.0, 60.0, 2.0, Target)));
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.0, 50.0], [30.0, 60.0]])]);
    }

    #[test]
    fn keeps_every_cluster_of_an_object_few_sessions_saw() {
        let observations = [obs_in(1, 40.0, 10.0, 50.0, 1.0, Target), obs_in(2, 40.0, 30.0, 60.0, 2.0, Target)];
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.0, 50.0], [30.0, 60.0]])]);
    }

    #[test]
    fn keeps_an_objects_spawns_separate_when_they_are_spread_out() {
        let observations = [
            obs(40.0, 10.0, 10.0, 1.0, Target),
            obs(40.0, 10.0, 12.0, 2.0, Target),
            obs(40.0, 10.0, 14.0, 3.0, Target),
        ];
        // 2 map units in Westfall are 47 yards.
        assert_eq!(merge_spawns(&observations, false), [(40.0, vec![[10.0, 10.0], [10.0, 12.0], [10.0, 14.0]])]);
    }

    #[test]
    fn groups_the_same_map_distance_more_widely_in_a_small_zone() {
        let spread = |zone_id| {
            [
                obs(zone_id, 50.0, 50.0, 1.0, Target),
                obs(zone_id, 50.8, 50.0, 2.0, Target),
                obs(zone_id, 56.6, 50.0, 3.0, Target),
                obs(zone_id, 57.4, 50.0, 4.0, Target),
            ]
        };
        assert_eq!(merge_spawns(&spread(1537.0), false), [(1537.0, vec![[50.4, 50.0], [57.0, 50.0]])]);
        assert_eq!(zone(&merge_spawns(&spread(40.0), false), 40.0).len(), 4);
    }

    #[test]
    fn does_not_chain_a_line_of_nearby_points_into_one_cluster() {
        let line = [10.0, 10.4, 10.8, 11.2, 11.6, 12.0, 12.4];
        let observations: Vec<_> = line.iter().enumerate().map(|(i, &x)| obs(40.0, x, 50.0, i as f64 + 1.0, Target)).collect();
        // Points 14 yards apart: each pair fits around one centre, the 84-yard line does not.
        assert_eq!(
            merge_spawns(&observations, false),
            [(40.0, vec![[10.2, 50.0], [11.0, 50.0], [11.8, 50.0], [12.4, 50.0]])]
        );
    }

    #[test]
    fn rounds_a_single_questnpc_coordinate_to_2_decimals() {
        assert_eq!(merge_spawns(&[obs(40.0, 30.123, 86.456, 1.0, QuestNpc)], false), [(40.0, vec![[30.12, 86.46]])]);
    }

    #[test]
    fn rounds_a_single_fallback_coordinate_to_2_decimals() {
        assert_eq!(merge_spawns(&[obs(40.0, 47.123, 62.456, 1.0, Target)], false), [(40.0, vec![[47.12, 62.46]])]);
    }

    #[test]
    fn handles_several_zones_with_several_coordinates_each() {
        let observations = [
            obs(40.0, 30.01, 86.02, 1.0, Target),
            obs(12.0, 47.46, 62.18, 2.0, Target),
            obs(40.0, 35.0, 90.0, 3.0, Target),
            obs(12.0, 52.0, 66.0, 4.0, Target),
        ];
        assert_eq!(
            merge_spawns(&observations, false),
            [(12.0, vec![[47.46, 62.18], [52.0, 66.0]]), (40.0, vec![[30.01, 86.02], [35.0, 90.0]])]
        );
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

    #[test]
    fn zone_id_is_the_most_observed_zone() {
        let observations = [
            obs(40.0, 30.01, 86.02, 1.0, Target),
            obs(40.0, 31.0, 87.0, 2.0, Target),
            obs(12.0, 47.46, 62.18, 3.0, Target),
            obs(40.0, 32.0, 88.0, 4.0, Target),
            obs(12.0, 48.0, 63.0, 5.0, Target),
        ];
        assert_eq!(merge_zone_id(&observations), 40.0);
    }

    #[test]
    fn zone_id_of_no_observations_is_0() {
        assert_eq!(merge_zone_id(&[]), 0.0);
    }

    #[test]
    fn zone_id_ties_go_to_the_higher_token_priority() {
        assert_eq!(merge_zone_id(&[obs(12.0, 47.46, 62.18, 1.0, Target), obs(40.0, 30.01, 86.02, 2.0, Npc)]), 40.0);
    }

    #[test]
    fn zone_id_equal_weights_go_to_the_zone_seen_first() {
        assert_eq!(
            merge_zone_id(&[obs(12.0, 47.46, 62.18, 1.0, Target), obs(40.0, 30.01, 86.02, 2.0, Target)]),
            12.0
        );
    }

    #[test]
    fn zone_id_weights_questnpc_above_two_targets() {
        let observations = [
            obs(12.0, 47.46, 62.18, 1.0, Target),
            obs(12.0, 48.0, 63.0, 2.0, Target),
            obs(40.0, 30.01, 86.02, 3.0, QuestNpc),
        ];
        assert_eq!(merge_zone_id(&observations), 40.0);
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
}
