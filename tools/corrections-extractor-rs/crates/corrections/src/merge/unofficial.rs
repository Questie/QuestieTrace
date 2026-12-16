//! Submissions of unofficial servers: private servers run the official client, and add NPCs and
//! objects of their own, far above the ids Forever has (its highest are 280918 for an NPC and
//! 710894 for an object). A submission that saw one is left out whole, not just the id: the
//! session that met it is one of several of the same player, and the others, such as a quest
//! offered only there, are as unofficial.

use crate::observe::StagedSession;
use corrections_observe::submission::ObservedSubmission;

/// The lowest NPC id that is not official.
pub const UNOFFICIAL_NPC_ID_FROM: i64 = 500_000;
/// The lowest object id that is not official.
pub const UNOFFICIAL_OBJECT_ID_FROM: i64 = 1_000_000;

/// The unofficial ids a session observed, as `npc 900100` and `object 2343022`.
fn unofficial_ids(staged: &StagedSession) -> impl Iterator<Item = String> + '_ {
    let npc_ids = staged
        .npc_name
        .groups
        .iter()
        .map(|group| group.entity_id)
        .chain(staged.npc_sub_name.groups.iter().map(|group| group.entity_id))
        .chain(staged.npc_level.iter().map(|obs| obs.entity_id))
        .chain(staged.npc_spawns.iter().map(|obs| obs.entity_id))
        .chain(staged.npc_friendly_to_faction.iter().map(|obs| obs.entity_id))
        .chain(staged.npc_rank.iter().map(|obs| obs.entity_id))
        .chain(staged.npc_drops.iter().map(|obs| obs.value.npc_id))
        .filter(|&id| id >= UNOFFICIAL_NPC_ID_FROM)
        .map(|id| format!("npc {id}"));
    let object_ids = staged
        .object_name
        .groups
        .iter()
        .map(|group| group.entity_id)
        .chain(staged.object_spawns.iter().map(|obs| obs.entity_id))
        .chain(staged.object_drops.iter().map(|obs| obs.value.object_id))
        .filter(|&id| id >= UNOFFICIAL_OBJECT_ID_FROM)
        .map(|id| format!("object {id}"));
    npc_ids.chain(object_ids)
}

/// Why a submission is left out, with who sent it; None for a submission that is kept. Every
/// unofficial id of its sessions is a reason, once, in ascending order.
pub fn unofficial_reasons(submission: &ObservedSubmission) -> Option<(Option<String>, Vec<String>)> {
    let sessions = || submission.sessions.iter().filter_map(|session| session.staged.as_ref());
    let mut reasons: Vec<String> = sessions().flat_map(unofficial_ids).collect();
    if reasons.is_empty() {
        return None;
    }
    reasons.sort_by_key(|reason| {
        let (kind, id) = reason.split_once(' ').unwrap_or_default();
        (kind.to_owned(), id.parse::<i64>().unwrap_or_default())
    });
    reasons.dedup();
    let contributor = sessions().find_map(|staged| staged.contributor_id.clone());
    Some((contributor, reasons))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::{Confidence, Observation};
    use crate::observers::item::npc_drops::NpcDrop;
    use corrections_observe::submission::ObservedSession;

    fn submission(sessions: Vec<StagedSession>) -> ObservedSubmission {
        ObservedSubmission {
            export_count: 1,
            dropped_exports: vec![],
            error: None,
            sessions: sessions
                .into_iter()
                .map(|staged| ObservedSession {
                    key: None,
                    repeated: false,
                    staged: Some(staged),
                })
                .collect(),
        }
    }

    fn level(entity_id: i64) -> Observation<f64> {
        Observation::new(entity_id, 1.0, Confidence::High, 0.0)
    }

    fn session_with_npc_level(entity_id: i64) -> StagedSession {
        StagedSession {
            contributor_id: Some("a1".to_owned()),
            npc_level: vec![level(entity_id)],
            ..Default::default()
        }
    }

    #[test]
    fn keeps_a_submission_with_only_official_ids() {
        let official = submission(vec![session_with_npc_level(280918)]);
        assert_eq!(unofficial_reasons(&official), None);
    }

    #[test]
    fn leaves_out_a_submission_whose_session_saw_an_unofficial_npc() {
        let unofficial = submission(vec![session_with_npc_level(823), session_with_npc_level(900100)]);
        assert_eq!(unofficial_reasons(&unofficial), Some((Some("a1".to_owned()), vec!["npc 900100".to_owned()])));
    }

    #[test]
    fn names_every_unofficial_id_once_in_ascending_order() {
        let session = StagedSession {
            npc_level: vec![level(6110030), level(2343001)],
            npc_drops: vec![Observation::new(276100, NpcDrop { npc_id: 2343001 }, Confidence::High, 0.0)],
            object_spawns: vec![],
            ..Default::default()
        };
        let reasons = unofficial_reasons(&submission(vec![session])).unwrap().1;
        assert_eq!(reasons, ["npc 2343001", "npc 6110030"]);
    }

    #[test]
    fn leaves_out_a_submission_whose_session_saw_an_unofficial_object() {
        let session = StagedSession {
            object_drops: vec![Observation::new(
                750,
                crate::observers::item::object_drops::ObjectDrop { object_id: 2343022 },
                Confidence::High,
                0.0,
            )],
            ..Default::default()
        };
        assert_eq!(unofficial_reasons(&submission(vec![session])).unwrap().1, ["object 2343022"]);
    }

    #[test]
    fn keeps_the_highest_official_ids() {
        let session = StagedSession {
            npc_level: vec![level(UNOFFICIAL_NPC_ID_FROM - 1)],
            object_drops: vec![Observation::new(
                750,
                crate::observers::item::object_drops::ObjectDrop {
                    object_id: UNOFFICIAL_OBJECT_ID_FROM - 1,
                },
                Confidence::High,
                0.0,
            )],
            ..Default::default()
        };
        assert_eq!(unofficial_reasons(&submission(vec![session])), None);
    }
}
