//! The world objects the client offered the player to interact with, read from the
//! SoftInteractObject stream (Modules/Trackers/SoftInteract.lua; Forever, schema 24+): the object's
//! GUID, which has its ID, and its name, when the client gave it.
//!
//! The entry's time is the first sighting. Soft interact has a short range, so the player's
//! position then is near the object: it needs no click, loot or tooltip to place an object, and it
//! is the only place a quest object that is only clicked gets its ID. The stream only has entries
//! for players that have the interact key on (CVar softTargetInteract 2 or 3).
//!
//! Privacy: only GameObject GUIDs are recorded.

use crate::guid::{parse_guid, GuidKind};
use trace_data::stream::{entry_t, entry_v, get_stream};
use trace_data::{Session, Value};

#[derive(Clone, PartialEq, Debug)]
pub struct SoftInteract {
    pub object_id: i64,
    /// None when the client did not give the name.
    pub name: Option<String>,
    pub t: f64,
}

/// Every object offered for interaction, in the order they were recorded.
pub fn soft_interacts(session: &Session) -> Vec<SoftInteract> {
    let Some(objects) = get_stream(session, "SoftInteractObject", &[]) else {
        return Vec::new();
    };
    objects
        .iter()
        .filter_map(|entry| {
            let value = entry_v(entry)?;
            let parsed = parse_guid(value.get("guid").and_then(Value::as_str));
            let (GuidKind::Object, Some(id)) = (parsed.kind, parsed.id) else {
                return None;
            };
            Some(SoftInteract {
                object_id: id as i64,
                name: value.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned),
                t: entry_t(entry),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{session_json, stream, with_session};
    use serde_json::json;

    fn objects(functions: serde_json::Value) -> Vec<(i64, Option<String>, f64)> {
        with_session(&session_json(functions, vec![]), |s| {
            soft_interacts(s).into_iter().map(|object| (object.object_id, object.name, object.t)).collect()
        })
    }

    #[test]
    fn should_read_the_id_from_the_guid_and_the_name() {
        let functions = json!({ "SoftInteractObject": stream([
            (3.0, json!({ "guid": "GameObject-0-4539-1-760891-707086-DF2E661549", "name": "Crow Effigy" })),
        ]) });
        assert_eq!(objects(functions), [(707086, Some("Crow Effigy".to_owned()), 3.0)]);
    }

    #[test]
    fn should_keep_an_object_the_client_gave_no_name() {
        let functions = json!({ "SoftInteractObject": stream([
            (3.0, json!({ "guid": "GameObject-0-4539-1-760891-707086-DF2E661549", "name": "" })),
        ]) });
        assert_eq!(objects(functions), [(707086, None, 3.0)]);
    }

    #[test]
    fn should_skip_anything_but_game_object_guids() {
        let functions = json!({ "SoftInteractObject": stream([
            (1.0, json!({ "guid": "Creature-0-5208-0-7-823-000031", "name": "Hogger" })),
            (2.0, json!({ "guid": "Player-5284-0362", "name": "Somebody" })),
            (3.0, json!({ "guid": "", "name": "Nothing" })),
            (4.0, json!({ "name": "No guid" })),
        ]) });
        assert_eq!(objects(functions), []);
    }

    #[test]
    fn should_return_nothing_without_the_stream() {
        assert_eq!(objects(json!({})), []);
    }
}
