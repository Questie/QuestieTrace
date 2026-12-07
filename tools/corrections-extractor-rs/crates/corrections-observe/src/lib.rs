//! What the corrections extractor observes in a QuestieTrace submission. A port of the observers
//! of `tools/corrections-extractor`; see DESIGN.md.

pub mod aggregate;
pub mod codec;
pub mod guid;
pub mod item_link;
pub mod js;
pub mod memory;
pub mod observation;
pub mod observe;
pub mod observers;
pub mod probes;
pub mod resources;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
