//! The sessions a run folded, numbered in fold order: each one's server time and contributor.

use crate::observation::SessionId;

/// A contributor of sessions, as the fold numbers them: the pseudonymous contributor of the
/// session's submission, or the session itself when its submission names none (TS
/// `contributorId ?? "session:<key>"`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContributorId(pub u32);

/// What merges may know about the sessions observations came from.
#[derive(Default)]
pub struct Sessions {
    /// Per session, its first GetServerTime(): the realm time around its start.
    server_times: Vec<Option<f64>>,
    /// Per session, its contributor.
    contributors: Vec<ContributorId>,
}

impl Sessions {
    /// Registers the next folded session.
    pub fn add(&mut self, server_time: Option<f64>, contributor: ContributorId) -> SessionId {
        self.server_times.push(server_time);
        self.contributors.push(contributor);
        SessionId(self.server_times.len() as u32 - 1)
    }

    /// The session's contributor.
    pub fn contributor(&self, session: SessionId) -> ContributorId {
        self.contributors[session.0 as usize]
    }

    pub fn len(&self) -> usize {
        self.server_times.len()
    }

    pub fn is_empty(&self) -> bool {
        self.server_times.is_empty()
    }

    /// The session's first server time; None when it was not recorded.
    pub fn server_time(&self, session: SessionId) -> Option<f64> {
        self.server_times[session.0 as usize]
    }
}
