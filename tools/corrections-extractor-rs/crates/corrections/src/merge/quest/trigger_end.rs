//! The merge of questKeys.triggerEnd. Port of `extract/merge/quest/triggerEnd.ts`.
//!
//! [`merge`] makes one text and one position of the samples of every session;
//! [`credit_completions`] counts who completed each credited objective, for the objectives merge.

use crate::aggregate::Num;
use crate::js;
use crate::merge::npc::zone_sizes::zone_size_yards;
use crate::merge::sessions::ContributorId;
use crate::observation::{Confidence, Observation, SessionId};
use crate::observers::quest::trigger_end::QuestTriggerEndValue;
use indexmap::IndexMap;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// A credited text counts as another objective when seen in at least 1 / MIN_OBJECTIVE_SHARE of
/// the winner's samples.
const MIN_OBJECTIVE_SHARE: usize = 5;

struct CoordTally {
    position: (f64, f64),
    count: usize,
    latest_t: f64,
}

struct ZoneTally {
    id: f64,
    count: usize,
    latest_t: f64,
    /// Keyed like TS's `${x},${y}`: String(n) tells numbers apart exactly as Num does.
    coords: IndexMap<(Num, Num), CoordTally>,
}

/// Contributors who completed each credited objective (medium confidence), by its text: how many
/// completions a quest's progress matches must explain a share of (TS
/// `mergeObjectivesWithCompletions`). A lower bound: completions not seen unfinished first, or
/// without a position, have no such observation. `contributor_of` names the contributor of a
/// session.
pub fn credit_completions(observations: &[Observation<QuestTriggerEndValue>], contributor_of: impl Fn(SessionId) -> ContributorId) -> HashMap<String, usize> {
    let mut completed_by: HashMap<&str, HashSet<ContributorId>> = HashMap::new();
    for obs in observations.iter().filter(|obs| obs.confidence == Confidence::Medium) {
        completed_by.entry(&obs.value.text).or_default().insert(contributor_of(obs.session));
    }
    completed_by
        .into_iter()
        .map(|(text, contributors)| (text.to_owned(), contributors.len()))
        .collect()
}

/// Completions closer than this many yards to a position count towards its density. Positions are
/// recorded where the player stood when the objective completed, which scatters them around the
/// spot.
const CLUSTER_RADIUS_YARDS: f64 = 30.0;

/// Zones without a known size use this many yards per map unit (as for NPC spawns).
const FALLBACK_YARDS_PER_UNIT: f64 = 40.0;

/// TS `densestPosition`: the position with the most completions within CLUSTER_RADIUS_YARDS,
/// itself included: the centre of where most players completed the objective. The most repeated
/// exact position is no such centre: with many completions, nearly every position is unique. Ties
/// break to the most recent sample.
fn densest_position(coords: &IndexMap<(Num, Num), CoordTally>, zone_id: f64) -> Option<&CoordTally> {
    let (yards_per_x, yards_per_y) = zone_size_yards(zone_id).map_or((FALLBACK_YARDS_PER_UNIT, FALLBACK_YARDS_PER_UNIT), |[x, y]| (x / 100.0, y / 100.0));
    let points: Vec<(&CoordTally, f64, f64)> = coords
        .values()
        .map(|coord| (coord, coord.position.0 * yards_per_x, coord.position.1 * yards_per_y))
        .collect();
    // A grid of radius-sized cells: a position's neighbours are in its own and the 8 adjacent
    // cells. Cells are keyed by their floored coordinates as numbers, as TS keys them by their
    // strings (NaN and Infinity included).
    let cell_of = |value: f64| (value / CLUSTER_RADIUS_YARDS).floor();
    let mut grid: HashMap<(Num, Num), Vec<usize>> = HashMap::new();
    for (index, &(_, x, y)) in points.iter().enumerate() {
        grid.entry((Num(cell_of(x)), Num(cell_of(y)))).or_default().push(index);
    }

    let mut best: Option<(&CoordTally, usize)> = None;
    for &(coord, x, y) in &points {
        let mut density = 0;
        for dx in [-1.0, 0.0, 1.0] {
            for dy in [-1.0, 0.0, 1.0] {
                for &other in grid.get(&(Num(cell_of(x) + dx), Num(cell_of(y) + dy))).into_iter().flatten() {
                    let (other_coord, other_x, other_y) = points[other];
                    if js::hypot(other_x - x, other_y - y) <= CLUSTER_RADIUS_YARDS {
                        density += other_coord.count;
                    }
                }
            }
        }
        if best.is_none_or(|(best, best_density)| density > best_density || (density == best_density && coord.latest_t > best.latest_t)) {
            best = Some((coord, density));
        }
    }
    best.map(|(coord, _)| coord)
}

