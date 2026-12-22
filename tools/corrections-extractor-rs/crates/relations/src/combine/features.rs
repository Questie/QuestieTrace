//! Feature vectors for one edge kind's model. Each source (signal + field) that ever claims this
//! kind gets a column for "claimed", plus its score and support as centered log terms when they
//! vary, plus its contradiction rate when it reports any (a rate, not a count: busy chains collect
//! contradictions too, and a raw count learned a positive weight). Each signal also gets a
//! "silent" column: it could have claimed the edge ([`SignalCoverage::covers`]) and still did not,
//! which is the explicit counter-evidence the model can learn to penalize.

use super::edges::{Claim, Edge, EdgeKey, Source};
use super::logistic::logit;
use crate::model::{CandidateFile, QuestId};
use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;

/// What one signal had enough data to judge.
#[derive(Default)]
pub struct SignalCoverage {
    /// CandidateFile::covered_quest_ids.
    pub quests: FxHashSet<QuestId>,
    /// CandidateFile::covered_pairs: the pairs of quests it could claim an exclusive pair or a
    /// breadcrumb between, lower id first; None for any two of `quests`.
    pub pairs: Option<FxHashSet<(QuestId, QuestId)>>,
}

impl SignalCoverage {
    pub fn of(file: &CandidateFile) -> SignalCoverage {
        SignalCoverage {
            quests: file.covered_quest_ids.iter().copied().collect(),
            pairs: file
                .covered_pairs
                .as_ref()
                .map(|pairs| pairs.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect()),
        }
    }

    /// Whether the signal could have claimed the edge: it judged every quest the edge writes, and
    /// for an edge between two quests (exclusive pairs, breadcrumbs) that pair. A signal that
    /// covers each of two quests can still never see them together: absence only sees an exclusion
    /// in a giver's list that lacks one quest while the other is held, so its silence on two
    /// quests from opposite ends of the world says nothing.
    pub fn covers(&self, key: EdgeKey) -> bool {
        let pair = (key.quest.min(key.target), key.quest.max(key.target));
        key.quests().all(|quest_id| self.quests.contains(&quest_id))
            && (!key.kind.is_two_sided() || self.pairs.as_ref().is_none_or(|pairs| pairs.contains(&pair)))
    }
}

/// Per trace signal, what it had enough data to judge.
pub type Coverage<'a> = FxHashMap<&'a str, SignalCoverage>;

#[derive(Clone, Debug)]
pub struct FeatureColumn<'a> {
    pub name: String,
    /// Signal the column belongs to, for grouping explanations.
    pub signal: &'a str,
}

/// One column of a source's claim.
enum Feature {
    Claimed,
    /// The claim's score logit, minus the source's mean.
    Score {
        center: f64,
    },
    /// log(1 + support), minus the source's mean.
    Support {
        center: f64,
    },
    /// contradict / (support + contradict).
    Contradict,
}

impl Feature {
    fn of(&self, claim: &Claim) -> f64 {
        match *self {
            Feature::Claimed => 1.0,
            Feature::Score { center } => score_logit(claim.score) - center,
            Feature::Support { center } => f64::from(claim.support).ln_1p() - center,
            Feature::Contradict => f64::from(claim.contradict) / f64::from((claim.support + claim.contradict).max(1)),
        }
    }
}

