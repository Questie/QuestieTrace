//! Per-quest views of the resolution: every edge as seen from each quest it writes to (a
//! breadcrumb is breadcrumbForQuestId on one side and breadcrumbs on the other), with its status
//! against the quest's reference data. relations.json and the review both render these.

use super::copies::Copies;
use super::crossval::{Contribution, ScoredEdge};
use super::edges::{Claim, Domain, EdgeKey, EdgeKind, QuestDomains, Reference, Truth};
use super::resolve::{Outcome, Resolution};
use crate::model::{QuestCatalog, QuestId, RelationField, RelationSet};
use crate::race_masks::Audiences;
use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;

/// Against the quest's reference relations (authored for Forever-new quests, inherited for
/// Classic):
/// - agree: the reference has this target in this field, or a copy of it that works the same in
///   game ([`stands_in_for`]).
/// - new: the reference has nothing in this field (prerequisites: in either list; always the case
///   without reference data).
/// - conflict: the reference has other targets in this field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Agree,
    New,
    Conflict,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Agree => "agree",
            Status::New => "new",
            Status::Conflict => "conflict",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EdgeView<'s> {
    pub key: EdgeKey,
    pub field: RelationField,
    pub target: QuestId,
    pub probability: f64,
    pub held_out: bool,
    pub outcome: Outcome,
    pub because: Option<EdgeKey>,
    /// Only for edges written to the RelationSet.
    pub status: Option<Status>,
    /// When the edge agrees through a copy: the reference's target it is a copy of.
    pub copy_of: Option<QuestId>,
    pub claims: &'s [Claim<'s>],
    pub contributions: &'s [Contribution<'s>],
}

impl EdgeView<'_> {
    pub fn kind(&self) -> EdgeKind {
        self.key.kind
    }

    /// Written by the resolution, so in relations.json and the Lua output (applied or commented out).
    pub fn is_written(&self) -> bool {
        self.outcome.is_written()
    }

    /// The most independent characters any agreeing signal saw it in. 0 also when a signal could
    /// not pin its observations to one independent character.
    pub fn characters(&self) -> u32 {
        self.claims.iter().map(|claim| claim.support).max().unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
pub struct QuestView<'s> {
    pub quest_id: QuestId,
    pub name: Option<&'s str>,
    pub domain: Domain,
    /// Which reference data the quest has: authored (Forever-new), inherited (Classic) or none.
    pub reference: Reference,
    pub relations: &'s RelationSet,
    /// Most probable first.
    pub edges: Vec<EdgeView<'s>>,
    /// Reference edges the resolution did not write.
    pub reference_only: Vec<(RelationField, QuestId)>,
    /// How the prerequisites were read as OR or AND.
    pub note: Option<&'s str>,
}

impl QuestView<'_> {
    /// The quest's resolved values in one field.
    pub fn relation(&self, field: RelationField) -> &[QuestId] {
        self.relations.get(&field).map_or(&[][..], Vec::as_slice)
    }
}

static NO_RELATIONS: RelationSet = RelationSet::new();

const PREREQUISITE_FIELDS: [RelationField; 2] = [RelationField::PreQuestSingle, RelationField::PreQuestGroup];

/// The two prerequisite fields are one slot (Questie ignores preQuestGroup when preQuestSingle is
/// set); every other field is its own.
fn slot(field: RelationField) -> &'static [RelationField] {
    match field {
        RelationField::PreQuestSingle | RelationField::PreQuestGroup => &PREREQUISITE_FIELDS,
        RelationField::ExclusiveTo => &[RelationField::ExclusiveTo],
        RelationField::NextQuestInChain => &[RelationField::NextQuestInChain],
        RelationField::ParentQuest => &[RelationField::ParentQuest],
        RelationField::BreadcrumbForQuestId => &[RelationField::BreadcrumbForQuestId],
        RelationField::Breadcrumbs => &[RelationField::Breadcrumbs],
        RelationField::AvailableUntilCompleted => &[RelationField::AvailableUntilCompleted],
        RelationField::AvailableStartingWith => &[RelationField::AvailableStartingWith],
        RelationField::DisabledByQuest => &[RelationField::DisabledByQuest],
    }
}

