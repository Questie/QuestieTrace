//! questKeys.zoneOrSort - Questie field 17. Port of `extract/observers/quest/zoneOrSort.ts`.
//!
//! QuestLogZoneKey records the `headerSortKey` of the quest-log header above each active quest:
//! `0x40000000` + AreaTable id for zone groups, `0x20000000` + QuestSort id for special groups.
//! It names the area itself, so same-named areas (153 and 16611 are both "Ruins of Lordaeron")
//! stay apart, and it does not depend on the client's language.
//!
//! Sessions without it fall back to QuestLogZone, the header title, which is turned back into
//! the signed DB2 id Questie expects (areas positive, sorts negative). The DB2 names are enUS,
//! so only enUS clients are observed: a header of another language can match the enUS name of
//! another area (German "Dalaran" is "City of Dalaran", not Dalaran).

use crate::aggregate::Num;
use crate::js;
use crate::observation::{Confidence, Observation};
use crate::probes::locale_at;
use crate::resources::zone_or_sort_id_for_name;
use std::collections::HashMap;
use trace_data::stream::{entry_t, entry_v, get_stream, param_keys};
use trace_data::{KeyRef, Session, Value};

const AREA_KEY_BASE: f64 = 0x4000_0000 as f64;
const SORT_KEY_BASE: f64 = 0x2000_0000 as f64;

/// The signed zoneOrSort id a header sort key stands for; None for any other key.
fn zone_or_sort_id_for_key(key: f64) -> Option<f64> {
    if key > AREA_KEY_BASE && key.fract() == 0.0 {
        Some(key - AREA_KEY_BASE)
    } else if key > SORT_KEY_BASE && key < AREA_KEY_BASE && key.fract() == 0.0 {
        Some(-(key - SORT_KEY_BASE))
    } else {
        None
    }
}

