//! Quests, NPCs and objects nothing is exported for: not their own record, no translation, and not
//! where other records name them (item drops, quest starters and enders, quest objectives, the
//! kill credit review). Port of `extract/emit/ignored.ts`, with the quests added.

use crate::aggregate::SessionScalars;
use crate::merge::quest::objectives::QuestObjectivesValue;
use crate::observation::Observation;
use crate::observe::StagedSession;
use crate::observers::quest::finished_by::FinishedByFinisher;
use crate::observers::quest::started_by::StartedByStarter;
use indexmap::IndexMap;

pub const IGNORED_NPC_IDS: [i64; 1] = [6110000];
pub const IGNORED_OBJECT_IDS: [i64; 1] = [7983211];
/// Quests nothing is exported for.
pub const IGNORED_QUEST_IDS: [i64; 1] = [236];

/// The session without what it observed of an ignored quest, NPC or object: their own fields, their
/// translations, and the drops of an ignored NPC or object. Nothing of them reaches any output (no
/// trace module, no lookup), while the observation store keeps what was observed, as this runs
/// after it, when a session is folded.
///
/// Not here, as they decide more than the ignored entity's own output (see `finalize`): the quest
/// starters and finishers, whose ignored givers still count for a quest's faction splits and
/// turn-in points, and the objectives, whose matches must still cover every objective the API
/// reports. Both leave the ignored ids out of what they export.
pub fn without_ignored(mut staged: StagedSession) -> StagedSession {
    fn scalars<T>(summary: &mut SessionScalars<T>, ignored: &[i64]) {
        summary.groups.retain(|group| !ignored.contains(&group.entity_id));
    }
    fn log<T>(observations: &mut Vec<Observation<T>>, ignored: &[i64]) {
        observations.retain(|obs| !ignored.contains(&obs.entity_id));
    }
    let (quests, npcs, objects) = (&IGNORED_QUEST_IDS[..], &IGNORED_NPC_IDS[..], &IGNORED_OBJECT_IDS[..]);

    scalars(&mut staged.zone_or_sort, quests);
    scalars(&mut staged.quest_name, quests);
    scalars(&mut staged.quest_level, quests);
    scalars(&mut staged.objectives_text, quests);
    scalars(&mut staged.objective_count, quests);
    scalars(&mut staged.lookups.quest_name, quests);
    scalars(&mut staged.lookups.objectives_text, quests);
    log(&mut staged.quest_characters, quests);
    log(&mut staged.quest_professions, quests);
    log(&mut staged.required_level, quests);
    log(&mut staged.objectives, quests);
    log(&mut staged.trigger_end, quests);
    log(&mut staged.started_by, quests);
    log(&mut staged.finished_by, quests);
    log(&mut staged.reputation_reward, quests);
    log(&mut staged.quest_xp, quests);
    log(&mut staged.quest_factions, quests);
    log(&mut staged.turn_in_poi, quests);

    scalars(&mut staged.npc_name, npcs);
    scalars(&mut staged.npc_sub_name, npcs);
    scalars(&mut staged.lookups.npc_name, npcs);
    scalars(&mut staged.lookups.npc_sub_name, npcs);
    log(&mut staged.npc_spawns, npcs);
    log(&mut staged.npc_level, npcs);
    log(&mut staged.npc_friendly_to_faction, npcs);
    log(&mut staged.npc_rank, npcs);
    staged.npc_drops.retain(|obs| !npcs.contains(&obs.value.npc_id));

    scalars(&mut staged.object_name, objects);
    scalars(&mut staged.lookups.object_name, objects);
    log(&mut staged.object_spawns, objects);
    staged.object_drops.retain(|obs| !objects.contains(&obs.value.object_id));
    staged
}

/// TS `withoutIgnoredEntities`: the values of every entity but the ignored ones.
pub fn without_ignored_entities<T>(values: IndexMap<i64, T>, ignored: &[i64]) -> IndexMap<i64, T> {
    values.into_iter().filter(|(id, _)| !ignored.contains(id)).collect()
}

/// TS `withoutIgnoredIds`: the values with the ignored ids taken out; values left with no id are
/// dropped.
pub fn without_ignored_ids(values: IndexMap<i64, Vec<i64>>, ignored: &[i64]) -> IndexMap<i64, Vec<i64>> {
    let kept = |ids: Vec<i64>| -> Vec<i64> { ids.into_iter().filter(|other| !ignored.contains(other)).collect() };
    values.into_iter().map(|(id, ids)| (id, kept(ids))).filter(|(_, ids)| !ids.is_empty()).collect()
}

/// A quest starter or ender observation: the NPC or the object it names, if it names one (TS
/// `{ creatureId?: number; objectId?: number }`).
pub trait Giver {
    fn creature_id(&self) -> Option<i64>;
    fn object_id(&self) -> Option<i64>;
}

impl Giver for StartedByStarter {
    fn creature_id(&self) -> Option<i64> {
        match *self {
            StartedByStarter::Creature(id) => Some(id),
            StartedByStarter::Object(_) | StartedByStarter::Item(_) => None,
        }
    }

    fn object_id(&self) -> Option<i64> {
        match *self {
            StartedByStarter::Object(id) => Some(id),
            StartedByStarter::Creature(_) | StartedByStarter::Item(_) => None,
        }
    }
}

