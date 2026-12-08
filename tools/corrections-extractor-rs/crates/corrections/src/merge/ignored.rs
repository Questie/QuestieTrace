//! NPCs and objects nothing is exported for: neither their own record nor where other records
//! name them (item drops, quest starters and enders, quest objectives, the kill credit review).
//! Port of `extract/emit/ignored.ts`.

use crate::merge::quest::objectives::QuestObjectivesValue;
use crate::observers::quest::finished_by::FinishedByFinisher;
use crate::observers::quest::started_by::StartedByStarter;
use indexmap::IndexMap;

pub const IGNORED_NPC_IDS: [i64; 1] = [6110000];
pub const IGNORED_OBJECT_IDS: [i64; 1] = [7983211];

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
