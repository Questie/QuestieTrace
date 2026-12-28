//! TEMPORARY: contributors who played on an unofficial server, whose submissions are left out
//! whole until the intake has blocked them and their submissions are gone from the archive.
//! `unofficial` finds a submission by the npc or object only such a server has; the other
//! submissions of the same contributors, which saw none, are found here.
//!
//! Remove this file, its line in `merge/mod.rs` and its check in `run.rs`'s `fold` when the
//! archive no longer holds them.

use corrections_observe::submission::ObservedSubmission;

pub const BLOCKED_CONTRIBUTORS: [&str; 14] = [
    "00ea5747cefe60be7db35442fd71a208",
    "19a7fc7bf0d6dc219c6cce051eba2b76",
    "3862d670721d2a9af54468a4401a1754",
    "547801ba2d59dce299acc806a24f8fdf",
    "55e6b67045738b93db73c9b32b5d6fac",
    "5d3dbafbbfdeb0041c8e7db654653b4b",
    "625cf5a67e746ca062417847140f4b31",
    "62c7b09b88dea6a37a074aec908f7e20",
    "696baec9961728e03367219d97f35d87",
    "b782a42071be89539705eb4d46e3f0b9",
    "c287a0341d18fbbe19ffc370430794c8",
    "e5916049ddca55edf07a8d80d5a70766",
    "f06bfddff14dddfff167b3290ee3f68f",
    "fdfdbceff84d4dc94454cbbf7096da29",
];

/// The blocked contributor that sent the submission, if one did.
pub fn blocked_contributor(submission: &ObservedSubmission) -> Option<String> {
    submission
        .sessions
        .iter()
        .filter_map(|session| session.staged.as_ref()?.contributor_id.as_deref())
        .find(|contributor| BLOCKED_CONTRIBUTORS.contains(contributor))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::StagedSession;
    use corrections_observe::submission::ObservedSession;

    fn submission_of(contributor: &str) -> ObservedSubmission {
        ObservedSubmission {
            export_count: 1,
            dropped_exports: vec![],
            error: None,
            sessions: vec![ObservedSession {
                key: None,
                repeated: false,
                staged: Some(StagedSession {
                    contributor_id: Some(contributor.to_owned()),
                    ..Default::default()
                }),
            }],
        }
    }

    #[test]
    fn finds_the_blocked_contributor_of_a_submission_that_saw_nothing_unofficial() {
        let blocked = submission_of(BLOCKED_CONTRIBUTORS[0]);
        assert_eq!(blocked_contributor(&blocked).as_deref(), Some(BLOCKED_CONTRIBUTORS[0]));
    }

    #[test]
    fn keeps_the_submission_of_any_other_contributor() {
        assert_eq!(blocked_contributor(&submission_of("0123456789abcdef0123456789abcdef")), None);
    }
}