impl Giver for FinishedByFinisher {
    fn creature_id(&self) -> Option<i64> {
        match *self {
            FinishedByFinisher::Creature(id) => Some(id),
            FinishedByFinisher::Object(_) => None,
        }
    }

    fn object_id(&self) -> Option<i64> {
        match *self {
            FinishedByFinisher::Object(id) => Some(id),
            FinishedByFinisher::Creature(_) => None,
        }
    }
}

/// TS `isIgnoredGiver`: whether a quest starter or ender observation names an ignored NPC or
/// object.
pub fn is_ignored_giver(giver: &impl Giver) -> bool {
    giver.creature_id().is_some_and(|id| IGNORED_NPC_IDS.contains(&id)) || giver.object_id().is_some_and(|id| IGNORED_OBJECT_IDS.contains(&id))
}

/// Whether `id`, a number as objectives hold their ids, is one of `ignored`.
fn is_ignored(ignored: &[i64], id: f64) -> bool {
    ignored.iter().any(|&ignored| ignored as f64 == id)
}

/// TS `withoutIgnoredObjectives`: quest objectives without the ignored NPCs and objects; a kill
/// credit based on an ignored NPC is dropped.
pub fn without_ignored_objectives(mut objectives: QuestObjectivesValue) -> QuestObjectivesValue {
    let ignored_npc = |id: f64| is_ignored(&IGNORED_NPC_IDS, id);
    objectives.creatures.retain(|&id| !ignored_npc(id));
    objectives.objects.retain(|&id| !is_ignored(&IGNORED_OBJECT_IDS, id));
    objectives.kill_credits.retain(|credit| !ignored_npc(credit.base_id));
    for credit in &mut objectives.kill_credits {
        credit.ids.retain(|&id| !ignored_npc(id));
    }
    objectives.creature_icons.retain(|&(id, _)| !ignored_npc(id));
    for review in &mut objectives.kill_credit_review {
        review.kept.retain(|npc| !ignored_npc(npc.id));
        review.dropped.retain(|npc| !ignored_npc(npc.id));
    }
    objectives
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::quest::objectives::{KillCredit, KillCreditReview, ReviewedNpc};
    use crate::observers::quest::objectives::CreatureIcon;

    const NPC: i64 = 6110000;
    const OBJECT: i64 = 7983211;

    // describe("isIgnoredGiver")

    #[test]
    fn tells_ignored_npcs_and_objects_from_others() {
        assert!(is_ignored_giver(&FinishedByFinisher::Creature(NPC)));
        assert!(is_ignored_giver(&FinishedByFinisher::Object(OBJECT)));
        assert!(!is_ignored_giver(&FinishedByFinisher::Creature(823)));
        // TS `{}`: a starter that names neither an NPC nor an object.
        assert!(!is_ignored_giver(&StartedByStarter::Item(750)));
    }

    // describe("withoutIgnoredObjectives")

    #[test]
    fn leaves_ignored_npcs_and_objects_out_of_creature_and_object_objectives() {
        let objectives = QuestObjectivesValue {
            creatures: vec![823.0, NPC as f64],
            objects: vec![OBJECT as f64],
            items: vec![750.0],
            ..QuestObjectivesValue::default()
        };
        let expected = QuestObjectivesValue {
            creatures: vec![823.0],
            items: vec![750.0],
            ..QuestObjectivesValue::default()
        };
        assert_eq!(without_ignored_objectives(objectives), expected);
    }

    #[test]
    fn drops_a_kill_credit_based_on_an_ignored_npc_and_leaves_it_out_of_the_others() {
        let credit = |ids: &[f64], base_id: f64| KillCredit {
            ids: ids.to_vec(),
            base_id,
            icon: None,
        };
        let objectives = without_ignored_objectives(QuestObjectivesValue {
            kill_credits: vec![credit(&[NPC as f64, 824.0], NPC as f64), credit(&[823.0, NPC as f64], 823.0)],
            ..QuestObjectivesValue::default()
        });

        assert_eq!(objectives.kill_credits, [credit(&[823.0], 823.0)]);
    }

    #[test]
    fn leaves_ignored_npcs_out_of_the_icons_and_the_kill_credit_review() {
        let reviewed = |id: f64, name: &str, contributors: usize| ReviewedNpc {
            id,
            name: name.to_owned(),
            contributors,
        };
        let review = |kept: Vec<ReviewedNpc>, dropped: Vec<ReviewedNpc>| KillCreditReview {
            index: 1,
            text: "x".to_owned(),
            kept,
            dropped,
        };
        let objectives = without_ignored_objectives(QuestObjectivesValue {
            creatures: vec![823.0],
            creature_icons: vec![(823.0, CreatureIcon::Talk), (NPC as f64, CreatureIcon::Talk)],
            kill_credit_review: vec![review(vec![reviewed(NPC as f64, "a", 3)], vec![reviewed(823.0, "b", 1)])],
            ..QuestObjectivesValue::default()
        });

        assert_eq!(objectives.creature_icons, [(823.0, CreatureIcon::Talk)]);
        assert_eq!(objectives.kill_credit_review, [review(vec![], vec![reviewed(823.0, "b", 1)])]);
    }
}