/// (quest, field, target) for every quest the edge writes to.
fn perspectives(key: EdgeKey, relations: &std::collections::BTreeMap<QuestId, RelationSet>) -> Vec<(QuestId, RelationField, QuestId)> {
    let EdgeKey { kind, quest, target } = key;
    match kind {
        EdgeKind::Prerequisite => {
            let is_group = relations
                .get(&quest)
                .and_then(|set| set.get(&RelationField::PreQuestGroup))
                .is_some_and(|group| group.contains(&target));
            let field = if is_group {
                RelationField::PreQuestGroup
            } else {
                RelationField::PreQuestSingle
            };
            vec![(quest, field, target)]
        }
        EdgeKind::Breadcrumb => vec![
            (quest, RelationField::BreadcrumbForQuestId, target),
            (target, RelationField::Breadcrumbs, quest),
        ],
        EdgeKind::Exclusive => vec![(quest, RelationField::ExclusiveTo, target), (target, RelationField::ExclusiveTo, quest)],
        _ => vec![(quest, kind.quest_field().expect("a one-sided kind names its field"), target)],
    }
}

/// What decides whether a written copy stands in for the reference's target.
struct CopyRules<'s> {
    copies: &'s Copies,
    audiences: &'s Audiences<'s>,
}

/// Whether `quest`'s `field` set to `written` works in game as it would set to `reference`, a copy
/// of it (see [`Copies`]: the server completes the two together). Prerequisites only ask whether a
/// quest is completed, so a copy always does. Questie hides a quest while an exclusiveTo target is
/// in the log too, which a copy is not: there it only does when no one who can take `quest` can take
/// `written` (Forever's faction and race copies). Every other field is compared exactly.
fn stands_in_for(rules: &CopyRules, quest: QuestId, field: RelationField, written: QuestId, reference: QuestId) -> bool {
    rules.copies.are_copies(written, reference)
        && match field {
            RelationField::PreQuestSingle | RelationField::PreQuestGroup => true,
            RelationField::ExclusiveTo => rules.audiences.are_disjoint(quest, written),
            _ => false,
        }
}

/// The status, and for an agreement through a copy, the reference's target it is a copy of.
fn status_of(quest: QuestId, field: RelationField, target: QuestId, reference: Option<&RelationSet>, rules: &CopyRules) -> (Status, Option<QuestId>) {
    let values = |name: &RelationField| reference.and_then(|set| set.get(name)).map_or(&[][..], Vec::as_slice);
    // The same target under the other prerequisite list kind is a conflict, not agreement.
    if slot(field).iter().all(|name| values(name).is_empty()) {
        (Status::New, None)
    } else if values(&field).contains(&target) {
        (Status::Agree, None)
    } else if let Some(&copy_of) = values(&field).iter().find(|&&value| stands_in_for(rules, quest, field, target, value)) {
        (Status::Agree, Some(copy_of))
    } else {
        (Status::Conflict, None)
    }
}

/// An edge as the views see it: a scored edge, or a chain the resolution derived.
struct Shown<'s> {
    key: EdgeKey,
    probability: f64,
    held_out: bool,
    claims: &'s [Claim<'s>],
    contributions: &'s [Contribution<'s>],
}

pub struct ViewSources<'s> {
    pub scored: &'s [ScoredEdge<'s>],
    pub resolution: &'s Resolution,
    pub truth: &'s Truth<'s>,
    pub domains: &'s QuestDomains,
    pub catalog: &'s QuestCatalog,
    pub copies: &'s Copies,
}

