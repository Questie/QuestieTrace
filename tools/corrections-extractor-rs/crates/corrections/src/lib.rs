//! Extracts Questie DB corrections and translations from QuestieTrace submissions. Ported
//! from a TypeScript tool this repository held until December 2026; see DESIGN.md.
//!
//! What is observed in a submission is the `corrections-observe` crate; its modules are named
//! here as if they were this crate's.

pub use corrections_observe::{aggregate, guid, item_link, js, observation, observe, observers, probes, resources};

pub mod accumulator;
pub mod finalize;
pub mod lua;
pub mod memory;
pub mod merge;
pub mod parquet_export;
pub mod pipeline;
pub mod run;
pub mod spilled;
pub mod store;
pub mod zone_names;

#[cfg(test)]
pub(crate) use corrections_observe::test_support;
