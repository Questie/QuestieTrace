//! questKeys.triggerEnd - Questie field 9: `{text, {[zoneID] = {coordPair, ...}}}`. Port of
//! `extract/observers/quest/triggerEnd.ts`.
//!
//! Event objectives are completed by the player in the world rather than by an entity
//! interaction. C_QuestLog.GetQuestObjectives exposes their text and finished state; a
//! completed sample is correlated with the player's map position. Samples repeat the finished
//! state long after the completion, so a location is recorded only on an objective's
//! incomplete->complete transition, or on its first sample when it is first seen finished. That
//! sample usually comes from the session start, so its position is where the player logged in: it
//! gets low confidence and only counts for quests without an observed transition.
//!
//! Some objectives of type "monster" are credited without any NPC being interacted with
//! (Blizzard uses invisible credit NPCs, e.g. "0/1 Pouch of Tomb Dust thrown into the sea behind
//! Stromgarde"). Their name matches no NPC the player ever saw, so they are exported here too, at
//! medium confidence. Only a single-credit objective (numRequired 1) that is seen turning
//! finished counts: a first completed sample says nothing about where the player was. Talk
//! objectives ("Speak with X", "Elder X met") are matched to their NPC in objectives.rs instead.

use crate::aggregate::Num;
use crate::js;
use crate::observation::{Confidence, ContributorId, Observation, SessionId};
use crate::observers::npc::zone_sizes::zone_size_yards;
use crate::observers::quest::objectives::{monster_objective_names_npc, observed_npc_names, strip_objective_progress, talk_objective_icon, REDACTED_NAME};
use crate::probes::{locale_at, player_pos_at, player_zone_at, to_questie_map_position};
use indexmap::IndexMap;
use rustc_hash::FxHashMap;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use trace_data::stream::emulated_list;
use trace_data::stream::{entry_t, entry_v, get_stream, param_keys};
use trace_data::{KeyRef, Session, Value};

const OBJECTIVES: &str = "C_QuestLog.GetQuestObjectives";

/// A credited text counts as another objective when seen in at least 1 / MIN_OBJECTIVE_SHARE of
/// the winner's samples.
const MIN_OBJECTIVE_SHARE: usize = 5;

/// TS `QuestTriggerEndValue`, JS shape `[text, {[zoneID]: [[x, y], ...]}]`.
#[derive(Clone, Debug, PartialEq)]
pub struct QuestTriggerEndValue {
    pub text: String,
    /// The `{[zoneID]: [[x, y], ...]}` table as (zoneID, coordinates) pairs, in JS property
    /// order with unique zones. Observations and merges hold at most one zone with one pair.
    pub locations: Vec<(f64, Vec<(f64, f64)>)>,
}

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

