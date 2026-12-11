//! The race and class of characters, for questKeys.requiredRaces and questKeys.requiredClasses
//! (Questie fields 6 and 7), merged in the `corrections` crate
//! (`merge/quest/character_requirements.rs`). Port of
//! `extract/observers/quest/questCharacters.ts` and `characterLevels.ts`.
//!
//! - Quest characters: the characters that saw a quest. A quest is only offered to, accepted,
//!   carried or turned in by characters that may take it, so every sighting proves its race and
//!   class allowed. entityId: the quest; once per quest and session.
//! - Character levels: the characters played at each level. Their classes together are every
//!   class, and each race's share of them tells a race that never saw a quest from one that may
//!   not take it (classes are only the ones seen). entityId: the character's level;
//!   once per level the session's UnitLevel("player") stream had.
//! - Quest professions: the professions and their skill of the characters that accepted a quest,
//!   for questKeys.requiredSkill. Only acceptance proves a profession: a character can drop it
//!   after accepting and still turn the quest in. entityId: the quest; once per quest and session.

use super::required_races::{accepted_quest_id, quest_sightings};
use crate::aggregate::Num;
use crate::observation::{Confidence, Observation};
use crate::probes::player_character_at;
use crate::probes::stream_value_at;
use rustc_hash::FxHashSet;
use trace_data::stream::{entry_t, entry_v, get_stream};
use trace_data::{KeyRef, Session, Value};

/// (raceId, classId) of `UnitRace` / `UnitClass("player")`. JS shape `[raceId, classId]`.
pub type CharacterValue = (Num, Num);

/// TS `observeQuestCharacters`: the character's race and class for every quest the session saw,
/// once per quest.
pub fn observe_quest_characters(session: &Session) -> Vec<Observation<CharacterValue>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<Num> = FxHashSet::default();
    for (quest_id, t) in quest_sightings(session) {
        if seen.contains(&Num(quest_id)) {
            continue;
        }
        let Some((race_id, class_id)) = player_character_at(session, t) else {
            continue;
        };
        seen.insert(Num(quest_id));
        observations.push(Observation::new(quest_id as i64, (Num(race_id), Num(class_id)), Confidence::High, t));
    }
    observations
}

/// TS `observeCharacterLevels`: the character's race and class once for every level it had in the
/// session.
pub fn observe_character_levels(session: &Session) -> Vec<Observation<CharacterValue>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<i64> = FxHashSet::default();
    for entry in get_stream(session, "UnitLevel", &[KeyRef::Str("player")]).unwrap_or(&[]) {
        let Some(level) = entry_v(entry).and_then(Value::as_num) else { continue };
        if level.fract() != 0.0 || level <= 0.0 || seen.contains(&(level as i64)) {
            continue;
        }
        let t = entry_t(entry);
        let Some((race_id, class_id)) = player_character_at(session, t) else {
            continue;
        };
        seen.insert(level as i64);
        observations.push(Observation::new(level as i64, (Num(race_id), Num(class_id)), Confidence::High, t));
    }
    observations
}

/// The character's level and professions when it accepted a quest.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfessionsValue {
    /// `UnitLevel("player")`.
    pub level: Num,
    /// (skillLine, skill level) of each profession, in `GetProfessions` order.
    pub skills: Vec<(Num, Num)>,
}

/// The professions of the character at `t` (`GetProfessions` and `GetProfessionInfo`, whose third
/// value is the skill level and seventh the skill line); None when they were not sampled yet.
fn professions_at(session: &Session, t: f64) -> Option<Vec<(Num, Num)>> {
    let indices = stream_value_at(session, "GetProfessions", &[], t).filter(|value| value.is_table())?;
    let count = indices.get("n").and_then(Value::as_num).unwrap_or(0.0) as usize;
    let mut professions = Vec::new();
    for position in 1..=count {
        let Some(index) = indices.get(position as f64).and_then(Value::as_num) else {
            continue;
        };
        let info = stream_value_at(session, "GetProfessionInfo", &[KeyRef::Num(index)], t).filter(|value| value.is_table())?;
        let (Some(level), Some(skill_line)) = (info.get(3).and_then(Value::as_num), info.get(7).and_then(Value::as_num)) else {
            return None;
        };
        professions.push((Num(skill_line), Num(level)));
    }
    Some(professions)
}

