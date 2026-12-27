//! questKeys.questLevel - Questie field 5. Port of `extract/observers/quest/questLevel.ts`.
//!
//! Read from two streams, both keyed by questID:
//!   - GetQuestLogTitle(questID) tuple position 2 (the level)
//!   - C_QuestLog.GetInfo(questID).level (modern API, table return)
//!
//! These are quest-log streams: quests can be in the log without GetQuestID() ever being
//! sampled, so the streams are observed directly.
//!
//! A quest that is turned in without being accepted never enters the log, so its level is also
//! read where its giver lists it, at lower confidence so a quest-log level always wins:
//!   - C_GossipInfo.GetAvailableQuests() / GetActiveQuests(): each entry's `questLevel`
//!     (Medium: the entry names its own quest)
//!   - GetAvailableLevel(index) / GetActiveLevel(index) of a quest greeting (Low): recorded by the
//!     addon as `{questID, level}`, the level with the quest the index named in the same sample

use crate::aggregate::Num;
use crate::js;
use crate::observation::{Confidence, Observation};
use rustc_hash::FxHashSet;
use trace_data::stream::emulated_list;
use trace_data::stream::{entry_t, entry_v, get_stream, param_keys};
use trace_data::{KeyRef, Session, Value};

/// A finite number, or a table's finite `level`.
fn read_level(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if let Some(level) = value.as_num() {
        return level.is_finite().then_some(level);
    }
    value.get("level")?.as_num().filter(|level| level.is_finite())
}

fn read_get_quest_log_title_level(value: Option<&Value>) -> Option<f64> {
    let tuple = emulated_list(value)?;
    // Position 2 (index 1) is the level.
    read_level(*tuple.get(1)?)
}

fn read_get_info_level(value: Option<&Value>) -> Option<f64> {
    read_level(value?.as_object()?.get(KeyRef::Str("level")))
}

/// Appends the levels of every quest in `function_name`'s streams, except `skip_keys`, sorted
/// by time. Returns the keys of the quests that had a level.
fn append_stream_levels(
    session: &Session,
    observations: &mut Vec<Observation<Num>>,
    function_name: &str,
    read_entry: fn(Option<&Value>) -> Option<f64>,
    skip_keys: &FxHashSet<String>,
) -> FxHashSet<String> {
    let mut observed_keys = FxHashSet::default();
    let Some(root) = session.function(function_name).filter(|root| !root.is_array()) else {
        return observed_keys;
    };

    let mut pending = Vec::new();
    for quest_id_key in param_keys(root) {
        if skip_keys.contains(&quest_id_key) {
            continue;
        }
        let quest_id = js::number(&quest_id_key);
        if !quest_id.is_finite() {
            continue;
        }
        let mut has_level = false;
        for entry in get_stream(session, function_name, &[KeyRef::Str(&quest_id_key)]).unwrap_or(&[]) {
            let Some(level) = read_entry(entry_v(entry)) else { continue };
            has_level = true;
            pending.push(Observation::new(quest_id as i64, Num(level), Confidence::High, entry_t(entry)));
        }
        if has_level {
            observed_keys.insert(quest_id_key);
        }
    }

    // Stable, like `(a, b) => a.t - b.t`. A total order (-0 as 0, NaN last) so a missing time
    // cannot make the sort panic; JS leaves the order of NaN times to the engine.
    pending.sort_by(|a, b| (a.t + 0.0).total_cmp(&(b.t + 0.0)));
    observations.extend(pending);
    observed_keys
}

/// The levels of the quests a gossip window listed, by `questLevel`.
fn gossip_levels(session: &Session, function_name: &str) -> Vec<Observation<Num>> {
    let mut observations = Vec::new();
    for entry in get_stream(session, function_name, &[]).unwrap_or(&[]) {
        let Some(quests) = entry_v(entry).and_then(Value::as_array) else { continue };
        for quest in quests {
            let Some(quest_id) = quest.get("questID").and_then(Value::as_num).filter(|&id| id > 0.0) else {
                continue;
            };
            let Some(level) = read_level(quest.get("questLevel")).filter(|&level| level > 0.0) else {
                continue;
            };
            observations.push(Observation::new(quest_id as i64, Num(level), Confidence::Medium, entry_t(entry)));
        }
    }
    observations
}

