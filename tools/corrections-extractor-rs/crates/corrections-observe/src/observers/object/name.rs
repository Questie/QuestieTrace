//! objectKeys.name - Questie field 1. Port of `extract/observers/object/name.ts`; same shape
//! as npc/name.rs.
//!
//! UnitName(token) at each object encounter. `observe` keeps enUS names only;
//! `observe_localized` keeps every locale (for the lookup export).
//!
//! The names of the objects a session soft-interacted with come with their GUID (SoftInteractObject,
//! schema 24+), so each is the name of its ID.
//!
//! Looted objects are rarely targeted, so their names come from other streams, the first that has one:
//! - UnitNameFromGUID[guid] (schema 22+): the client's own name of the looted GUID.
//! - ObjectCast (schema 22+): the target of the last spell cast on an object shortly before the
//!   loot (opening, mining, gathering). It has no ID, but the loot has.
//! - The object tooltip (GameObjectName, Modules/Trackers/GameObject.lua): an object has to be
//!   hovered to be looted, so the last tooltip before a loot names the looted object. Forever's
//!   tooltips have no GUID (GameObjectGUID is ""), so the name cannot be checked against the
//!   looted object, and it is often another object's. The tracker only records object tooltips,
//!   with player names sanitized out.

use crate::observation::{Confidence, Localized, Observation};
use crate::observers::object::casts::{object_casts, ObjectCast};
use crate::observers::object::encounters::object_encounters;
use crate::observers::object::loots::{object_loots, ObjectLoot};
use crate::observers::object::soft_interact::soft_interacts;
use crate::probes::{locale_at, unit_name_at};
use trace_data::stream::{entry_v, get_stream, unpack, value_at, Stream};
use trace_data::{KeyRef, Session, Value};

/// How long before a loot its opening cast can have been sent: casting takes a few seconds.
const CAST_TO_LOOT_SECONDS: f64 = 10.0;

/// `UnitNameFromGUID[guid]`, recorded once per looted object GUID as the packed (name).
fn name_of_guid(session: &Session, guid: &str) -> Option<String> {
    let entries = get_stream(session, "UnitNameFromGUID", &[KeyRef::Str(guid)])?;
    let raw = entry_v(entries.first()?)?;
    let name = match unpack(raw) {
        Some(values) => values.first().copied().flatten()?,
        None => raw,
    };
    Some(name.as_str()?.to_owned())
}

/// The target of the last cast within the seconds before the loot that no earlier loot has used.
/// A cast opens one object, so it is used up with the loot it opened, and so are the casts before
/// it: attempts that failed or were interrupted must not name a later loot. `retired` is how many
/// casts, from the first, are used up.
fn cast_before(casts: &[ObjectCast], retired: &mut usize, loot: &ObjectLoot) -> Option<String> {
    let index = (*retired..casts.len())
        .rev()
        .find(|&index| casts[index].t <= loot.t && loot.t - casts[index].t <= CAST_TO_LOOT_SECONDS)?;
    *retired = index + 1;
    Some(casts[index].target.clone())
}

/// The cast is used up even when the GUID has a name, which is preferred: the loot is what it opened.
fn looted_name(session: &Session, loot: &ObjectLoot, casts: &[ObjectCast], retired: &mut usize, tooltips: Option<Stream>) -> Option<String> {
    let cast = cast_before(casts, retired, loot);
    name_of_guid(session, &loot.guid)
        .or(cast)
        .or_else(|| value_at(tooltips?, loot.t).and_then(Value::as_str).map(str::to_owned))
}