/// Zone selection: the preferred zone wins; then more observations, more recent, lower id.
fn better_zone(zone: &ZoneTally, best: &ZoneTally, preferred_zone: Option<f64>) -> bool {
    if let Some(preferred) = preferred_zone {
        let is_preferred = zone.id == preferred;
        if is_preferred != (best.id == preferred) {
            return is_preferred;
        }
    }
    if zone.count != best.count {
        return zone.count > best.count;
    }
    if zone.latest_t != best.latest_t {
        return zone.latest_t > best.latest_t;
    }
    zone.id < best.id
}

/// Merges repeated samples of one quest's completed event objective into Questie's triggerEnd,
/// which carries one zone with one coordinate pair:
///
/// 0. Only samples of the highest confidence count: event objectives seen completing beat
///    credited monster objectives, and both beat event objectives first seen already completed
///    (usually the login position).
/// 1. The text seen most often wins, ties going to the most recent sample. Credited monster
///    objectives (medium confidence) are only exported when one objective was credited: with
///    several, the single triggerEnd would leave the others out, so nothing is exported (None).
///    Texts seen in fewer than a fifth of the winner's samples are typo variants, not other
///    objectives. Only samples with the winning text count.
/// 2. The zone is `preferred_zone` (the quest's zoneOrSort) when any sample observed it;
///    otherwise the zone with the most observations, then the most recent, then the lowest id.
/// 3. Within that zone, the position with the most completions within CLUSTER_RADIUS_YARDS
///    wins; ties go to the most recent sample.
pub fn merge(observations: &[Observation<QuestTriggerEndValue>], preferred_zone: Option<f64>) -> Option<QuestTriggerEndValue> {
    let confidence = observations.iter().map(|o| o.confidence).max().unwrap_or(Confidence::Low);
    let observations: Vec<&Observation<QuestTriggerEndValue>> = observations.iter().filter(|o| o.confidence == confidence).collect();
    // Text -> (samples, latest t), in the order texts are first seen.
    let mut texts: IndexMap<&str, (usize, f64)> = IndexMap::new();
    for observation in observations.iter().filter(|o| !js::trim(&o.value.text).is_empty()) {
        let tally = texts.entry(observation.value.text.as_str()).or_insert((0, 0.0));
        tally.0 += 1;
        tally.1 = js::max(&[tally.1, observation.t]);
    }
    let mut ranked: Vec<(&str, (usize, f64))> = texts.into_iter().collect();
    // `b.count - a.count || b.latestT - a.latestT`, stable; a NaN difference reads as equal.
    ranked.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| (b.1 .1 - a.1 .1).partial_cmp(&0.0).unwrap_or(Ordering::Equal)));
    let Some(&(winning_text, (winner_count, _))) = ranked.first() else {
        return Some(QuestTriggerEndValue {
            text: String::new(),
            locations: Vec::new(),
        });
    };
    let other_objectives = ranked[1..].iter().any(|(_, (count, _))| count * MIN_OBJECTIVE_SHARE >= winner_count);
    if confidence == Confidence::Medium && other_objectives {
        return None;
    }
    let latest_text = &winning_text.to_owned();
    let without_location = || {
        Some(QuestTriggerEndValue {
            text: latest_text.clone(),
            locations: Vec::new(),
        })
    };

    let mut zones: IndexMap<Num, ZoneTally> = IndexMap::new();
    for observation in observations.iter().copied().filter(|o| o.value.text == *latest_text) {
        for (zone_id, positions) in &observation.value.locations {
            // `Number(zoneKey)` of the key `String(zoneID)` gives the number back.
            if !zone_id.is_finite() {
                continue;
            }
            let tally = zones.entry(Num(*zone_id)).or_insert_with(|| ZoneTally {
                id: *zone_id + 0.0,
                count: 0,
                latest_t: 0.0,
                coords: IndexMap::new(),
            });
            tally.count += 1;
            tally.latest_t = js::max(&[tally.latest_t, observation.t]);
            for &position in positions {
                let coord = tally.coords.entry((Num(position.0), Num(position.1))).or_insert(CoordTally {
                    position,
                    count: 0,
                    latest_t: 0.0,
                });
                coord.count += 1;
                coord.latest_t = js::max(&[coord.latest_t, observation.t]);
            }
        }
    }

    let mut best_zone: Option<&ZoneTally> = None;
    for zone in zones.values() {
        if best_zone.is_none_or(|best| better_zone(zone, best, preferred_zone)) {
            best_zone = Some(zone);
        }
    }
    let Some(best_zone) = best_zone else { return without_location() };

    let Some(best_coord) = densest_position(&best_zone.coords, best_zone.id) else {
        return without_location();
    };

    Some(QuestTriggerEndValue {
        text: latest_text.clone(),
        locations: vec![(best_zone.id, vec![best_coord.position])],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::SessionId;

    /// `[text, {zone: [[x, y], ...], ...}]`, zones given in JS property order.
    fn value(text: &str, locations: &[(f64, &[(f64, f64)])]) -> QuestTriggerEndValue {
        QuestTriggerEndValue {
            text: text.to_owned(),
            locations: locations.iter().map(|&(zone, coords)| (zone, coords.to_vec())).collect(),
        }
    }

    fn obs(value: QuestTriggerEndValue, t: f64) -> Observation<QuestTriggerEndValue> {
        Observation {
            entity_id: 33,
            value,
            confidence: Confidence::High,
            t,
            session: SessionId(0),
        }
    }

    /// The merge of samples that export a triggerEnd.
    fn merge_one(observations: &[Observation<QuestTriggerEndValue>], preferred_zone: Option<f64>) -> QuestTriggerEndValue {
        merge(observations, preferred_zone).expect("a triggerEnd")
    }

    /// A credited monster objective's sample (medium confidence).
    fn credit(text: &str, t: f64) -> Observation<QuestTriggerEndValue> {
        Observation {
            confidence: Confidence::Medium,
            ..obs(value(text, &[(616.0, &[(62.96, 82.83)])]), t)
        }
    }

    #[test]
    fn counts_the_distinct_contributors_of_each_credited_objective() {
        let in_session = |observation: Observation<QuestTriggerEndValue>, session: u32| Observation {
            session: SessionId(session),
            ..observation
        };
        let observations = [
            in_session(credit("Ruined Catapult reclaimed", 1.0), 1),
            in_session(credit("Ruined Catapult reclaimed", 2.0), 2),
            // Session 3 is contributor 1's too.
            in_session(credit("Ruined Catapult reclaimed", 3.0), 3),
            in_session(credit("Ruined Ballista reclaimed", 4.0), 4),
            // Events (high and low confidence) are no credits.
            in_session(obs(value("Ruined Catapult reclaimed", &[]), 5.0), 5),
        ];
        let completions = credit_completions(&observations, |session| ContributorId(if session.0 == 3 { 1 } else { session.0 }));
        assert_eq!(
            completions,
            HashMap::from([("Ruined Catapult reclaimed".to_owned(), 2), ("Ruined Ballista reclaimed".to_owned(), 1)])
        );
    }

    #[test]
    fn merge_exports_nothing_when_several_objectives_of_the_quest_were_credited() {
        let observations: Vec<_> = (0..5)
            .flat_map(|t| {
                [
                    credit("Ruined Catapult reclaimed", t as f64),
                    credit("Ruined Ballista reclaimed", t as f64 + 0.5),
                ]
            })
            .collect();
        assert_eq!(merge(&observations, None), None);
    }

    #[test]
    fn merge_ignores_rare_variants_of_the_credited_text() {
        let mut observations: Vec<_> = (0..10).map(|t| credit("Receive Instructions from Randal Emerson", t as f64)).collect();
        observations.push(credit("Recieve Instructions from Randal Emerson", 20.0));
        assert_eq!(
            merge(&observations, None),
            Some(value("Receive Instructions from Randal Emerson", &[(616.0, &[(62.96, 82.83)])]))
        );
    }

    #[test]
    fn merge_exports_exactly_one_zone_with_one_coordinate_pair() {
        let merged = merge_one(
            &[
                obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64), (57.0, 62.0)])]), 10.0),
                // `{40: ..., 12: ...}` iterates zone 12 first in JS.
                obs(value("Light the campfire", &[(12.0, &[(30.0, 40.0)]), (40.0, &[(56.11, 61.64)])]), 20.0),
            ],
            None,
        );
        assert_eq!(merged, value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]));
    }

    #[test]
    fn merge_prefers_the_quests_zone_or_sort_zone_when_any_sample_observed_it() {
        // The preferred zone beats a zone with more and newer samples.
        let merged = merge_one(
            &[
                obs(value("Light the campfire", &[(12.0, &[(47.46, 62.18)])]), 10.0),
                obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 20.0),
                obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 30.0),
            ],
            // zoneOrSort resolved Elwynn Forest for this quest
            Some(12.0),
        );
        assert_eq!(merged, value("Light the campfire", &[(12.0, &[(47.46, 62.18)])]));
    }

    #[test]
    fn merge_falls_back_to_the_most_observed_zone_when_the_preferred_one_was_never_observed() {
        let merged = merge_one(
            &[
                obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 10.0),
                obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 20.0),
                obs(value("Light the campfire", &[(12.0, &[(30.0, 40.0)])]), 30.0),
            ],
            Some(999.0),
        );
        assert_eq!(merged, value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]));
    }

    #[test]
    fn merge_breaks_zone_count_ties_by_the_most_recent_sample_then_the_lowest_zone_id() {
        let earlier = obs(value("Light the campfire", &[(12.0, &[(30.0, 40.0)])]), 10.0);
        let later = obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 20.0);
        // Equal counts: the more recent sample (zone 40) wins.
        assert_eq!(
            merge_one(&[earlier.clone(), later], None),
            value("Light the campfire", &[(40.0, &[(56.11, 61.64)])])
        );
        // Equal counts and recency: the lowest zone id wins, whichever zone is met first.
        let same_time = obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 10.0);
        assert_eq!(merge_one(&[same_time, earlier], None), value("Light the campfire", &[(12.0, &[(30.0, 40.0)])]));
    }

    #[test]
    fn merge_picks_the_position_most_other_completions_are_close_to_not_the_most_repeated_pair() {
        // Westfall (zone 40) is 35 yards per map unit: 56.5,61.6 is within 30 yards of both other
        // spread points, which are 35 yards apart; the repeated pair is far away.
        let at = |x: f64, y: f64, t: f64| obs(value("Light the campfire", &[(40.0, &[(x, y)])]), t);
        let observations = [
            at(56.0, 61.6, 1.0),
            at(56.5, 61.6, 2.0),
            at(57.0, 61.6, 3.0),
            at(70.0, 20.0, 4.0),
            at(70.0, 20.0, 5.0),
        ];
        assert_eq!(merge_one(&observations, None), value("Light the campfire", &[(40.0, &[(56.5, 61.6)])]));
    }

    #[test]
    fn merge_measures_the_distance_between_completions_in_the_zones_yards() {
        // 0.8 map units are 28 yards in Westfall (35 per unit), close enough to count, though 32
        // at the 40 yards per unit of a zone without a known size.
        let at = |x: f64, y: f64, t: f64| obs(value("Light the campfire", &[(40.0, &[(x, y)])]), t);
        let observations = [at(56.0, 61.6, 1.0), at(56.8, 61.6, 2.0), at(70.0, 20.0, 3.0)];
        assert_eq!(merge_one(&observations, None), value("Light the campfire", &[(40.0, &[(56.8, 61.6)])]));
    }

    #[test]
    fn merge_breaks_ties_between_equally_dense_positions_by_the_most_recent_sample() {
        let at = |x: f64, y: f64, t: f64| obs(value("Light the campfire", &[(40.0, &[(x, y)])]), t);
        assert_eq!(
            merge_one(&[at(10.0, 10.0, 1.0), at(80.0, 80.0, 2.0)], None),
            value("Light the campfire", &[(40.0, &[(80.0, 80.0)])])
        );
    }

    #[test]
    fn merge_only_uses_the_samples_of_the_highest_confidence() {
        let with = |confidence, observation: Observation<QuestTriggerEndValue>| Observation { confidence, ..observation };
        let observations = [
            obs(value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), 10.0),
            with(Confidence::Medium, obs(value("Pouch thrown into the sea", &[(45.0, &[(15.48, 70.44)])]), 20.0)),
            with(Confidence::Low, obs(value("Light the campfire", &[(12.0, &[(30.0, 40.0)])]), 30.0)),
            with(Confidence::Low, obs(value("Light the campfire", &[(12.0, &[(30.0, 40.0)])]), 40.0)),
        ];
        assert_eq!(merge_one(&observations, None), value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]));
    }

    #[test]
    fn merge_of_no_samples_has_no_location() {
        assert_eq!(merge_one(&[], None), value("", &[]));
    }
}
