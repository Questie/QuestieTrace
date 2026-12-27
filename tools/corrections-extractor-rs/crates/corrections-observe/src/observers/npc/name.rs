//! npcKeys.name - Questie field 1. Port of `extract/observers/npc/name.ts`.
//!
//! UnitName(token) at each NPC encounter. `observe` keeps enUS names only;
//! `observe_localized` keeps every locale (for the lookup export).
//!
//! Inside a dungeon or raid every unit name is hidden, so an NPC met only there has no encounter.
//! `NpcLookup[npcID]` (schema 23+, Modules/Trackers/Loot.lua) names the NPCs looted there: the
//! client's answer for the ID, asked for after the player left the instance.

use crate::js;
use crate::observation::{Confidence, Localized, Observation};
use crate::observers::npc::encounters::npc_encounters;
use crate::probes::{locale_at, unit_name_at};
use trace_data::stream::{entry_t, entry_v, get_stream, param_keys};
use trace_data::{KeyRef, Session, Value};

pub fn observe_localized(session: &Session) -> Vec<Observation<Localized<String>>> {
    let mut observations = Vec::new();
    for encounter in npc_encounters(session) {
        let Some(locale) = locale_at(session, encounter.t) else { continue };
        if let Some(name) = unit_name_at(session, encounter.token, encounter.t) {
            let value = Localized {
                locale: locale.to_owned(),
                value: name,
            };
            observations.push(Observation::new(encounter.npc_id, value, Confidence::High, encounter.t));
        }
    }
    observations.extend(looked_up_names(session));
    observations
}

fn looked_up_names(session: &Session) -> Vec<Observation<Localized<String>>> {
    let mut observations = Vec::new();
    let Some(root) = session.function("NpcLookup").filter(|root| !root.is_array()) else {
        return observations;
    };
    for npc_id_key in param_keys(root) {
        let npc_id = js::number(&npc_id_key);
        if !npc_id.is_finite() {
            continue;
        }
        for entry in get_stream(session, "NpcLookup", &[KeyRef::Str(&npc_id_key)]).unwrap_or(&[]) {
            let t = entry_t(entry);
            let Some(locale) = locale_at(session, t) else { continue };
            let Some(name) = entry_v(entry).and_then(Value::as_str).map(js::trim).filter(|name| !name.is_empty()) else {
                continue;
            };
            let value = Localized {
                locale: locale.to_owned(),
                value: name.to_owned(),
            };
            observations.push(Observation::new(npc_id as i64, value, Confidence::High, t));
        }
    }
    observations
}

pub fn observe(session: &Session) -> Vec<Observation<String>> {
    observe_localized(session)
        .into_iter()
        .filter(|obs| obs.value.locale == "enUS")
        .map(|obs| obs.map(|name| name.value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{session_json, with_session};
    use serde_json::json;

    fn observed(functions: serde_json::Value) -> Vec<(i64, String, Confidence, f64)> {
        with_session(&session_json(functions, vec![]), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect()
        })
    }

    #[test]
    fn observes_the_name_at_the_time_and_token_of_the_guid_encounter() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "Creature-0-5208-0-7-823-000031" }] },
            "UnitName": { "target": [{ "t": 3, "tp": 3, "v": { "1": "Kobold Vermin", "n": 2 } }] },
        });
        assert_eq!(observed(functions), [(823, "Kobold Vermin".to_owned(), Confidence::High, 3.0)]);
    }

    #[test]
    fn skips_encounters_without_an_observed_name() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "Creature-0-5208-0-7-823-000031" }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_encounters_under_a_non_en_us_locale() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "deDE" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "Creature-0-5208-0-7-823-000031" }] },
            "UnitName": { "target": [{ "t": 3, "tp": 3, "v": { "1": "Kobold Ungeziefer", "n": 2 } }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn observes_the_name_looked_up_by_id_for_an_npc_met_only_in_an_instance() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "NpcLookup": { "263390": [{ "t": 400, "tp": 400, "v": "Tormented Soul" }] },
        });
        assert_eq!(observed(functions), [(263390, "Tormented Soul".to_owned(), Confidence::High, 400.0)]);
    }

    #[test]
    fn skips_looked_up_names_that_are_empty() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "NpcLookup": { "263389": [{ "t": 400, "tp": 400, "v": "  " }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_looked_up_names_under_a_non_en_us_locale() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "deDE" }] },
            "NpcLookup": { "263390": [{ "t": 400, "tp": 400, "v": "Gequaelte Seele" }] },
        });
        assert_eq!(observed(functions), []);
    }
}
