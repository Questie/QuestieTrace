//! npcKeys.minLevel / npcKeys.maxLevel - Questie fields 4 and 5. Port of
//! `extract/observers/npc/level.ts`.
//!
//! UnitLevel[token] from Modules/Trackers/UnitState.lua, paired with the NPC's GUID (see
//! unit_state.rs). Levels below 1 (-1 is "??", e.g. skull bosses) are skipped.

use crate::aggregate::Num;
use crate::observation::{Confidence, Observation};
use crate::observers::npc::unit_state::unit_state_encounters;
use rustc_hash::FxHashSet;
use trace_data::Session;

/// Each level of each NPC once per session.
pub fn observe(session: &Session) -> Vec<Observation<f64>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<(i64, Num)> = FxHashSet::default();
    for encounter in unit_state_encounters(session, "UnitLevel", &[]) {
        // `typeof level !== "number" || level < 1`: NaN is a number and not below 1.
        let Some(level) = encounter.value.as_num().filter(|&level| level >= 1.0 || level.is_nan()) else {
            continue;
        };
        if !seen.insert((encounter.npc_id, Num(level))) {
            continue;
        }
        observations.push(Observation::new(encounter.npc_id, level, Confidence::High, encounter.t));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, packed, session_json, with_session};
    use serde_json::{json, Value as Json};

    fn creature_guid(id: i64) -> String {
        format!("Creature-0-5208-0-7-{id}-000032")
    }

    /// TS `apiSample`: a stream entry; a null value is recorded as nil.
    fn sample(t: f64, tp: f64, v: Json) -> Json {
        if v.is_null() {
            json!({ "t": t, "tp": tp })
        } else {
            json!({ "t": t, "tp": tp, "v": v })
        }
    }

    fn trace_event(name: &str, t: f64) -> Json {
        event(t, name, packed(&[]))
    }

    fn observed(functions: Json, events: Vec<Json>) -> Vec<(i64, f64, Confidence, f64)> {
        with_session(&session_json(functions, events), |s| {
            observe(s).into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect()
        })
    }

    #[test]
    fn records_the_level_sampled_with_the_target_guid() {
        let functions = json!({
            "UnitGUID": { "target": [sample(5.0, 5.0, creature_guid(200001).into())] },
            "UnitLevel": { "target": [sample(5.0, 5.0, 12.into())] }});
        assert_eq!(observed(functions, vec![]), [(200001, 12.0, Confidence::High, 5.0)]);
    }

    #[test]
    fn uses_an_unchanged_level_when_the_mouseover_event_fired_at_the_guid_sample() {
        let functions = json!({
            "UnitGUID": { "mouseover": [sample(3.0, 3.0, creature_guid(200001).into()), sample(8.0, 8.0, creature_guid(200002).into())] },
            "UnitLevel": { "mouseover": [sample(3.0, 3.0, 12.into())] }});
        let events = vec![trace_event("UPDATE_MOUSEOVER_UNIT", 3.0), trace_event("UPDATE_MOUSEOVER_UNIT", 8.0)];
        let levels: Vec<(i64, f64)> = observed(functions, events).into_iter().map(|(id, level, ..)| (id, level)).collect();
        assert_eq!(levels, [(200001, 12.0), (200002, 12.0)]);
    }

    #[test]
    fn does_not_pair_a_stale_level_with_a_guid_sampled_at_another_event() {
        let functions = json!({
            "UnitGUID": { "target": [sample(3.0, 3.0, creature_guid(200001).into()), sample(8.0, 8.0, creature_guid(200002).into())] },
            "UnitLevel": { "target": [sample(3.0, 3.0, 12.into())] }});
        let events = vec![trace_event("PLAYER_TARGET_CHANGED", 3.0), trace_event("QUEST_DETAIL", 8.0)];
        let ids: Vec<i64> = observed(functions, events).into_iter().map(|(id, ..)| id).collect();
        assert_eq!(ids, [200001]);
    }

    #[test]
    fn pairs_each_guid_with_its_own_level_when_the_target_changed_twice_at_the_same_time() {
        let functions = json!({
            "UnitGUID": { "target": [sample(5.0, 5.1, creature_guid(200001).into()), sample(5.0, 5.3, creature_guid(200002).into())] },
            "UnitLevel": { "target": [sample(5.0, 5.2, 12.into()), sample(5.0, 5.4, 30.into())] }});
        let levels: Vec<(i64, f64)> = observed(functions, vec![]).into_iter().map(|(id, level, ..)| (id, level)).collect();
        assert_eq!(levels, [(200001, 12.0), (200002, 30.0)]);
    }

    #[test]
    fn skips_unknown_levels() {
        let functions = json!({
            "UnitGUID": { "target": [sample(5.0, 5.0, creature_guid(200001).into())] },
            "UnitLevel": { "target": [sample(5.0, 5.0, (-1).into())] }});
        assert_eq!(observed(functions, vec![]), []);
    }

    #[test]
    fn records_each_level_of_an_npc_once_per_session() {
        let functions = json!({
            "UnitGUID": { "target": [sample(3.0, 3.0, creature_guid(200001).into()), sample(4.0, 4.0, Json::Null), sample(5.0, 5.0, creature_guid(200001).into())] },
            "UnitLevel": { "target": [sample(3.0, 3.0, 12.into()), sample(4.0, 4.0, 30.into()), sample(5.0, 5.0, 12.into())] }});
        let levels: Vec<(i64, f64)> = observed(functions, vec![]).into_iter().map(|(id, level, ..)| (id, level)).collect();
        assert_eq!(levels, [(200001, 12.0)]);
    }
}
