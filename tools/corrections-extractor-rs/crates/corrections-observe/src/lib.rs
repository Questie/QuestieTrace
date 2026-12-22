//! What the corrections extractor observes in a QuestieTrace submission. Ported from the
//! observers of a TypeScript tool this repository held until December 2026; see DESIGN.md.

/// The version of the code that observes: a hash of this crate, of trace-data and of spill,
/// without their tests and comments (`build/observer_version.rs`). What one version observed
/// in a submission, another may not.
pub const OBSERVER_VERSION: &str = env!("OBSERVER_VERSION");

pub mod aggregate;
pub mod codec;
pub mod guid;
pub mod item_link;
pub mod js;
pub mod observation;
pub mod observe;
pub mod observers;
pub mod probes;
pub mod resources;
pub mod submission;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