/// One view per quest an edge at or above `min_shown` (or a written one) touches, and per authored
/// quest; in the order they are first touched.
pub fn build_quest_views<'s>(sources: &ViewSources<'s>, min_shown: f64) -> IndexMap<QuestId, QuestView<'s>> {
    let ViewSources {
        scored,
        resolution,
        truth,
        domains,
        catalog,
        copies,
    } = *sources;
    let audiences = Audiences::new(catalog);
    let rules = CopyRules { copies, audiences: &audiences };
    let mut views: IndexMap<QuestId, QuestView<'s>> = IndexMap::new();
    let view_of = |views: &mut IndexMap<QuestId, QuestView<'s>>, quest_id: QuestId| -> usize {
        let entry = views.entry(quest_id);
        let index = entry.index();
        entry.or_insert_with(|| QuestView {
            quest_id,
            name: catalog.quest(quest_id).and_then(|quest| quest.name.as_deref()),
            domain: domains.domain_of_quest(quest_id),
            reference: domains.reference_of(quest_id),
            relations: resolution.relations.get(&quest_id).unwrap_or(&NO_RELATIONS),
            edges: Vec::new(),
            reference_only: Vec::new(),
            note: resolution.notes.get(&quest_id).map(String::as_str),
        });
        index
    };

    let shown = scored
        .iter()
        .map(|edge| Shown {
            key: edge.key(),
            probability: edge.probability,
            held_out: edge.held_out,
            claims: &edge.edge.claims,
            contributions: &edge.contributions,
        })
        .chain(resolution.derived.iter().map(|edge| Shown {
            key: edge.key,
            probability: edge.probability,
            held_out: false,
            claims: &[],
            contributions: &[],
        }));
    let probability_of: FxHashMap<EdgeKey, f64> = scored.iter().map(|edge| (edge.key(), edge.probability)).collect();
    for edge in shown {
        let Some(decision) = resolution.decisions.get(&edge.key) else { continue };
        let written = decision.outcome.is_written();
        // An undecided tie is shown whatever its probability: the quest's note names it.
        if !written && decision.outcome != Outcome::Undecided && edge.probability < min_shown {
            continue;
        }
        // A chain implied by a breadcrumb is as certain as the breadcrumb, whatever its own evidence says.
        let probability = match (decision.outcome, decision.because) {
            (Outcome::Derived, Some(because)) => edge.probability.max(probability_of.get(&because).copied().unwrap_or(0.0)),
            _ => edge.probability,
        };
        for (quest_id, field, target) in perspectives(edge.key, &resolution.relations) {
            let index = view_of(&mut views, quest_id);
            let (status, copy_of) = match written.then(|| status_of(quest_id, field, target, truth.get(&quest_id).copied(), &rules)) {
                Some((status, copy_of)) => (Some(status), copy_of),
                None => (None, None),
            };
            views[index].edges.push(EdgeView {
                key: edge.key,
                field,
                target,
                probability,
                held_out: edge.held_out,
                outcome: decision.outcome,
                because: decision.because,
                status,
                copy_of,
                claims: edge.claims,
                contributions: edge.contributions,
            });
        }
    }

    // Authored quests the resolution says nothing about still get a view, for the authored-only list.
    for &quest_id in sources.truth.keys().filter(|quest_id| domains.reference_of(**quest_id) == Reference::Authored) {
        view_of(&mut views, quest_id);
    }
    for view in views.values_mut() {
        view.edges.sort_by(|a, b| b.probability.total_cmp(&a.probability));
        let Some(reference) = truth.get(&view.quest_id) else { continue };
        for (&field, targets) in reference.iter() {
            let written: FxHashSet<QuestId> = slot(field).iter().flat_map(|&name| view.relation(name).iter().copied()).collect();
            // A copy written in its place counts where it does for the status.
            let is_written =
                |target: &QuestId| written.contains(target) || written.iter().any(|&other| stands_in_for(&rules, view.quest_id, field, other, *target));
            view.reference_only
                .extend(targets.iter().filter(|target| !is_written(target)).map(|&target| (field, target)));
        }
    }
    views
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combine::edges::{truth_lookup, Edge};
    use crate::combine::resolve::{resolve_relations, ResolvableEdge, ResolveOptions};
    use crate::model::{GroundTruth, GroundTruthTiers};
    use std::collections::BTreeMap;

    fn scored(kind: EdgeKind, quest: QuestId, target: QuestId, probability: f64) -> ScoredEdge<'static> {
        ScoredEdge {
            edge: Edge {
                key: EdgeKey::new(kind, quest, target),
                claims: vec![],
            },
            probability,
            label: None,
            held_out: true,
            contributions: vec![],
        }
    }

    #[test]
    fn a_target_agrees_with_the_reference_target_it_is_a_copy_of_where_copies_work_the_same_in_game() {
        use crate::model::CatalogQuest;
        use crate::test_support::{catalog, catalog_quest};
        use RelationField::{ExclusiveTo, NextQuestInChain, PreQuestGroup, PreQuestSingle};
        const ALLIANCE: u64 = 4_294_967_373;
        const HORDE: u64 = 8_589_934_770;
        // Each quest is authored with one target and gets a copy of it (8 is no copy of 7):
        // - 30, 40: prerequisites, which only ask for completion; 45 gets its copy in the other list.
        // - 50 (Alliance) is exclusive to 51 and gets 52, 51's Horde copy, which no one who can take
        //   50 can hold; 60 gets 62, an Alliance copy that a character could hold while offered 60.
        // - 70 chains into 71 and gets 72: Questie also looks for the next quest in the log.
        let truth = GroundTruth {
            tiers: GroundTruthTiers {
                authored_forever: BTreeMap::from([
                    (30, RelationSet::from([(PreQuestSingle, vec![5])])),
                    (40, RelationSet::from([(PreQuestSingle, vec![7])])),
                    (45, RelationSet::from([(PreQuestGroup, vec![9])])),
                    (50, RelationSet::from([(ExclusiveTo, vec![51])])),
                    (60, RelationSet::from([(ExclusiveTo, vec![61])])),
                    (70, RelationSet::from([(NextQuestInChain, vec![71])])),
                ]),
                inherited_classic: BTreeMap::new(),
            },
            ..GroundTruth::default()
        };
        let scored = vec![
            scored(EdgeKind::Prerequisite, 30, 6, 0.97),
            scored(EdgeKind::Prerequisite, 40, 8, 0.97),
            scored(EdgeKind::Prerequisite, 45, 10, 0.97),
            scored(EdgeKind::Exclusive, 50, 52, 0.97),
            scored(EdgeKind::Exclusive, 60, 62, 0.97),
            scored(EdgeKind::Next, 70, 72, 0.97),
        ];
        let resolvable: Vec<ResolvableEdge> = scored
            .iter()
            .map(|edge| ResolvableEdge {
                key: edge.key(),
                probability: edge.probability,
                claims: &edge.edge.claims,
            })
            .collect();
        let resolution = resolve_relations(
            &resolvable,
            &ResolveOptions {
                min_score: 0.9,
                clique_min_score: 0.5,
                and_min_score: 0.5,
                known_quest: &|_| true,
                family_of: &|quest_id| quest_id,
                are_copies: &|_, _| false,
                trusts_and: &|_, _| false,
                ties: &[],
            },
        );
        let masked = |id: QuestId, races: u64| CatalogQuest {
            required_races: Some(races),
            ..catalog_quest(id)
        };
        let catalog = catalog([
            masked(50, ALLIANCE),
            masked(51, ALLIANCE),
            masked(52, HORDE),
            masked(60, ALLIANCE),
            masked(61, ALLIANCE),
            masked(62, ALLIANCE),
        ]);
        let (truth_lookup, domains) = (truth_lookup(&truth), QuestDomains::new(&truth));
        let copies = Copies::new([(5, 6), (9, 10), (51, 52), (61, 62), (71, 72)]);
        let views = build_quest_views(
            &ViewSources {
                scored: &scored,
                resolution: &resolution,
                truth: &truth_lookup,
                domains: &domains,
                catalog: &catalog,
                copies: &copies,
            },
            0.5,
        );

        let status = |quest_id: QuestId| -> Vec<_> { views[&quest_id].edges.iter().map(|edge| (edge.target, edge.status, edge.copy_of)).collect() };
        assert_eq!(status(30), [(6, Some(Status::Agree), Some(5))]);
        assert_eq!(status(40), [(8, Some(Status::Conflict), None)]);
        assert_eq!(
            status(45),
            [(10, Some(Status::Conflict), None)],
            "the other prerequisite list, as for the same target"
        );
        assert_eq!(status(50), [(52, Some(Status::Agree), Some(51))]);
        assert_eq!(status(52), [(50, Some(Status::New), None)], "52 has no reference data");
        assert_eq!(status(60), [(62, Some(Status::Conflict), None)]);
        assert_eq!(status(70), [(72, Some(Status::Conflict), None)]);
        // An authored target is not missing from the output where a copy stands in for it.
        for quest_id in [30, 45, 50] {
            assert!(views[&quest_id].reference_only.is_empty(), "{quest_id}");
        }
        assert_eq!(views[&40].reference_only, [(PreQuestSingle, 7)]);
        assert_eq!(views[&60].reference_only, [(ExclusiveTo, 61)]);
        assert_eq!(views[&70].reference_only, [(NextQuestInChain, 71)]);
    }

    #[test]
    fn views_each_side_of_an_edge_with_its_status_against_the_reference() {
        use RelationField::{BreadcrumbForQuestId, Breadcrumbs, NextQuestInChain, PreQuestGroup, PreQuestSingle};
        // Quest 1 is a breadcrumb for 2, as its reference says, which turns 1's weakly claimed chain
        // to 2 into a derived one. Quest 10's prerequisite 3 is written as an OR list where the
        // reference has an AND list. Quest 20 is authored and has no evidence at all.
        let truth = GroundTruth {
            tiers: GroundTruthTiers {
                authored_forever: BTreeMap::from([
                    (1, RelationSet::from([(BreadcrumbForQuestId, vec![2])])),
                    (10, RelationSet::from([(PreQuestGroup, vec![3])])),
                    (20, RelationSet::from([(NextQuestInChain, vec![21])])),
                ]),
                inherited_classic: BTreeMap::new(),
            },
            ..GroundTruth::default()
        };
        let scored = vec![
            scored(EdgeKind::Breadcrumb, 1, 2, 0.95),
            scored(EdgeKind::Next, 1, 2, 0.3),
            scored(EdgeKind::Prerequisite, 10, 3, 0.97),
            scored(EdgeKind::Prerequisite, 10, 4, 0.6),
            scored(EdgeKind::Prerequisite, 10, 5, 0.4),
        ];
        let resolvable: Vec<ResolvableEdge> = scored
            .iter()
            .map(|edge| ResolvableEdge {
                key: edge.key(),
                probability: edge.probability,
                claims: &edge.edge.claims,
            })
            .collect();
        let resolution = resolve_relations(
            &resolvable,
            &ResolveOptions {
                min_score: 0.9,
                clique_min_score: 0.5,
                and_min_score: 0.5,
                known_quest: &|_| true,
                family_of: &|quest_id| quest_id,
                are_copies: &|_, _| false,
                trusts_and: &|_, _| false,
                ties: &[],
            },
        );
        let (truth_lookup, domains) = (truth_lookup(&truth), QuestDomains::new(&truth));
        let catalog = QuestCatalog::default();
        let copies = Copies::default();
        let sources = ViewSources {
            scored: &scored,
            resolution: &resolution,
            truth: &truth_lookup,
            domains: &domains,
            catalog: &catalog,
            copies: &copies,
        };

        let views = build_quest_views(&sources, 0.5);

        let edges = |quest_id: QuestId| -> Vec<_> {
            views[&quest_id]
                .edges
                .iter()
                .map(|edge| (edge.field, edge.target, edge.probability, edge.outcome, edge.status))
                .collect()
        };
        // A derived chain is as probable as its breadcrumb; ties keep the scored order.
        assert_eq!(
            edges(1),
            [
                (BreadcrumbForQuestId, 2, 0.95, Outcome::Accepted, Some(Status::Agree)),
                (NextQuestInChain, 2, 0.95, Outcome::Derived, Some(Status::New)),
            ]
        );
        assert_eq!(edges(2), [(Breadcrumbs, 1, 0.95, Outcome::Accepted, Some(Status::New))]);
        // The other prerequisite list kind is a conflict, not agreement; edges below 0.5 are left out.
        assert_eq!(
            edges(10),
            [
                (PreQuestSingle, 3, 0.97, Outcome::Accepted, Some(Status::Conflict)),
                (PreQuestSingle, 4, 0.6, Outcome::BelowThreshold, None),
            ]
        );
        // Prerequisites are one slot, so the AND reference counts as written; 20's chain was never claimed.
        assert!(views[&10].reference_only.is_empty());
        assert_eq!(views[&20].reference_only, [(NextQuestInChain, 21)]);
        // Views come in the order they are first touched: edges, then authored quests without any.
        assert_eq!(views.keys().copied().collect::<Vec<_>>(), [1, 2, 10, 20]);
    }
}
