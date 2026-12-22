//! Field observers: one module per field and entity, each with its value type and observer, next
//! to their tests. The merges of what they observe are in the `corrections` crate, under the same
//! names (`merge/`). See DESIGN.md.

pub mod guid_encounters;
pub mod item;
pub mod npc;
pub mod object;
pub mod quest;
pub mod spawn;
