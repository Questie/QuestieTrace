//! Faction/race/class variants: same-name copies of a quest that no single character can both
//! take. Forever-new prerequisite lists with several entries are almost always these ("the
//! Alliance or the Horde copy"), so they are how an OR prerequisite is recognised. Who can take a
//! quest is its audience ([`Audiences`]).

use crate::model::{QuestCatalog, QuestId};
use crate::race_masks::Audiences;
use rustc_hash::{FxHashMap, FxHashSet};

pub struct VariantIndex<'a> {
    catalog: &'a QuestCatalog,
    /// Quest ids per non-empty name, ascending.
    by_name: FxHashMap<&'a str, Vec<QuestId>>,
    audiences: Audiences<'a>,
    /// Quests with at least one variant.
    with_variants: FxHashSet<QuestId>,
}

impl<'a> VariantIndex<'a> {
    pub fn new(catalog: &'a QuestCatalog) -> Self {
        let quests = || catalog.quests.values();
        let mut by_name: FxHashMap<&str, Vec<QuestId>> = FxHashMap::default();
        for quest in quests() {
            if let Some(name) = quest.name.as_deref().filter(|name| !name.is_empty()) {
                by_name.entry(name).or_default().push(quest.id);
            }
        }
        let mut index = VariantIndex {
            catalog,
            by_name,
            audiences: Audiences::new(catalog),
            with_variants: FxHashSet::default(),
        };
        index.with_variants = quests().map(|quest| quest.id).filter(|&id| !index.variants_of(id).is_empty()).collect();
        index
    }

    pub fn has_variants(&self, quest_id: QuestId) -> bool {
        self.with_variants.contains(&quest_id)
    }

    /// The quest's name, when it has a non-empty one.
    pub fn name_of(&self, quest_id: QuestId) -> Option<&'a str> {
        self.catalog.quest(quest_id)?.name.as_deref().filter(|name| !name.is_empty())
    }

    /// True when no character can take both quests (disjoint races or disjoint classes).
    pub fn exclusive_audiences(&self, a: QuestId, b: QuestId) -> bool {
        self.audiences.are_disjoint(a, b)
    }

    /// Same-name quests whose audience does not overlap `quest_id`'s, ascending.
    pub fn variants_of(&self, quest_id: QuestId) -> Vec<QuestId> {
        let Some(name) = self.name_of(quest_id) else {
            return Vec::new();
        };
        self.by_name[name]
            .iter()
            .copied()
            .filter(|&other| other != quest_id && self.exclusive_audiences(quest_id, other))
            .collect()
    }

    /// True when some race allowed to take `quest_id` is allowed by none of `prerequisites`
    /// (class gaps are ignored: class quests rarely have class-specific prerequisites for other
    /// classes). Then a preQuestSingle of exactly these quests would hide `quest_id` from that race.
    pub fn leaves_races_uncovered(&self, quest_id: QuestId, prerequisites: &[QuestId]) -> bool {
        let covered = prerequisites
            .iter()
            .fold(0, |races, &prerequisite| races | self.audiences.races_of(prerequisite));
        self.audiences.races_of(quest_id) & !covered != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CatalogQuest;
    use crate::test_support::{catalog, catalog_quest};

    #[test]
    fn an_unrestricted_quest_is_open_to_the_races_some_quest_allows_not_every_known_race() {
        // No quest here allows a Horde race, so the unrestricted quest's audience is the Alliance
        // races, and the Alliance-only quest covers all of it.
        let alliance_only = CatalogQuest {
            name: Some("Report In".into()),
            required_races: Some(4_294_967_373),
            ..catalog_quest(1)
        };
        let catalog = catalog([alliance_only, catalog_quest(2)]);
        let variants = VariantIndex::new(&catalog);
        assert!(!variants.leaves_races_uncovered(2, &[1]));
        assert!(!variants.exclusive_audiences(1, 2));
    }
}