/// The levels of a quest greeting's quests, from `level_function`'s `{questID, level}` entries.
fn greeting_levels(session: &Session, level_function: &str) -> Vec<Observation<Num>> {
    let mut observations = Vec::new();
    let Some(root) = session.function(level_function).filter(|root| !root.is_array()) else {
        return observations;
    };
    for index in param_keys(root) {
        for entry in get_stream(session, level_function, &[KeyRef::Str(&index)]).unwrap_or(&[]) {
            let Some(pair) = entry_v(entry) else { continue };
            let Some(quest_id) = pair.get("questID").and_then(Value::as_num).filter(|&id| id > 0.0) else {
                continue;
            };
            let Some(level) = read_level(pair.get("level")).filter(|&level| level > 0.0) else {
                continue;
            };
            observations.push(Observation::new(quest_id as i64, Num(level), Confidence::Low, entry_t(entry)));
        }
    }
    observations
}

fn by_time(mut observations: Vec<Observation<Num>>) -> Vec<Observation<Num>> {
    observations.sort_by(|a, b| (a.t + 0.0).total_cmp(&(b.t + 0.0)));
    observations
}

pub fn observe(session: &Session) -> Vec<Observation<Num>> {
    let mut observations = Vec::new();
    // Prefer the modern API when both recorded the same quest.
    let modern_keys = append_stream_levels(session, &mut observations, "C_QuestLog.GetInfo", read_get_info_level, &FxHashSet::default());
    append_stream_levels(session, &mut observations, "GetQuestLogTitle", read_get_quest_log_title_level, &modern_keys);

    for function_name in ["C_GossipInfo.GetAvailableQuests", "C_GossipInfo.GetActiveQuests"] {
        observations.extend(by_time(gossip_levels(session, function_name)));
    }
    for function_name in ["GetAvailableLevel", "GetActiveLevel"] {
        observations.extend(by_time(greeting_levels(session, function_name)));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{session_json, stream, with_session};
    use serde_json::{json, Value as Json};

    fn observed(functions: Json) -> Vec<(i64, f64, Confidence, f64)> {
        with_session(&session_json(functions, vec![]), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value.0, o.confidence, o.t)).collect()
        })
    }

    #[test]
    fn reads_the_level_from_get_quest_log_title_tuple_position_2() {
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659))]),
            "GetQuestLogTitle": { "96659": stream([(3.0, json!({ "1": "A Threat Within", "2": 60, "3": 0, "4": false, "5": false, "6": 0, "7": 1, "8": 96659, "n": 8 }))]) },
        });
        assert_eq!(observed(functions), [(96659, 60.0, Confidence::High, 3.0)]);
    }

    #[test]
    fn reads_the_level_from_the_get_info_level_field() {
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659))]),
            "C_QuestLog.GetInfo": { "96659": stream([(3.0, json!({ "questID": 96659, "level": 55, "isHeader": false, "title": "A Threat Within" }))]) },
        });
        assert_eq!(observed(functions), [(96659, 55.0, Confidence::High, 3.0)]);
    }

    #[test]
    fn reads_the_level_of_a_quest_without_a_get_quest_id_encounter() {
        let functions = json!({
            "C_QuestLog.GetInfo": { "98013": stream([(2.0, json!({ "questID": 98013, "level": 80, "title": "Swelling Forces" }))]) },
        });
        assert_eq!(observed(functions), [(98013, 80.0, Confidence::High, 2.0)]);
    }

    #[test]
    fn reads_the_legacy_level_of_a_quest_without_a_get_quest_id_encounter() {
        let functions = json!({
            "GetQuestLogTitle": { "98013": stream([(2.0, json!({ "1": "Swelling Forces", "2": 80, "8": 98013, "n": 8 }))]) },
        });
        let (entity_id, level, _, _) = observed(functions)[0];
        assert_eq!((entity_id, level), (98013, 80.0));
    }

    #[test]
    fn prefers_get_info_over_get_quest_log_title_when_both_exist() {
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659))]),
            "GetQuestLogTitle": { "96659": stream([(3.0, json!({ "1": "A Threat Within", "2": 60, "8": 96659, "n": 8 }))]) },
            "C_QuestLog.GetInfo": { "96659": stream([(3.0, json!({ "questID": 96659, "level": 55, "isHeader": false, "title": "A Threat Within" }))]) },
        });
        assert_eq!(observed(functions), [(96659, 55.0, Confidence::High, 3.0)]);
    }

    #[test]
    fn observes_nothing_without_a_level_stream() {
        assert_eq!(observed(json!({ "GetQuestID": stream([(3.0, json!(96659))]) })), []);
    }

    #[test]
    fn observes_nothing_when_get_info_has_no_level_field() {
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659))]),
            "C_QuestLog.GetInfo": { "96659": stream([(3.0, json!({ "questID": 96659, "isHeader": false, "title": "A Threat Within" }))]) },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_entries_whose_level_is_not_a_finite_number() {
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659))]),
            "GetQuestLogTitle": { "96659": stream([(3.0, json!({ "1": "A Threat Within", "2": null, "n": 2 }))]) },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn observes_several_quests_of_one_session_in_time_order() {
        // JS iterates the key "12345" before "96659"; the observations come out by time.
        let functions = json!({
            "GetQuestID": stream([(3.0, json!(96659)), (7.0, json!(12345))]),
            "GetQuestLogTitle": {
                "96659": stream([(3.0, json!({ "1": "A Threat Within", "2": 60, "8": 96659, "n": 8 }))]),
                "12345": stream([(7.0, json!({ "1": "Arya's Request", "2": 45, "8": 12345, "n": 8 }))]),
            },
        });
        assert_eq!(
            observed(functions),
            [(96659, 60.0, Confidence::High, 3.0), (12345, 45.0, Confidence::High, 7.0)]
        );
    }

    #[test]
    fn should_read_the_level_of_a_quest_a_gossip_window_listed() {
        let functions = json!({
            "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 99191, "title": "A Donation of Wool", "questLevel": 60 }]))]),
            "C_GossipInfo.GetActiveQuests": stream([(5.0, json!([{ "questID": 91738, "title": "An Apple Treat", "questLevel": 10 }]))]),
        });
        assert_eq!(
            observed(functions),
            [(99191, 60.0, Confidence::Medium, 3.0), (91738, 10.0, Confidence::Medium, 5.0)]
        );
    }

    #[test]
    fn should_skip_gossip_quests_without_a_quest_id_or_level() {
        let functions = json!({
            "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "title": "No ID", "questLevel": 60 }, { "questID": 99191, "title": "No level" }]))]),
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn should_list_the_quest_log_level_before_the_levels_of_a_giver() {
        let functions = json!({
            "C_QuestLog.GetInfo": { "96659": stream([(9.0, json!({ "questID": 96659, "level": 55 }))]) },
            "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 96659, "questLevel": 54 }]))]),
        });
        assert_eq!(
            observed(functions),
            [(96659, 55.0, Confidence::High, 9.0), (96659, 54.0, Confidence::Medium, 3.0)]
        );
    }

    #[test]
    fn should_skip_a_giver_level_that_is_not_positive() {
        let functions = json!({
            "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 99191, "questLevel": -1 }, { "questID": 99192, "questLevel": 0 }]))]),
            "GetActiveLevel": { "1": stream([(3.0, json!({ "questID": 91738, "level": -1 }))]) },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn should_list_a_gossip_level_before_a_greeting_level() {
        let functions = json!({
            "C_GossipInfo.GetAvailableQuests": stream([(5.0, json!([{ "questID": 91738, "questLevel": 10 }]))]),
            "GetActiveLevel": { "1": stream([(3.0, json!({ "questID": 91738, "level": 11 }))]) },
        });
        assert_eq!(
            observed(functions),
            [(91738, 10.0, Confidence::Medium, 5.0), (91738, 11.0, Confidence::Low, 3.0)]
        );
    }

    #[test]
    fn should_read_a_greeting_level_with_the_quest_it_was_recorded_with() {
        let functions = json!({
            "GetAvailableLevel": { "1": stream([(3.0, json!({ "questID": 91738, "level": 10 }))]) },
            "GetActiveLevel": { "2": stream([(3.0, json!({ "questID": 99191, "level": 60 }))]) },
        });
        assert_eq!(observed(functions), [(91738, 10.0, Confidence::Low, 3.0), (99191, 60.0, Confidence::Low, 3.0)]);
    }

    #[test]
    fn should_read_another_quest_of_the_same_level_at_the_same_greeting_index() {
        let functions = json!({
            "GetActiveLevel": { "1": stream([(3.0, json!({ "questID": 100, "level": 10 })), (8.0, json!({ "questID": 200, "level": 10 }))]) },
        });
        assert_eq!(observed(functions), [(100, 10.0, Confidence::Low, 3.0), (200, 10.0, Confidence::Low, 8.0)]);
    }

    #[test]
    fn should_skip_a_greeting_level_without_a_quest_id() {
        let functions = json!({
            "GetActiveLevel": { "1": stream([(3.0, json!({ "level": 10 })), (4.0, json!({ "questID": 0, "level": 10 })), (5.0, json!(10))]) },
        });
        assert_eq!(observed(functions), []);
    }
}