pub fn observe(session: &Session) -> Vec<Observation<QuestTriggerEndValue>> {
    let mut observations = Vec::new();
    let Some(objectives_root) = session.function(OBJECTIVES).filter(|root| !root.is_array()) else {
        return observations;
    };

    // The names of the NPCs seen in the session, looked up once, when a monster objective first
    // needs them.
    let mut npc_names: Option<HashSet<String>> = None;
    for quest_id_key in param_keys(objectives_root) {
        let quest_id = js::number(&quest_id_key);
        if !quest_id.is_finite() {
            continue;
        }
        // Objective text -> finished state of its previous sample. Repeated completed samples are
        // stale re-reads, not completions, so only the transition emits. A sample without a
        // position only records an unfinished state: a completion in it is left for the next
        // positioned sample to emit.
        let mut previous_finished: FxHashMap<String, bool> = FxHashMap::default();
        let mut previous_monster_finished: FxHashMap<String, bool> = FxHashMap::default();

        for entry in get_stream(session, OBJECTIVES, &[KeyRef::Str(&quest_id_key)]).unwrap_or(&[]) {
            let t = entry_t(entry);
            if locale_at(session, t).is_some_and(|locale| locale != "enUS") {
                continue;
            }
            let located = match (player_zone_at(session, t), player_pos_at(session, t)) {
                (Some(zone_id), Some(position)) => Some((zone_id, position)),
                _ => None,
            };
            let observation = |text: &str, confidence: Confidence| {
                let (zone_id, position) = located.expect("only positioned samples emit");
                let questie = to_questie_map_position(position);
                let value = QuestTriggerEndValue {
                    text: text.to_owned(),
                    locations: vec![(zone_id + 0.0, vec![(questie.x, questie.y)])],
                };
                Observation::new(quest_id as i64, value, confidence, t)
            };

            let objectives = emulated_list(entry_v(entry)).unwrap_or_default();
            for objective in objectives.into_iter().flatten().filter(|o| o.as_object().is_some()) {
                if objective.get("type").and_then(Value::as_str) == Some("monster") {
                    let (Some(finished), Some(text)) = (objective.get("finished"), objective.get("text").and_then(Value::as_str)) else {
                        continue;
                    };
                    if objective.get("numRequired").and_then(Value::as_num) != Some(1.0) {
                        continue;
                    }
                    let name = js::trim(strip_objective_progress(text));
                    if !is_trigger_text(name) || ends_with_whitespace_slain(name) || talk_objective_icon(name).is_some() {
                        continue;
                    }

                    let finished = finished.as_bool() == Some(true);
                    if finished && located.is_none() {
                        continue;
                    }
                    let was_finished = previous_monster_finished.insert(name.to_owned(), finished);
                    if !finished || was_finished != Some(false) {
                        continue;
                    }

                    let npc_names = npc_names.get_or_insert_with(|| observed_npc_names(session));
                    if monster_objective_names_npc(npc_names, text) {
                        continue;
                    }

                    observations.push(observation(name, Confidence::Medium));
                    continue;
                }
                if objective.get("type").and_then(Value::as_str) != Some("event") {
                    continue;
                }
                let Some(finished) = objective.get("finished") else { continue };
                let Some(text) = objective.get("text").and_then(Value::as_str).map(js::trim).filter(|text| is_trigger_text(text)) else {
                    continue;
                };

                let finished = finished.as_bool() == Some(true);
                if finished && located.is_none() {
                    continue;
                }
                let was_finished = previous_finished.insert(text.to_owned(), finished);
                // Emit on the incomplete->complete transition, or on the first completed sample
                // when the objective was never seen incomplete (e.g. the trace starts after it).
                if !finished || was_finished == Some(true) {
                    continue;
                }

                let confidence = if was_finished == Some(false) { Confidence::High } else { Confidence::Low };
                observations.push(observation(text, confidence));
            }
        }
    }
    observations
}

/// Texts with a redacted player name are not the objective's real text, and optional objectives
/// (`/\(optional\)$/i`) are no trigger.
fn is_trigger_text(text: &str) -> bool {
    const OPTIONAL: &[u8] = b"(optional)";
    let optional = text.len() >= OPTIONAL.len() && text.as_bytes()[text.len() - OPTIONAL.len()..].eq_ignore_ascii_case(OPTIONAL);
    !text.is_empty() && !text.contains(REDACTED_NAME) && !optional
}

