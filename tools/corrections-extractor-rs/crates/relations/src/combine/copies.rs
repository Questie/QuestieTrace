//! Copies of one quest, and the families resolution reads prerequisite lists by.
//!
//! Many Forever quests exist in several copies (faction or race versions), and turning in any copy
//! marks every copy completed in the same moment. cooccurrence finds these pairs in the completion
//! histories (co-flags, `signals/cooccurrence/coflag.rs`) and lists those each turned in by someone
//! as `copies` in its candidates file. They are combine's one definition of a copy:
//! - a written target that is a copy of the reference's target agrees with it where copies work the
//!   same in game (`views.rs`: prerequisites, and exclusiveTo across audiences);
//! - copies are one prerequisite: a list of them alone is OR, and an AND list takes them all, since
//!   completing one completes every copy ([`Families`], `resolve::choose_group_kind`).
//!
//! Families also join quests of the same name, as combine did before it read co-flags: faction
//! copies that complete separately share a name too, and an AND list of them would demand every
//! one. A name alone does not make a copy, though. Some chains reuse one name for every step (Call
//! of Earth), so a shared name only ever makes a prerequisite list OR, the safer reading, and never
//! makes a different target agree.

use super::inputs::family_of;
use crate::model::{QuestCatalog, QuestId};
use rustc_hash::FxHashMap;

/// Disjoint groups of quests, each named by its smallest quest. A quest in no group is its own.
#[derive(Default)]
struct Groups {
    /// Quest -> a smaller quest of its group; the smallest quest has no entry.
    parent: FxHashMap<QuestId, QuestId>,
}

impl Groups {
    fn root(&self, mut quest_id: QuestId) -> QuestId {
        while let Some(&parent) = self.parent.get(&quest_id) {
            quest_id = parent;
        }
        quest_id
    }

    fn join(&mut self, a: QuestId, b: QuestId) {
        let (a, b) = (self.root(a), self.root(b));
        if a != b {
            self.parent.insert(a.max(b), a.min(b));
        }
    }
}

/// Which quests are copies of one quest, from every candidates file's `copies`. Copies of a copy
/// are copies too.
#[derive(Default)]
pub struct Copies(Groups);

impl Copies {
    pub fn new(pairs: impl IntoIterator<Item = (QuestId, QuestId)>) -> Copies {
        let mut groups = Groups::default();
        for (a, b) in pairs {
            groups.join(a, b);
        }
        Copies(groups)
    }

    /// Whether two different quests are copies of one quest.
    pub fn are_copies(&self, a: QuestId, b: QuestId) -> bool {
        a != b && self.0.root(a) == self.0.root(b)
    }
}

/// What resolution reads as one prerequisite: a quest with its copies and its same-name quests.
pub struct Families(Groups);

impl Families {
    pub fn new(catalog: &QuestCatalog, copies: &Copies) -> Families {
        let mut groups = Groups::default();
        let mut first_of_name: FxHashMap<String, QuestId> = FxHashMap::default();
        for &quest_id in catalog.quests.keys() {
            let first = *first_of_name.entry(family_of(catalog, quest_id)).or_insert(quest_id);
            groups.join(first, quest_id);
        }
        for &quest_id in copies.0.parent.keys() {
            groups.join(quest_id, copies.0.root(quest_id));
        }
        Families(groups)
    }

    /// The family, named by its smallest quest.
    pub fn of(&self, quest_id: QuestId) -> QuestId {
        self.0.root(quest_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CatalogQuest;
    use crate::test_support::{catalog, catalog_quest};

    fn named(id: QuestId, name: &str) -> CatalogQuest {
        CatalogQuest {
            name: Some(name.into()),
            ..catalog_quest(id)
        }
    }

    /// The three blessings of 98362's case: copies with two different names. Call of Earth's first
    /// and second steps share their name, and are no copies of each other.
    fn quests() -> QuestCatalog {
        catalog([
            named(98731, "Blessings of the Great Cat Spirit"),
            named(98738, "Blessings of the Great Windborne Cat Spirit"),
            named(98739, "Blessings of the Great Cat Spirit"),
            named(1516, "Call of Earth"),
            named(1517, "Call of Earth"),
            named(7, "Other"),
        ])
    }

    #[test]
    fn co_flagged_quests_are_copies_and_so_are_copies_of_copies_but_a_shared_name_is_not_enough() {
        // 1519 and 1520 are the next race's copies of Call of Earth's first and second steps.
        let copies = Copies::new([(98738, 98731), (98739, 98738), (1519, 1516), (1517, 1520)]);

        assert!(copies.are_copies(98731, 98738) && copies.are_copies(98738, 98731));
        assert!(copies.are_copies(98731, 98739), "a copy of a copy");
        assert!(copies.are_copies(1516, 1519) && copies.are_copies(1517, 1520));
        assert!(!copies.are_copies(1516, 1517), "two steps of one name, each with copies of its own");
        assert!(!copies.are_copies(98731, 98731), "a quest is not its own copy");
        assert!(!copies.are_copies(98731, 7));
    }

    #[test]
    fn families_join_copies_whatever_their_names_and_quests_of_one_name() {
        let copies = Copies::new([(98738, 98731)]);
        let families = Families::new(&quests(), &copies);

        assert_eq!(families.of(98738), families.of(98731), "copies with different names");
        assert_eq!(families.of(98739), families.of(98731), "same name as a copy");
        assert_eq!(families.of(1516), families.of(1517), "same name");
        assert_ne!(families.of(1516), families.of(98731));
        assert_eq!((families.of(7), families.of(404)), (7, 404), "alone, or unknown to the catalog");
    }
}