pub struct FeatureSpace<'a, 'c> {
    pub columns: Vec<FeatureColumn<'a>>,
    per_source: Vec<(Source<'a>, Vec<Feature>)>,
    silent_signals: Vec<&'a str>,
    coverage: &'c Coverage<'a>,
}

/// Scores of exactly 0 or 1 would make infinite log-odds.
fn score_logit(score: f64) -> f64 {
    logit(score.clamp(0.005, 0.995))
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

fn varies(values: &[f64]) -> bool {
    values.iter().any(|&value| value != values[0])
}

impl<'a, 'c> FeatureSpace<'a, 'c> {
    /// Built from every edge of the kind (labels are never looked at), so folds share one column
    /// layout. `scores: false` leaves out the score columns: signals calibrated those on the
    /// ground truth.
    pub fn new(edges: &[&Edge<'a>], coverage: &'c Coverage<'a>, scores: bool) -> FeatureSpace<'a, 'c> {
        let mut claims_by_source: IndexMap<Source<'a>, Vec<&Claim<'a>>> = IndexMap::new();
        for claim in edges.iter().flat_map(|edge| &edge.claims) {
            claims_by_source.entry(claim.source).or_default().push(claim);
        }
        // Sources sort by their name, `<signal>/<field>`.
        claims_by_source.sort_by_cached_key(|source, _| source.to_string());

        let mut columns = Vec::new();
        let mut per_source = Vec::new();
        for (source, claims) in &claims_by_source {
            let signal = source.signal;
            let column = |suffix: &str| FeatureColumn {
                name: format!("{source} {suffix}"),
                signal,
            };
            let mut features = vec![Feature::Claimed];
            columns.push(column("claimed"));
            let logits: Vec<f64> = claims.iter().map(|claim| score_logit(claim.score)).collect();
            if scores && varies(&logits) {
                features.push(Feature::Score { center: mean(&logits) });
                columns.push(column("score"));
            }
            let supports: Vec<f64> = claims.iter().map(|claim| f64::from(claim.support).ln_1p()).collect();
            if varies(&supports) {
                features.push(Feature::Support { center: mean(&supports) });
                columns.push(column("support"));
            }
            if claims.iter().any(|claim| claim.contradict > 0) {
                features.push(Feature::Contradict);
                columns.push(column("contradict"));
            }
            per_source.push((*source, features));
        }

        let silent_signals: BTreeSet<&'a str> = claims_by_source
            .keys()
            .map(|source| source.signal)
            .filter(|signal| coverage.contains_key(signal))
            .collect();
        for &signal in &silent_signals {
            columns.push(FeatureColumn {
                name: format!("{signal} silent"),
                signal,
            });
        }

        FeatureSpace {
            columns,
            per_source,
            silent_signals: silent_signals.into_iter().collect(),
            coverage,
        }
    }

    pub fn vector(&self, edge: &Edge) -> Vec<f64> {
        let mut x = Vec::with_capacity(self.columns.len());
        for (source, features) in &self.per_source {
            let claim = edge.claims.iter().find(|claim| claim.source == *source);
            x.extend(features.iter().map(|feature| claim.map_or(0.0, |claim| feature.of(claim))));
        }
        for signal in &self.silent_signals {
            let silent = !edge.claims.iter().any(|claim| claim.signal() == *signal) && self.coverage[signal].covers(edge.key);
            x.push(if silent { 1.0 } else { 0.0 });
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combine::edges::{EdgeKey, EdgeKind};
    use crate::model::RelationField;

    fn claim(signal: &'static str, score: f64, support: u32, contradict: u32) -> Claim<'static> {
        Claim {
            source: Source {
                signal,
                field: RelationField::PreQuestSingle,
            },
            field: RelationField::PreQuestSingle,
            score,
            support,
            contradict,
            evidence: &[],
        }
    }

    fn edge(kind: EdgeKind, quest: QuestId, target: QuestId, claims: Vec<Claim<'static>>) -> Edge<'static> {
        Edge {
            key: EdgeKey::new(kind, quest, target),
            claims,
        }
    }

    fn coverage(entries: &[(&'static str, &[QuestId])]) -> Coverage<'static> {
        entries
            .iter()
            .map(|&(signal, quests)| {
                let coverage = SignalCoverage {
                    quests: quests.iter().copied().collect(),
                    pairs: None,
                };
                (signal, coverage)
            })
            .collect()
    }

    fn value(space: &FeatureSpace, edge: &Edge, column: &str) -> f64 {
        space.vector(edge)[space
            .columns
            .iter()
            .position(|c| c.name == column)
            .unwrap_or_else(|| panic!("no column {column}"))]
    }

    #[test]
    fn adds_score_and_contradiction_columns_only_where_a_source_varies_and_marks_silent_covering_signals() {
        let edges = [
            edge(EdgeKind::Prerequisite, 1, 5, vec![claim("a", 0.9, 4, 1)]),
            edge(EdgeKind::Prerequisite, 2, 6, vec![claim("a", 0.6, 4, 0), claim("b", 0.8, 4, 0)]),
            edge(EdgeKind::Prerequisite, 3, 7, vec![claim("b", 0.8, 4, 0)]),
        ];
        let edge_refs: Vec<&Edge> = edges.iter().collect();
        // a covers quest 1 only; b covers 1 and 2. Nobody covers 3.
        let coverage = coverage(&[("a", &[1]), ("b", &[1, 2])]);
        let space = FeatureSpace::new(&edge_refs, &coverage, true);

        let names: Vec<&str> = space.columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "a/preQuestSingle claimed",
                "a/preQuestSingle score",
                "a/preQuestSingle contradict",
                "b/preQuestSingle claimed",
                "a silent",
                "b silent"
            ]
        );
        assert_eq!(value(&space, &edges[0], "a/preQuestSingle contradict"), 0.2);
        assert_eq!(value(&space, &edges[0], "a silent"), 0.0);
        assert_eq!(value(&space, &edges[0], "b silent"), 1.0);
        assert_eq!(value(&space, &edges[2], "a silent"), 0.0);
        assert_eq!(value(&space, &edges[2], "b silent"), 0.0);
        assert_eq!(value(&space, &edges[2], "b/preQuestSingle claimed"), 1.0);
        let label_free = FeatureSpace::new(&edge_refs, &coverage, false);
        assert!(label_free.columns.iter().all(|column| column.name != "a/preQuestSingle score"));
    }

    #[test]
    fn counts_a_two_sided_edge_as_covered_only_when_the_signal_covered_both_quests() {
        let pairs = [
            edge(EdgeKind::Exclusive, 1, 2, vec![claim("a", 0.9, 4, 0)]),
            edge(EdgeKind::Exclusive, 1, 3, vec![claim("a", 0.9, 4, 0)]),
            edge(EdgeKind::Exclusive, 1, 4, vec![claim("b", 0.9, 4, 0)]),
        ];
        let pair_refs: Vec<&Edge> = pairs.iter().collect();
        let coverage = coverage(&[("a", &[1, 2, 3]), ("b", &[1, 2])]);
        let space = FeatureSpace::new(&pair_refs, &coverage, true);

        assert_eq!(value(&space, &pairs[0], "b silent"), 1.0);
        assert_eq!(value(&space, &pairs[1], "b silent"), 0.0);
        assert_eq!(value(&space, &pairs[2], "a silent"), 0.0);
    }

    /// 94493 and 1171, a Forever quest and a Dustwallow one: cooccurrence claims them exclusive.
    /// absence covers each, but could never claim them; it could 94493 and 94484, and the breadcrumb
    /// 94493 -> 94400 (a key from the higher id to the lower).
    #[test]
    fn counts_silence_on_a_pair_only_where_the_signal_could_have_claimed_that_pair() {
        let pairs = [
            edge(EdgeKind::Exclusive, 1171, 94493, vec![claim("cooccurrence", 0.1, 3430, 0)]),
            edge(EdgeKind::Exclusive, 94484, 94493, vec![claim("cooccurrence", 0.97, 40, 0)]),
            edge(EdgeKind::Exclusive, 94484, 94490, vec![claim("absence", 0.9, 12, 0)]),
        ];
        let pair_refs: Vec<&Edge> = pairs.iter().collect();
        let quests: &[QuestId] = &[1171, 94484, 94490, 94493];
        let mut coverage = coverage(&[("absence", quests), ("cooccurrence", quests)]);
        coverage.get_mut("absence").unwrap().pairs = Some(FxHashSet::from_iter([(94484, 94490), (94484, 94493)]));
        let space = FeatureSpace::new(&pair_refs, &coverage, true);

        assert_eq!(value(&space, &pairs[0], "absence silent"), 0.0, "absence could not see 94493 and 1171 together");
        assert_eq!(value(&space, &pairs[1], "absence silent"), 1.0);
        assert_eq!(
            value(&space, &pairs[2], "cooccurrence silent"),
            1.0,
            "a signal that lists no pairs covers any two of its quests"
        );

        let breadcrumbs = [
            edge(EdgeKind::Breadcrumb, 94493, 94400, vec![claim("breadcrumbs", 0.9, 12, 0)]),
            edge(EdgeKind::Breadcrumb, 94493, 1171, vec![claim("absence", 0.4, 3, 0)]),
        ];
        let breadcrumb_refs: Vec<&Edge> = breadcrumbs.iter().collect();
        let absence = coverage.get_mut("absence").unwrap();
        absence.quests.insert(94400);
        absence.pairs.as_mut().unwrap().insert((94400, 94493));
        let breadcrumbs_coverage = SignalCoverage {
            quests: FxHashSet::from_iter([94400, 94493, 1171]),
            pairs: None,
        };
        coverage.insert("breadcrumbs", breadcrumbs_coverage);
        let space = FeatureSpace::new(&breadcrumb_refs, &coverage, true);
        assert_eq!(value(&space, &breadcrumbs[0], "absence silent"), 1.0, "the pair is listed lower id first");
        assert_eq!(value(&space, &breadcrumbs[1], "breadcrumbs silent"), 1.0);

        // A prerequisite is judged on its quest alone, whatever pairs the signal lists.
        let prerequisite = [
            edge(EdgeKind::Prerequisite, 94493, 1171, vec![claim("cooccurrence", 0.5, 40, 0)]),
            edge(EdgeKind::Prerequisite, 94490, 94484, vec![claim("absence", 0.33, 40, 0)]),
        ];
        let prerequisite_refs: Vec<&Edge> = prerequisite.iter().collect();
        let space = FeatureSpace::new(&prerequisite_refs, &coverage, true);
        assert_eq!(value(&space, &prerequisite[0], "absence silent"), 1.0);
    }
}