/// `/\sslain$/i.test(name)`: a kill objective, whose NPC is credited by killing it.
fn ends_with_whitespace_slain(name: &str) -> bool {
    const SLAIN: &[u8] = b"slain";
    let Some(at) = name.len().checked_sub(SLAIN.len()) else { return false };
    // Non-unicode /i only folds ASCII letters into "slain".
    name.as_bytes()[at..].eq_ignore_ascii_case(SLAIN) && name[..at].chars().next_back().is_some_and(js::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::SessionId;
    use crate::test_support::{packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};

    fn observed(functions: Json) -> Vec<(i64, QuestTriggerEndValue, Confidence, f64)> {
        with_session(&session_json(functions, vec![]), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect()
        })
    }

    /// `[text, {zone: [[x, y], ...], ...}]`, zones given in JS property order.
    fn value(text: &str, locations: &[(f64, &[(f64, f64)])]) -> QuestTriggerEndValue {
        QuestTriggerEndValue {
            text: text.to_owned(),
            locations: locations.iter().map(|&(zone, coords)| (zone, coords.to_vec())).collect(),
        }
    }

    fn event_objective(text: &str, finished: bool) -> Json {
        json!([{ "type": "event", "text": text, "finished": finished }])
    }

    #[test]
    fn extracts_an_event_objective_first_seen_completed_at_the_players_map_position_at_low_confidence() {
        let functions = json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream([(10.0, event_objective("Light the campfire", true))]) },
            // uiMapID 1436 = Westfall (area 40)
            "C_Map.GetBestMapForUnit": { "player": stream([(10.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([(10.0, json!({ "x": 0.5611, "y": 0.6164 }))]) },
        });
        assert_eq!(
            observed(functions),
            [(33, value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), Confidence::Low, 10.0)]
        );
    }

    #[test]
    fn ignores_incomplete_and_non_event_objectives() {
        let functions = json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream([(10.0, json!([
                { "type": "event", "text": "Not completed yet", "finished": false },
                { "type": "monster", "text": "0/1 Kobold Vermin slain", "finished": true },
            ]))]) },
            "C_Map.GetBestMapForUnit": { "player": stream([(10.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([(10.0, json!({ "x": 0.5, "y": 0.5 }))]) },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_non_en_us_objective_text() {
        let functions = json!({
            "GetLocale": { "player": stream([(0.0, json!("deDE"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": stream([(10.0, event_objective("Das Lagerfeuer anzünden", true))]) },
            "C_Map.GetBestMapForUnit": { "player": stream([(10.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([(10.0, json!({ "x": 0.5, "y": 0.5 }))]) },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn emits_on_the_incomplete_to_complete_transition_not_for_stale_completed_samples() {
        let functions = json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream([
                (5.0, event_objective("Light the campfire", false)),
                (10.0, event_objective("Light the campfire", true)),
                // Stale: the objective stays finished in later re-samples.
                (15.0, event_objective("Light the campfire", true)),
                (20.0, event_objective("Light the campfire", true)),
            ]) },
            "C_Map.GetBestMapForUnit": { "player": stream([(0.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([
                (5.0, json!({ "x": 0.1, "y": 0.2 })),
                (10.0, json!({ "x": 0.5611, "y": 0.6164 })),
                (15.0, json!({ "x": 0.9, "y": 0.9 })),
                (20.0, json!({ "x": 0.8, "y": 0.8 })),
            ]) },
        });
        assert_eq!(
            observed(functions),
            [(33, value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), Confidence::High, 10.0)]
        );
    }

    #[test]
    fn keeps_the_first_completed_sample_at_low_confidence_when_finished_from_the_first_positioned_sample_on() {
        let functions = json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream([
                (10.0, event_objective("Light the campfire", true)),
                (15.0, event_objective("Light the campfire", true)),
            ]) },
            "C_Map.GetBestMapForUnit": { "player": stream([(0.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([(10.0, json!({ "x": 0.5611, "y": 0.6164 })), (15.0, json!({ "x": 0.9, "y": 0.9 }))]) },
        });
        assert_eq!(
            observed(functions),
            [(33, value("Light the campfire", &[(40.0, &[(56.11, 61.64)])]), Confidence::Low, 10.0)]
        );
    }

    #[test]
    fn tracks_each_objective_independently_and_remembers_the_state_of_samples_without_a_position() {
        let functions = json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream([
                // No position at t=5: nothing is emitted there, but the incomplete state is
                // remembered, so the sample at t=10 is a transition.
                (5.0, event_objective("Unpositioned", false)),
                (10.0, event_objective("Unpositioned", true)),
                // Another objective reaching completion in the same stream.
                (15.0, event_objective("Light the beacon", false)),
                (20.0, event_objective("Light the beacon", true)),
            ]) },
            "C_Map.GetBestMapForUnit": { "player": stream([(0.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([
                (10.0, json!({ "x": 0.3, "y": 0.4 })),
                (15.0, json!({ "x": 0.5, "y": 0.5 })),
                (20.0, json!({ "x": 0.6, "y": 0.7 })),
            ]) },
        });
        assert_eq!(
            observed(functions),
            [
                (33, value("Unpositioned", &[(40.0, &[(30.0, 40.0)])]), Confidence::High, 10.0),
                (33, value("Light the beacon", &[(40.0, &[(60.0, 70.0)])]), Confidence::High, 20.0),
            ]
        );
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

    /// A single-credit monster objective, as GetQuestObjectives returns it.
    fn pouch_objective(text: &str, finished: bool, num_required: u32) -> Json {
        json!([{ "type": "monster", "text": text, "finished": finished, "numRequired": num_required, "numFulfilled": if finished { num_required } else { 0 } }])
    }

    /// A session in which "Pouch thrown into the sea" turns finished at t=10 (15.48, 70.44 in
    /// Westfall), with `objectives` in its place when given and the functions of `extra` added.
    fn pouch_session(objectives: Option<Json>, extra: Json) -> Json {
        let mut functions = json!({
            "GetLocale": { "player": stream([(0.0, json!("enUS"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": objectives.unwrap_or_else(|| stream([
                (5.0, pouch_objective("0/1 Pouch thrown into the sea", false, 1)),
                (10.0, pouch_objective("1/1 Pouch thrown into the sea", true, 1)),
            ])) },
            "C_Map.GetBestMapForUnit": { "player": stream([(0.0, json!(1436))]) },
            "C_Map.GetPlayerMapPosition": { "player": stream([
                (5.0, json!({ "x": 0.3, "y": 0.3 })),
                (10.0, json!({ "x": 0.1548, "y": 0.7044 })),
            ]) },
        });
        for (name, function) in extra.as_object().into_iter().flatten() {
            functions[name] = function.clone();
        }
        functions
    }

    /// The pouch's name on a creature the player targeted at t=8.
    fn targeted_pouch() -> Json {
        json!({
            "UnitGUID": { "target": stream([(8.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(8.0, packed(&[json!("Pouch thrown into the sea")]))]) },
        })
    }

    #[test]
    fn extracts_a_single_credit_monster_objective_at_the_completion_position_without_its_progress_counter() {
        assert_eq!(
            observed(pouch_session(None, json!({}))),
            [(33, value("Pouch thrown into the sea", &[(40.0, &[(15.48, 70.44)])]), Confidence::Medium, 10.0)]
        );
    }

    #[test]
    fn strips_a_trailing_progress_counter_from_a_monster_objective() {
        let objectives = stream([
            (5.0, pouch_objective("Pouch thrown into the sea: 0/1", false, 1)),
            (10.0, pouch_objective("Pouch thrown into the sea: 1/1", true, 1)),
        ]);
        let texts: Vec<String> = observed(pouch_session(Some(objectives), json!({}))).into_iter().map(|o| o.1.text).collect();
        assert_eq!(texts, ["Pouch thrown into the sea"]);
    }

    #[test]
    fn remembers_the_unfinished_state_of_a_monster_sample_without_a_position() {
        let mut functions = pouch_session(None, json!({}));
        functions["C_Map.GetPlayerMapPosition"] = json!({ "player": stream([(10.0, json!({ "x": 0.1548, "y": 0.7044 }))]) });
        let emitted: Vec<(f64, Confidence)> = observed(functions).into_iter().map(|o| (o.3, o.2)).collect();
        assert_eq!(emitted, [(10.0, Confidence::Medium)]);
    }

    #[test]
    fn emits_a_completion_first_sampled_without_a_position_at_the_next_positioned_sample() {
        let objectives = stream([
            (5.0, pouch_objective("0/1 Pouch thrown into the sea", false, 1)),
            (8.0, pouch_objective("1/1 Pouch thrown into the sea", true, 1)),
            (10.0, pouch_objective("1/1 Pouch thrown into the sea", true, 1)),
        ]);
        let mut functions = pouch_session(Some(objectives), json!({}));
        functions["C_Map.GetBestMapForUnit"] = json!({ "player": stream([(0.0, json!(1436)), (8.0, Json::Null), (10.0, json!(1436))]) });
        let emitted: Vec<f64> = observed(functions).into_iter().map(|o| o.3).collect();
        assert_eq!(emitted, [10.0]);
    }

    #[test]
    fn does_not_count_npcs_only_under_the_mouse_as_seen() {
        let moused_over = json!({
            "UnitGUID": { "mouseover": stream([(8.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "mouseover": stream([(8.0, packed(&[json!("Pouch thrown into the sea")]))]) },
        });
        let texts: Vec<String> = observed(pouch_session(None, moused_over)).into_iter().map(|o| o.1.text).collect();
        assert_eq!(texts, ["Pouch thrown into the sea"]);
    }

    #[test]
    fn ignores_talk_objectives() {
        let objectives = stream([
            (5.0, pouch_objective("0/1 Speak with the worker", false, 1)),
            (10.0, pouch_objective("1/1 Speak with the worker", true, 1)),
        ]);
        assert_eq!(observed(pouch_session(Some(objectives), json!({}))), []);
    }

    #[test]
    fn ignores_objectives_with_a_redacted_player_name_or_that_are_optional() {
        for text in ["Listen to Rathiril <name>", "Learn more about Aeonas from Katherine (Optional)"] {
            let sample = |progress: u8, finished: bool| {
                json!([
                    { "type": "event", "text": text, "finished": finished },
                    { "type": "monster", "text": format!("{progress}/1 {text}"), "finished": finished, "numRequired": 1 },
                ])
            };
            let functions = json!({
                "C_QuestLog.GetQuestObjectives": { "33": stream([(5.0, sample(0, false)), (10.0, sample(1, true))]) },
                "C_Map.GetBestMapForUnit": { "player": stream([(0.0, json!(1436))]) },
                "C_Map.GetPlayerMapPosition": { "player": stream([(0.0, json!({ "x": 0.5, "y": 0.5 }))]) },
            });
            assert_eq!(observed(functions), [], "{text}");
        }
    }

    #[test]
    fn ignores_credited_monster_objectives_with_a_redacted_player_name_or_that_are_optional() {
        for text in ["Pouch of <name> thrown into the sea", "Pouch thrown into the sea (Optional)"] {
            let objectives = stream([
                (5.0, pouch_objective(&format!("0/1 {text}"), false, 1)),
                (10.0, pouch_objective(&format!("1/1 {text}"), true, 1)),
            ]);
            assert_eq!(observed(pouch_session(Some(objectives), json!({}))), [], "{text}");
        }
    }

    #[test]
    fn ignores_monster_objectives_that_need_more_than_one_credit() {
        let objectives = stream([
            (5.0, pouch_objective("0/3 Pouch thrown into the sea", false, 3)),
            (10.0, pouch_objective("3/3 Pouch thrown into the sea", true, 3)),
        ]);
        assert_eq!(observed(pouch_session(Some(objectives), json!({}))), []);
    }

    #[test]
    fn ignores_monster_objectives_first_seen_already_finished() {
        let objectives = stream([(10.0, pouch_objective("1/1 Pouch thrown into the sea", true, 1))]);
        assert_eq!(observed(pouch_session(Some(objectives), json!({}))), []);
    }

    #[test]
    fn ignores_kill_objectives() {
        let objectives = stream([
            (5.0, pouch_objective("0/1 Kobold Vermin slain", false, 1)),
            (10.0, pouch_objective("1/1 Kobold Vermin slain", true, 1)),
        ]);
        assert_eq!(observed(pouch_session(Some(objectives), json!({}))), []);
    }

    #[test]
    fn ignores_a_monster_objective_whose_name_matches_an_npc_seen_in_the_session() {
        assert_eq!(observed(pouch_session(None, targeted_pouch())), []);
    }

    #[test]
    fn ignores_a_monster_objective_whose_name_without_its_trailing_verb_matches_an_npc_seen_in_the_session() {
        let objectives = stream([
            (5.0, pouch_objective("0/1 Pouch thrown into the sea destroyed", false, 1)),
            (10.0, pouch_objective("1/1 Pouch thrown into the sea destroyed", true, 1)),
        ]);
        assert_eq!(observed(pouch_session(Some(objectives), targeted_pouch())), []);
    }
}
