//! What is observed in one submission: every session of every export it holds.
//!
//! [`observe_submission`] depends on the submission alone, never on another one or on the run.
//! That is what lets a run keep the result and use it again: it is the same whenever the
//! submission and this crate are.

use crate::observe::{observe_session, StagedSession};
use std::collections::HashSet;
use trace_data::submission::Submission;
use trace_data::{Arena, Inflater, SessionKey};

/// One submission after observing.
pub struct ObservedSubmission {
    /// Exports that decoded.
    pub export_count: usize,
    /// Why each export that did not decode was dropped, when others did.
    pub dropped_exports: Vec<String>,
    /// Why nothing of the submission could be read.
    pub error: Option<String>,
    /// Its sessions, in export order.
    pub sessions: Vec<ObservedSession>,
}

pub struct ObservedSession {
    /// None for a session that cannot be told from its copies.
    pub key: Option<SessionKey>,
    /// The submission held this session earlier already: only the first copy is observed.
    pub repeated: bool,
    /// None for a session that is not observed: not Forever, or repeated.
    pub staged: Option<StagedSession>,
}

/// The most arena memory a worker keeps between submissions. A reset arena keeps its largest
/// block, which only grows, so without a cap every worker would hold on to the largest
/// submission it ever decoded (5% sample: +2 GB). Per submission the arena takes a median
/// 10 MB, p90 37 MB; caps of 0, 16, 32 and 64 MB ran equally fast, 16 MB used the least memory.
const ARENA_KEPT_BYTES: usize = 16 << 20;

/// Decodes and observes one submission.
///
/// Every session is observed, also one a newer submission exports again: which copy of a
/// session a run uses is the run's to decide, when it folds.
pub fn observe_submission(submission: Submission, inflater: &mut Inflater, arena: &mut Arena) -> ObservedSubmission {
    // A character is counted once per contributor (see observers/quest/characters.rs).
    let contributor_id = (!submission.contributor_id.is_empty()).then(|| submission.contributor_id.clone());
    let decoded = submission.decode(arena);
    let mut seen = HashSet::new();
    let mut sessions = Vec::new();
    for trace in &decoded.traces {
        for session in trace.sessions() {
            let key = session.key();
            let repeated = key.is_some_and(|key| !seen.insert(key));
            let staged = if repeated {
                None
            } else {
                observe_session(&session).map(|staged| StagedSession {
                    contributor_id: contributor_id.clone(),
                    ..staged
                })
            };
            sessions.push(ObservedSession { key, repeated, staged });
        }
    }
    let observed = ObservedSubmission {
        export_count: decoded.traces.len(),
        dropped_exports: decoded.dropped_exports,
        error: decoded.error,
        sessions,
    };
    // The next submission inflates into this one's buffers and decodes into this arena.
    submission.recycle(inflater);
    arena.reset();
    if arena.allocated_bytes() > ARENA_KEPT_BYTES {
        *arena = Arena::new();
    }
    observed
}