pub fn observe(session: &Session) -> Vec<Observation<Num>> {
    let mut observations = Vec::new();
    // First time each quest's header key was recorded: titles from then on are not guessed.
    let mut keyed_since: HashMap<i64, f64> = HashMap::new();

    if let Some(root) = session.function("QuestLogZoneKey").filter(|root| !root.is_array()) {
        for quest_id_key in param_keys(root) {
            let quest_id = js::number(&quest_id_key);
            if !quest_id.is_finite() {
                continue;
            }
            for entry in get_stream(session, "QuestLogZoneKey", &[KeyRef::Str(&quest_id_key)]).unwrap_or(&[]) {
                let Some(key) = entry_v(entry).and_then(Value::as_num) else {
                    continue;
                };
                let t = entry_t(entry);
                keyed_since.entry(quest_id as i64).and_modify(|since| *since = since.min(t)).or_insert(t);
                if let Some(zone_or_sort) = zone_or_sort_id_for_key(key) {
                    observations.push(Observation::new(quest_id as i64, Num(zone_or_sort), Confidence::High, t));
                }
            }
        }
    }

    let Some(root) = session.function("QuestLogZone").filter(|root| !root.is_array()) else {
        return observations;
    };

    for quest_id_key in param_keys(root) {
        let quest_id = js::number(&quest_id_key);
        if !quest_id.is_finite() {
            continue;
        }
        for entry in get_stream(session, "QuestLogZone", &[KeyRef::Str(&quest_id_key)]).unwrap_or(&[]) {
            if keyed_since.get(&(quest_id as i64)).is_some_and(|since| entry_t(entry) >= *since) {
                continue;
            }
            if locale_at(session, entry_t(entry)) != Some("enUS") {
                continue;
            }
            let Some(zone_or_sort) = entry_v(entry).and_then(Value::as_str).and_then(zone_or_sort_id_for_name) else {
                continue;
            };
            // The quest-log association is observed, but the id is resolved through the bundled
            // DB2 name lookup rather than returned by WoW.
            observations.push(Observation::new(quest_id as i64, Num(zone_or_sort), Confidence::Medium, entry_t(entry)));
        }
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

    /// `functions` of an enUS client.
    fn en_us(mut functions: Json) -> Json {
        functions["GetLocale"] = json!({ "player": stream([(0.0, json!("enUS"))]) });
        functions
    }

    #[test]
    fn maps_a_quest_log_zone_header_to_its_area_id() {
        let functions = en_us(json!({ "QuestLogZone": { "96659": stream([(2.0, json!("Westfall"))]) } }));
        assert_eq!(observed(functions), [(96659, 40.0, Confidence::Medium, 2.0)]);
    }

    #[test]
    fn processes_every_quest_log_entry_and_skips_nonnumeric_quest_keys() {
        let functions = en_us(json!({
            "QuestLogZone": {
                "96659": stream([(2.0, json!("Westfall")), (7.0, json!("Epic"))]),
                "not-a-quest": stream([(4.0, json!("Westfall"))]),
            },
        }));
        assert_eq!(
            observed(functions),
            [(96659, 40.0, Confidence::Medium, 2.0), (96659, -1.0, Confidence::Medium, 7.0)]
        );
    }

    #[test]
    fn maps_a_quest_log_special_header_to_a_negative_quest_sort_id() {
        let functions = en_us(json!({ "QuestLogZone": { "96659": stream([(2.0, json!("Epic"))]) } }));
        assert_eq!(observed(functions)[0].1, -1.0);
    }

    #[test]
    fn skips_unknown_or_missing_header_titles() {
        let functions = en_us(json!({ "QuestLogZone": { "96659": stream([(2.0, json!("Not a DB2 header"))]) } }));
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_headers_of_clients_in_another_language_or_an_unknown_one() {
        // A German client names "City of Dalaran" (16544) "Dalaran", the enUS name of area 279.
        let german = json!({
            "GetLocale": { "player": stream([(0.0, json!("deDE"))]) },
            "QuestLogZone": { "96986": stream([(2.0, json!("Dalaran"))]) },
        });
        assert_eq!(observed(german), []);
        let unknown = json!({ "QuestLogZone": { "96986": stream([(2.0, json!("Dalaran"))]) } });
        assert_eq!(observed(unknown), []);
    }

    #[test]
    fn maps_a_header_sort_key_to_the_area_it_names_even_when_the_title_is_shared() {
        // "Ruins of Lordaeron" is both area 153 and 16611.
        let functions = en_us(json!({
            "QuestLogZone": { "92401": stream([(2.0, json!("Ruins of Lordaeron"))]) },
            "QuestLogZoneKey": { "92401": stream([(2.0, json!(0x4000_0000_i64 + 16611))]) },
        }));
        assert_eq!(observed(functions), [(92401, 16611.0, Confidence::High, 2.0)]);
    }

    #[test]
    fn maps_a_header_sort_key_to_a_negative_quest_sort_id() {
        let functions = json!({
            "QuestLogZoneKey": { "96659": stream([(2.0, json!(0x2000_0000_i64 + 304))]) },
        });
        assert_eq!(observed(functions), [(96659, -304.0, Confidence::High, 2.0)]);
    }

    #[test]
    fn reads_header_sort_keys_of_clients_in_another_language() {
        let functions = json!({
            "GetLocale": { "player": stream([(0.0, json!("deDE"))]) },
            "QuestLogZone": { "96986": stream([(2.0, json!("Dalaran"))]) },
            "QuestLogZoneKey": { "96986": stream([(2.0, json!(0x4000_0000_i64 + 16544))]) },
        });
        assert_eq!(observed(functions), [(96986, 16544.0, Confidence::High, 2.0)]);
    }

    #[test]
    fn skips_header_sort_keys_that_are_neither_an_area_nor_a_sort() {
        let functions = en_us(json!({ "QuestLogZoneKey": { "96659": stream([(2.0, json!(12345))]) } }));
        assert_eq!(observed(functions), []);
    }
}