/// The character's professions whenever it accepted a quest, once per quest.
pub fn observe_quest_professions(session: &Session) -> Vec<Observation<ProfessionsValue>> {
    let mut observations = Vec::new();
    let mut seen: FxHashSet<Num> = FxHashSet::default();
    for event in session.events() {
        if !event.is("QUEST_ACCEPTED") {
            continue;
        }
        let Some(quest_id) = accepted_quest_id(event.args()) else { continue };
        if seen.contains(&Num(quest_id)) {
            continue;
        }
        let t = event.t();
        let level = stream_value_at(session, "UnitLevel", &[KeyRef::Str("player")], t).and_then(Value::as_num);
        let (Some(level), Some(skills)) = (level.filter(|&level| level > 0.0), professions_at(session, t)) else {
            continue;
        };
        seen.insert(Num(quest_id));
        observations.push(Observation::new(
            quest_id as i64,
            ProfessionsValue { level: Num(level), skills },
            Confidence::High,
            t,
        ));
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{event, packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};

    fn undead_paladin() -> Json {
        json!({
            "UnitRace": { "player": stream([(0.0, json!({ "n": 3, "1": "Undead", "2": "Scourge", "3": 5 }))]) },
            "UnitClass": { "player": stream([(0.0, json!({ "n": 3, "1": "Paladin", "2": "PALADIN", "3": 2 }))]) }})
    }

    fn with(mut functions: Json, more: Json) -> Json {
        for (name, value) in more.as_object().expect("functions").clone() {
            functions[name] = value;
        }
        functions
    }

    fn ids(observations: Vec<Observation<CharacterValue>>) -> Vec<(i64, (f64, f64))> {
        observations.into_iter().map(|obs| (obs.entity_id, (obs.value.0 .0, obs.value.1 .0))).collect()
    }

    #[test]
    fn records_the_race_and_class_of_the_character_for_every_quest_the_session_saw_once_per_quest() {
        let functions = with(
            undead_paladin(),
            json!({
                "GetQuestID": stream([(2.0, json!(90902))]),
                "C_GossipInfo.GetAvailableQuests": stream([(3.0, json!([{ "questID": 90903 }]))]),
                "QuestLog": stream([(4.0, json!([90902]))])}),
        );
        let session = session_json(functions, vec![event(5.0, "QUEST_ACCEPTED", packed(&[json!(90902)]))]);
        assert_eq!(
            ids(with_session(&session, observe_quest_characters)),
            [(90902, (5.0, 2.0)), (90903, (5.0, 2.0))]
        );
    }

    #[test]
    fn records_no_quest_character_when_the_race_or_class_is_unknown() {
        let functions = json!({
            "UnitRace": undead_paladin()["UnitRace"].clone(),
            "GetQuestID": stream([(2.0, json!(90902))])});
        assert_eq!(ids(with_session(&session_json(functions, vec![]), observe_quest_characters)), []);
    }

    #[test]
    fn records_the_race_and_class_of_the_character_once_for_every_level_it_had_in_the_session() {
        let levels = stream([(0.0, json!(11)), (50.0, json!(12)), (70.0, json!(12)), (90.0, json!(13))]);
        let functions = with(undead_paladin(), json!({ "UnitLevel": { "player": levels } }));
        assert_eq!(
            ids(with_session(&session_json(functions, vec![]), observe_character_levels)),
            [(11, (5.0, 2.0)), (12, (5.0, 2.0)), (13, (5.0, 2.0))]
        );
    }

    fn leatherworker() -> Json {
        json!({
            "UnitLevel": { "player": stream([(0.0, json!(30))]) },
            "GetProfessions": stream([(0.0, json!({ "n": 5, "1": 3, "4": 5 }))]),
            "GetProfessionInfo": {
                "3": stream([(0.0, json!({ "n": 10, "1": "Leatherworking", "3": 226, "4": 300, "7": 165 }))]),
                "5": stream([(0.0, json!({ "n": 10, "1": "Fishing", "3": 12, "4": 75, "7": 356 }))])}})
    }

    /// (quest, character level, (skill line, skill) of each profession).
    type Accepted = (i64, f64, Vec<(f64, f64)>);

    fn professions(session: &Json) -> Vec<Accepted> {
        with_session(session, |s| {
            observe_quest_professions(s)
                .into_iter()
                .map(|obs| {
                    let skills = obs.value.skills.iter().map(|(line, level)| (line.0, level.0)).collect();
                    (obs.entity_id, obs.value.level.0, skills)
                })
                .collect()
        })
    }

    #[test]
    fn records_the_professions_of_the_character_once_for_every_quest_it_accepted() {
        let accepted = |t| event(t, "QUEST_ACCEPTED", packed(&[json!(90854)]));
        let session = session_json(leatherworker(), vec![accepted(5.0), accepted(9.0)]);
        assert_eq!(professions(&session), [(90854, 30.0, vec![(165.0, 226.0), (356.0, 12.0)])]);
    }

    #[test]
    fn records_no_professions_of_quests_only_seen_and_not_accepted() {
        let functions = with(leatherworker(), json!({ "QuestLog": stream([(4.0, json!([90854]))]) }));
        assert_eq!(professions(&session_json(functions, vec![])), []);
    }

    #[test]
    fn records_a_character_without_professions_and_none_before_they_were_sampled() {
        let functions = json!({
            "UnitLevel": { "player": stream([(0.0, json!(12))]) },
            "GetProfessions": stream([(3.0, json!({ "n": 5 }))])});
        let accepted = |t, quest| event(t, "QUEST_ACCEPTED", packed(&[json!(quest)]));
        let session = session_json(functions, vec![accepted(1.0, 1), accepted(5.0, 2)]);
        assert_eq!(professions(&session), [(2, 12.0, vec![])]);
    }

    #[test]
    fn records_no_level_without_the_characters_level() {
        assert_eq!(ids(with_session(&session_json(undead_paladin(), vec![]), observe_character_levels)), []);
    }
}
