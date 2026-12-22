//! `QuestXP.db[questId] = {questLevel, xp}`: Questie support data, not a questKeys field. Port
//! of `extract/observers/quest/questXp.ts`.
//!
//! Source: GetRewardXP, sampled in the quest dialog together with GetQuestID. The client reports
//! the XP scaled to the player's level, so each sample keeps that level: which samples show the
//! base value the database stores is decided when they are merged, in the `corrections` crate
//! (`merge/quest/quest_xp.rs`).

use crate::observation::{Confidence, Observation};
use trace_data::stream::{entry_t, entry_tp, entry_v, get_stream, last_at_or_before, Stream};
use trace_data::{KeyRef, Session, Value};

/// One GetRewardXP sample. JS shape `{xp, playerLevel}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuestXpValue {
    /// The XP the client showed.
    pub xp: f64,
    pub player_level: f64,
}

/// `v` of the latest entry recorded at or before `tp`, which orders samples taken at one `t`.
fn value_at_tp<'v, 'a>(stream: Stream<'v, 'a>, tp: f64) -> Option<&'v Value<'a>> {
    entry_v(&stream[last_at_or_before(stream.len(), |i| entry_tp(&stream[i]) <= tp)?])
}

pub fn observe(session: &Session) -> Vec<Observation<QuestXpValue>> {
    let quest_ids = get_stream(session, "GetQuestID", &[]).unwrap_or(&[]);
    let levels = get_stream(session, "UnitLevel", &[KeyRef::Str("player")]).unwrap_or(&[]);

    let mut observations = Vec::new();
    for entry in get_stream(session, "GetRewardXP", &[]).unwrap_or(&[]) {
        let Some(xp) = entry_v(entry).and_then(Value::as_num).filter(|&xp| xp > 0.0) else {
            continue;
        };
        let tp = entry_tp(entry);
        // TS skips `questId <= 0`, which lets NaN through.
        let Some(quest_id) = value_at_tp(quest_ids, tp).and_then(Value::as_num).filter(|&id| id > 0.0 || id.is_nan()) else {
            continue;
        };
        let Some(player_level) = value_at_tp(levels, tp).and_then(Value::as_num) else {
            continue;
        };
        observations.push(Observation::new(
            quest_id as i64,
            QuestXpValue { xp, player_level },
            Confidence::High,
            entry_t(entry),
        ));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{session_json, with_session};
    use serde_json::{json, Value as Json};

    /// test/fixtures.ts `apiSample(time, preciseTime, value)`.
    fn api_sample(t: f64, tp: f64, value: f64) -> Json {
        json!({ "t": t, "tp": tp, "v": value })
    }

    fn observed(functions: Json) -> Vec<Observation<QuestXpValue>> {
        with_session(&session_json(functions, vec![]), observe)
    }

    #[test]
    fn pairs_the_reward_xp_with_the_quest_id_and_player_level_sampled_at_the_same_time() {
        let observations = observed(json!({
            "GetQuestID": [api_sample(0.0, 0.0, 0.0), api_sample(10.0, 10.5, 312.0), api_sample(10.0, 10.6, 0.0)],
            "GetRewardXP": [api_sample(0.0, 0.0, 0.0), api_sample(10.0, 10.5, 900.0), api_sample(10.0, 10.6, 0.0)],
            "UnitLevel": { "player": [api_sample(0.0, 0.0, 9.0)] }}));
        let observed: Vec<_> = observations.into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect();
        assert_eq!(observed, [(312, QuestXpValue { xp: 900.0, player_level: 9.0 }, Confidence::High, 10.0)]);
    }

    #[test]
    fn skips_rewards_without_a_quest_id_or_player_level() {
        let no_quest = observed(json!({
            "GetQuestID": [api_sample(0.0, 0.0, 0.0)],
            "GetRewardXP": [api_sample(5.0, 5.0, 900.0)],
            "UnitLevel": { "player": [api_sample(0.0, 0.0, 9.0)] }}));
        let no_level = observed(json!({
            "GetQuestID": [api_sample(5.0, 5.0, 312.0)],
            "GetRewardXP": [api_sample(5.0, 5.0, 900.0)]}));
        assert_eq!(no_quest, []);
        assert_eq!(no_level, []);
    }
}
