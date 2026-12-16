//! The merges: what the observations of every session of an entity say together, one module
//! per field, next to their tests. Ports `extract/merge/` of the TypeScript tool.
//!
//! A merge reads what `corrections_observe` observed and nothing else of a submission, so
//! changing one changes no observation: a run that kept its observations merges them again.

pub mod blocked_contributors;
pub mod ignored;
pub mod item;
pub mod npc;
pub mod object;
pub mod quest;
pub mod resources;
pub mod scalars;
pub mod sessions;
pub mod spawn;
pub mod unofficial;
