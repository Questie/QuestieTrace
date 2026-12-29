//! The spells the player cast on world objects, read from the ObjectCast stream
//! (Modules/Trackers/ObjectCast.lua; Forever, schema 22+): one entry per cast attempt of a spell
//! that opens, mines, gathers or otherwise uses an object, with the object's name as the target.
//!
//! The stream has no object ID, so a cast only names an object another source gives an ID: the
//! loot that follows it (see `name.rs`).
//!
//! Privacy: the tracker records the target of the spells that target objects only, and sanitizes it.

use trace_data::stream::{entry_t, entry_v, get_stream};
use trace_data::{Session, Value};

#[derive(Clone, PartialEq, Debug)]
pub struct ObjectCast {
    /// The name of the object, or of the item for a spell that opens both.
    pub target: String,
    pub t: f64,
}

/// Every cast with a target, in the order they were recorded.
pub fn object_casts(session: &Session) -> Vec<ObjectCast> {
    let Some(casts) = get_stream(session, "ObjectCast", &[]) else {
        return Vec::new();
    };
    casts
        .iter()
        .filter_map(|entry| {
            let target = entry_v(entry)?.get("target").and_then(Value::as_str).filter(|target| !target.is_empty())?;
            Some(ObjectCast {
                target: target.to_owned(),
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

    fn casts(functions: serde_json::Value) -> Vec<(String, f64)> {
        with_session(&session_json(functions, vec![]), |s| {
            object_casts(s).into_iter().map(|cast| (cast.target, cast.t)).collect()
        })
    }

    #[test]
    fn should_read_the_target_and_time_of_each_cast() {
        let functions = json!({ "ObjectCast": stream([
            (3.0, json!({ "spellID": 6247, "target": "Solid Chest" })),
            (8.0, json!({ "spellID": 3564, "target": "Tin Vein" })),
        ]) });
        assert_eq!(casts(functions), [("Solid Chest".to_owned(), 3.0), ("Tin Vein".to_owned(), 8.0)]);
    }

    #[test]
    fn should_skip_casts_without_a_target() {
        let functions = json!({ "ObjectCast": stream([(3.0, json!({ "spellID": 6247 })), (4.0, json!({ "spellID": 6247, "target": "" }))]) });
        assert_eq!(casts(functions), []);
    }

    #[test]
    fn should_return_nothing_without_the_stream() {
        assert_eq!(casts(json!({})), []);
    }
}