pub fn observe_localized(session: &Session) -> Vec<Observation<Localized<String>>> {
    let mut observations = Vec::new();
    let mut observe = |object_id: i64, t: f64, name: Option<String>| {
        let (Some(locale), Some(name)) = (locale_at(session, t), name.filter(|name| !name.is_empty())) else {
            return;
        };
        let value = Localized {
            locale: locale.to_owned(),
            value: name,
        };
        observations.push(Observation::new(object_id, value, Confidence::High, t));
    };

    for encounter in object_encounters(session) {
        observe(encounter.object_id, encounter.t, unit_name_at(session, encounter.token, encounter.t));
    }
    for object in soft_interacts(session) {
        observe(object.object_id, object.t, object.name);
    }
    let casts = object_casts(session);
    let mut retired = 0;
    let tooltips = get_stream(session, "GameObjectName", &[]);
    for loot in object_loots(session) {
        observe(loot.object_id, loot.t, looted_name(session, &loot, &casts, &mut retired, tooltips));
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
    use crate::test_support::{event, session_json, stream, with_session};
    use serde_json::json;

    fn observed(functions: serde_json::Value) -> Vec<(i64, String, Confidence, f64)> {
        observed_with_events(functions, vec![])
    }

    fn observed_with_events(functions: serde_json::Value, events: Vec<serde_json::Value>) -> Vec<(i64, String, Confidence, f64)> {
        with_session(&session_json(functions, events), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect()
        })
    }

    /// One loot of object 673206 at t 5.
    fn looted(tooltips: serde_json::Value) -> Vec<(i64, String, Confidence, f64)> {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "GameObjectName": tooltips,
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } }] },
        });
        observed_with_events(functions, vec![event(5.0, "LOOT_READY", json!({ "n": 0 }))])
    }

    #[test]
    fn observes_the_name_at_the_time_and_token_of_the_guid_encounter() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
            "UnitName": { "target": [{ "t": 3, "tp": 3, "v": { "1": "Suspicious Chest", "n": 2 } }] },
        });
        assert_eq!(observed(functions), [(2843, "Suspicious Chest".to_owned(), Confidence::High, 3.0)]);
    }

    #[test]
    fn skips_encounters_without_an_observed_name() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn skips_encounters_under_a_non_en_us_locale() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "frFR" }] },
            "UnitGUID": { "target": [{ "t": 3, "tp": 3, "v": "GameObject-0-5208-0-7-2843-0000399" }] },
            "UnitName": { "target": [{ "t": 3, "tp": 3, "v": { "1": "Coffre suspect", "n": 2 } }] },
        });
        assert_eq!(observed(functions), []);
    }

    #[test]
    fn names_a_looted_object_by_the_last_tooltip_before_the_loot() {
        let tooltips = stream([(2.0, json!("Mailbox")), (4.0, json!("Stolen Explosives")), (9.0, json!("Mailbox"))]);
        assert_eq!(looted(tooltips), [(673206, "Stolen Explosives".to_owned(), Confidence::High, 5.0)]);
    }

    #[test]
    fn does_not_name_a_looted_object_when_no_tooltip_came_before_the_loot() {
        assert_eq!(looted(stream([(9.0, json!("Stolen Explosives"))])), []);
    }

    /// One loot of object 673206 at t 5, with the sources of a name besides the tooltip.
    fn looted_with(extra: serde_json::Value) -> Vec<(i64, String, Confidence, f64)> {
        let mut functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "GameObjectName": stream([(4.0, json!("Mailbox"))]),
            "GetLootSourceInfo": { "1": [{ "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } }] },
        });
        functions.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        observed_with_events(functions, vec![event(5.0, "LOOT_READY", json!({ "n": 0 }))])
    }

    #[test]
    fn should_name_a_looted_object_by_the_name_of_its_guid_before_the_tooltip() {
        let extra = json!({
            "UnitNameFromGUID": { "GameObject-0-5208-0-7-673206-0000399": [{ "t": 5, "tp": 5, "v": { "1": "Stolen Explosives", "n": 1 } }] },
            "ObjectCast": stream([(3.0, json!({ "spellID": 6247, "target": "Solid Chest" }))]),
        });
        assert_eq!(looted_with(extra), [(673206, "Stolen Explosives".to_owned(), Confidence::High, 5.0)]);
    }

    #[test]
    fn should_name_a_looted_object_by_the_cast_before_the_loot_instead_of_the_last_tooltip() {
        let extra = json!({ "ObjectCast": stream([
            (1.0, json!({ "spellID": 3564, "target": "Tin Vein" })),
            (3.5, json!({ "spellID": 6247, "target": "Solid Chest" })),
        ]) });
        assert_eq!(looted_with(extra), [(673206, "Solid Chest".to_owned(), Confidence::High, 5.0)]);
    }

    #[test]
    fn should_not_name_a_looted_object_by_a_cast_too_long_before_the_loot() {
        let extra = json!({ "ObjectCast": stream([(-20.0, json!({ "spellID": 6247, "target": "Solid Chest" }))]) });
        assert_eq!(looted_with(extra), [(673206, "Mailbox".to_owned(), Confidence::High, 5.0)]);
    }

    #[test]
    fn should_use_a_cast_for_one_loot_only() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "ObjectCast": stream([(4.0, json!({ "spellID": 6247, "target": "Solid Chest" }))]),
            "GetLootSourceInfo": { "1": [
                { "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } },
                { "t": 8, "tp": 8, "v": { "1": "GameObject-0-5208-0-7-673207-0000400", "2": 1, "n": 2 } },
            ] },
        });
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 })), event(8.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(
            observed_with_events(functions, events),
            [(673206, "Solid Chest".to_owned(), Confidence::High, 5.0)]
        );
    }

    #[test]
    fn should_not_name_a_later_loot_by_a_cast_attempt_before_the_opening_one() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "GameObjectName": stream([(7.0, json!("Mailbox"))]),
            "ObjectCast": stream([
                (1.0, json!({ "spellID": 6247, "target": "Solid Chest" })),
                (3.0, json!({ "spellID": 6247, "target": "Solid Chest" })),
            ]),
            "GetLootSourceInfo": { "1": [
                { "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } },
                { "t": 8, "tp": 8, "v": { "1": "GameObject-0-5208-0-7-673207-0000400", "2": 1, "n": 2 } },
            ] },
        });
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 })), event(8.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(
            observed_with_events(functions, events),
            [
                (673206, "Solid Chest".to_owned(), Confidence::High, 5.0),
                (673207, "Mailbox".to_owned(), Confidence::High, 8.0)
            ]
        );
    }

    #[test]
    fn should_use_up_a_cast_with_the_loot_it_opened_though_the_guid_has_a_name() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "GameObjectName": stream([(7.0, json!("Mailbox"))]),
            "UnitNameFromGUID": { "GameObject-0-5208-0-7-673206-0000399": [{ "t": 5, "tp": 5, "v": { "1": "Stolen Explosives", "n": 1 } }] },
            "ObjectCast": stream([(3.0, json!({ "spellID": 6247, "target": "Stolen Explosives" }))]),
            "GetLootSourceInfo": { "1": [
                { "t": 5, "tp": 5, "v": { "1": "GameObject-0-5208-0-7-673206-0000399", "2": 1, "n": 2 } },
                { "t": 8, "tp": 8, "v": { "1": "GameObject-0-5208-0-7-673207-0000400", "2": 1, "n": 2 } },
            ] },
        });
        let events = vec![event(5.0, "LOOT_READY", json!({ "n": 0 })), event(8.0, "LOOT_READY", json!({ "n": 0 }))];
        assert_eq!(
            observed_with_events(functions, events),
            [
                (673206, "Stolen Explosives".to_owned(), Confidence::High, 5.0),
                (673207, "Mailbox".to_owned(), Confidence::High, 8.0)
            ]
        );
    }

    #[test]
    fn should_not_name_a_looted_object_by_a_cast_after_the_loot() {
        let extra = json!({ "ObjectCast": stream([(6.0, json!({ "spellID": 6247, "target": "Solid Chest" }))]) });
        assert_eq!(looted_with(extra), [(673206, "Mailbox".to_owned(), Confidence::High, 5.0)]);
    }

    #[test]
    fn should_name_an_object_soft_interact_offered_by_the_name_the_client_gave_it() {
        let functions = json!({
            "GetLocale": { "player": [{ "t": 0, "tp": 0, "v": "enUS" }] },
            "SoftInteractObject": stream([
                (3.0, json!({ "guid": "GameObject-0-4539-1-760891-707086-DF2E661549", "name": "Crow Effigy" })),
                (9.0, json!({ "guid": "GameObject-0-4539-1-760891-562111-DF2E661549", "name": "" })),
            ]),
        });
        assert_eq!(observed(functions), [(707086, "Crow Effigy".to_owned(), Confidence::High, 3.0)]);
    }
}
