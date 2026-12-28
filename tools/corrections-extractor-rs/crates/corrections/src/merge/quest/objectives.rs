//! The merge of questKeys.objectives. Port of `extract/merge/quest/objectives.ts`.
//!
//! The objectives each session matched become Questie's positional table. A slot matched by name
//! gets the id matched in the most sessions; a slot matched by its progress keeps every NPC that
//! made it progress often enough, which with several is a kill credit. See [`merge`].

use crate::aggregate::Num;
use crate::js;
use crate::merge::sessions::ContributorId;
use crate::observation::{Observation, SessionId};
use crate::observers::quest::objectives::{
    done_index, merge_words, starts_with_ascii_ci, strip_objective_progress, talk_objective_icon, CreatureIcon, ObjectiveKind, ObjectiveSlot, PREPOSITIONS,
};
use indexmap::{IndexMap, IndexSet};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Questie's positional objectives table. JS shape `{1: creatures, 2: objects, 3: items, 4:
/// [faction, value], 5: kill credits}`, each key only present when its list is non-empty or its
/// pair is known, plus the map icon of the creatures matched by an objective's progress and the
/// NPCs behind each kill credit for review (TS `QuestObjectivesValue`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestObjectivesValue {
    pub creatures: Vec<f64>,
    pub objects: Vec<f64>,
    pub items: Vec<f64>,
    /// The reputation objective: (faction id, standing value).
    pub reputation: Option<(f64, f64)>,
    /// Objectives credited by any of several NPCs (Questie's killCreditObjective).
    pub kill_credits: Vec<KillCredit>,
    /// The map icon of the creatures matched by an objective's progress, in `creatures` order.
    pub creature_icons: Vec<(f64, CreatureIcon)>,
    /// The NPCs each kill credit was built from, for review (killCredit-review.json); not exported.
    pub kill_credit_review: Vec<KillCreditReview>,
}

/// The map icon of an objective: Questie's ICON_TYPE_<name>.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObjectiveIcon {
    Talk,
    Event,
    Interact,
    Slay,
}

impl ObjectiveIcon {
    /// As TS writes it: `"talk"`, `"event"`, `"interact"`, `"slay"`.
    pub fn name(self) -> &'static str {
        match self {
            ObjectiveIcon::Talk => "talk",
            ObjectiveIcon::Event => "event",
            ObjectiveIcon::Interact => "interact",
            ObjectiveIcon::Slay => "slay",
        }
    }
}

impl From<CreatureIcon> for ObjectiveIcon {
    fn from(icon: CreatureIcon) -> ObjectiveIcon {
        match icon {
            CreatureIcon::Talk => ObjectiveIcon::Talk,
            CreatureIcon::Event => ObjectiveIcon::Event,
            CreatureIcon::Interact => ObjectiveIcon::Interact,
        }
    }
}

/// One objective credited by any of several NPCs: Questie's `{{ids}, baseId, nil, icon}`.
#[derive(Clone, Debug, PartialEq)]
pub struct KillCredit {
    /// Ascending.
    pub ids: Vec<f64>,
    /// The NPC most characters progressed the objective with.
    pub base_id: f64,
    pub icon: Option<ObjectiveIcon>,
}

/// The NPCs a kill credit was built from, for review.
#[derive(Clone, Debug, PartialEq)]
pub struct KillCreditReview {
    /// Position of the objective in the quest log.
    pub index: usize,
    /// The objective's text without progress.
    pub text: String,
    pub kept: Vec<ReviewedNpc>,
    pub dropped: Vec<ReviewedNpc>,
}

/// An NPC a progress-matched objective progressed with, and how many contributors saw it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewedNpc {
    pub id: f64,
    pub name: String,
    pub contributors: usize,
}

/// Whether `s` ends with whitespace followed by `word` (`/\s<word>$/i`).
fn ends_with_whitespace_and(s: &str, word: &str) -> bool {
    s.len() > word.len()
        && s.as_bytes()[s.len() - word.len()..].eq_ignore_ascii_case(word.as_bytes())
        && s[..s.len() - word.len()].chars().next_back().is_some_and(js::is_whitespace)
}

/// Kill objectives, which keep Questie's default kill icon: they start with a kill verb ("Kill",
/// "Exterminate", ...) or have a kill word after the first word, last or followed by a preposition
/// ("Enchanted Skyhopper Exterminated", "Shen'dralas wildlife slain with the blade").
fn is_kill_objective(name: &str) -> bool {
    const KILL_VERBS: [&str; 5] = ["kill ", "slay ", "destroy ", "defeat ", "exterminate "];
    const KILL_WORDS: [&str; 5] = ["slain", "killed", "destroyed", "defeated", "exterminated"];
    if KILL_VERBS.iter().any(|prefix| starts_with_ascii_ci(name, prefix)) {
        return true;
    }
    let parts: Vec<&str> = name.split(js::is_whitespace).filter(|part| !part.is_empty()).collect();
    (1..parts.len()).any(|at| {
        KILL_WORDS.iter().any(|word| parts[at].eq_ignore_ascii_case(word))
            && (at == parts.len() - 1 || PREPOSITIONS.contains(&parts[at + 1].to_lowercase().as_str()))
    })
}

/// Objectives that have the player watch something happen, which get the event icon like "Listen
/// to": `/^(watch|observe|witness) /i`.
fn is_watch_objective(name: &str) -> bool {
    ["watch ", "observe ", "witness "].iter().any(|prefix| starts_with_ascii_ci(name, prefix))
}

/// Objectives won by talking someone round, which get the talk icon ("Recruit 5 Ogre Miners" is
/// "Ogre Miners recruited"): `/^(recruit|convince|persuade) |\s(recruited|convinced|persuaded)$/i`.
fn is_persuade_objective(name: &str) -> bool {
    ["recruit ", "convince ", "persuade "].iter().any(|prefix| starts_with_ascii_ci(name, prefix))
        || ["recruited", "convinced", "persuaded"].iter().any(|word| ends_with_whitespace_and(name, word))
}

/// The map icon of a creature matched by an objective's progress (TS merge `progressIcon`):
/// "talk" or "event" for talk objectives and talking someone round, "event" for watching
/// something, none for kills, "interact" for every other action ("Pinto Horse", "Brie found").
fn progress_icon(text: &str) -> Option<CreatureIcon> {
    let name = js::trim(strip_objective_progress(text));
    if is_watch_objective(name) {
        return Some(CreatureIcon::Event);
    }
    if is_persuade_objective(name) {
        return Some(CreatureIcon::Talk);
    }
    talk_objective_icon(name).or_else(|| (!is_kill_objective(name)).then_some(CreatureIcon::Interact))
}

/// Share of the completions of its objective an NPC named only partly after what was done must
/// explain.
const PARTLY_NAMED_MIN_EXPLAINED: f64 = 0.5;

/// The words of an objective text without progress, as `name.split(/\s+/)` gives them (the text
/// is trimmed, so no part is empty).
fn text_parts(text: &str) -> Vec<&str> {
    js::trim(strip_objective_progress(text))
        .split(js::is_whitespace)
        .filter(|part| !part.is_empty())
        .collect()
}

/// TS `namesNpc`: whether the objective names the NPC as what it is done to, not only a place or
/// something near it: "Recruit the Windshapers" names Windshaper Shamans, "Confront Lorthuna" High
/// Priestess Lorthuna, "Find Shaw's Agent in Theramore" no Theramore Guard. The words before the
/// first preposition are what the objective is about, or, in a text naming a thing and what was
/// done to it, the thing.
fn names_npc(text: &str, npc_name: &str) -> bool {
    let parts = text_parts(text);
    let preposition = || (1..parts.len()).find(|&at| PREPOSITIONS.contains(&parts[at].to_lowercase().as_str()));
    let end = done_index(&parts).or_else(preposition).unwrap_or(parts.len());
    let npc_words: HashSet<String> = merge_words(npc_name).into_iter().collect();
    merge_words(&parts[..end].join(" ")).iter().any(|word| npc_words.contains(word))
}

/// TS `sharedWords`: the distinct words of an NPC's name that are in the objective text.
fn shared_words(text: &str, npc_name: &str) -> usize {
    let text_words: HashSet<String> = merge_words(strip_objective_progress(text)).into_iter().collect();
    merge_words(npc_name)
        .into_iter()
        .filter(|word| text_words.contains(word))
        .collect::<HashSet<_>>()
        .len()
}

/// Share of the contributors who completed an objective that its progress matches must account
/// for. Below it, the NPC was only by chance the one targeted (92872: 3 of 234 had a Stromgarde
/// Cavalryman targeted when they threw the pouch), or the objective is an event few happen to have
/// a target for.
const PROGRESS_MIN_EXPLAINED: f64 = 0.2;

/// Contributors a progress-matched objective needs when how many completed it is not known.
const PROGRESS_MIN_CONTRIBUTORS: usize = 5;

/// Contributors with an unambiguous match (no other NPC scored as high) an NPC needs to be part of
/// a kill credit, at least.
const KILL_CREDIT_MIN_UNAMBIGUOUS: usize = 2;

/// Share of the most unambiguously matched NPC's unambiguous contributors an NPC needs to be part
/// of a kill credit: a unit that does not give credit is still matched alone now and then, when
/// the one that does was killed without being targeted (93949: 251314 beside 251727).
const KILL_CREDIT_MIN_UNAMBIGUOUS_SHARE: f64 = 0.1;

/// Share of the most common NPC's contributors an NPC needs to be part of a kill credit, however
/// unambiguously it was matched: units targeted while fighting the real one are not credited
/// (92745: Kobold Diggers 95 and 504 with 20 contributors beside 1236 with 12792).
const KILL_CREDIT_MIN_CONTRIBUTOR_SHARE: f64 = 0.1;

/// Contributors an NPC whose name shares no word with its objective needs: it is only the target
/// at the step, which any unit the player had targeted can be.
const UNSHARED_MIN_CONTRIBUTORS: usize = 10;

/// Share of the contributors whose objective progressed with an NPC sharing no word with it that
/// one such NPC must account for, when how many completed the objective is not known.
const UNSHARED_MIN_SHARE: f64 = 0.25;

/// Share of the contributors who completed an objective an NPC sharing no word with it must
/// account for, when that is known.
const UNSHARED_MIN_EXPLAINED: f64 = 0.5;

/// One NPC an objective slot was matched to, across sessions.
#[derive(Clone)]
struct Candidate {
    /// The name of its first match.
    name: String,
    /// Its first match named it only partly after what the objective did.
    weak: bool,
    /// Matched by its name.
    exact: bool,
    /// Matched by the objective's progress.
    progressed: bool,
    /// Every progress match of it was the target at the step, its name sharing no word with the
    /// objective.
    unshared: bool,
    sessions: HashSet<SessionId>,
    contributors: HashSet<ContributorId>,
    /// The contributors with a progress match where no other NPC scored as high.
    unambiguous: HashSet<ContributorId>,
}

/// Matched ids with their candidates.
type Candidates = Vec<(Num, Candidate)>;

/// Objective index -> matched id -> its candidate, both in the order first seen.
type CandidatesBySlot = IndexMap<usize, IndexMap<Num, Candidate>>;

/// The candidate matched in the most sessions, the lowest id on ties.
fn pick<'c>(candidates: impl IntoIterator<Item = &'c (Num, Candidate)>) -> Num {
    // Ids are finite, so total_cmp orders them like `a - b`.
    candidates
        .into_iter()
        .min_by(|a, b| b.1.sessions.len().cmp(&a.1.sessions.len()).then_with(|| a.0 .0.total_cmp(&b.0 .0)))
        .expect("a slot has a candidate")
        .0
}

/// Most contributors first, the lowest id on ties.
fn by_contributors(a: &(Num, Candidate), b: &(Num, Candidate)) -> Ordering {
    b.1.contributors.len().cmp(&a.1.contributors.len()).then_with(|| a.0 .0.total_cmp(&b.0 .0))
}

/// The creatures an objective progressed with that are what it is about, and those left out.
struct ProgressCandidates {
    /// Most contributors first: several make a kill credit.
    kept: Candidates,
    /// Weak ones explaining too few completions are not listed; ones sharing fewer of the
    /// objective's words than others, and ones only matched where another NPC scored as high, are,
    /// most contributors first.
    dropped: Candidates,
}

/// The creatures of `candidates`, matched by an objective's progress alone, that are what it is
/// about, and those left out. None when those left explain too few completions. `completed` are
/// the contributors who completed the objective, when known. NPCs whose names share no word with
/// the objective are only taken, under a stricter rule, when none of the others is.
fn progress_candidates(candidates: Candidates, text: &str, completed: Option<usize>, most_contributors: usize) -> Option<ProgressCandidates> {
    let (unshared, shared): (Candidates, Candidates) = candidates.into_iter().partition(|(_, candidate)| candidate.unshared);
    shared_progress_candidates(shared, text, completed, most_contributors).or_else(|| unshared_progress_candidates(unshared, completed, most_contributors))
}

/// Ranked by contributors, the candidates with [`KILL_CREDIT_MIN_CONTRIBUTOR_SHARE`] of
/// `most_contributors`, those of the slot's most common NPC however it was matched, that enough
/// contributors matched unambiguously (no other NPC
/// scored as high): [`KILL_CREDIT_MIN_UNAMBIGUOUS`], and [`KILL_CREDIT_MIN_UNAMBIGUOUS_SHARE`] of
/// the most unambiguously matched one's. They alone make a kill credit. Without any, the most
/// common one.
fn split_unambiguous(mut ranked: Candidates, most_contributors: usize) -> (Candidates, Candidates) {
    ranked.sort_by(by_contributors);
    let min_contributors = (most_contributors as f64 * KILL_CREDIT_MIN_CONTRIBUTOR_SHARE).ceil() as usize;
    let (ranked, rare): (Candidates, Candidates) = ranked.into_iter().partition(|(_, candidate)| candidate.contributors.len() >= min_contributors);
    let most = ranked.iter().map(|(_, candidate)| candidate.unambiguous.len()).max().unwrap_or(0);
    let needed = KILL_CREDIT_MIN_UNAMBIGUOUS.max((most as f64 * KILL_CREDIT_MIN_UNAMBIGUOUS_SHARE).ceil() as usize);
    let (mut kept, mut dropped): (Candidates, Candidates) = ranked.into_iter().partition(|(_, candidate)| candidate.unambiguous.len() >= needed);
    dropped.extend(rare);
    dropped.sort_by(by_contributors);
    if kept.is_empty() && !dropped.is_empty() {
        kept.push(dropped.remove(0));
    }
    (kept, dropped)
}

/// TS `progressCandidates`, of the NPCs whose names share a word with the objective.
fn shared_progress_candidates(mut candidates: Candidates, text: &str, completed: Option<usize>, most_contributors: usize) -> Option<ProgressCandidates> {
    // An NPC named only partly after what the objective did must explain half its completions.
    candidates.retain(|(_, candidate)| {
        !candidate.weak || completed.is_some_and(|completed| candidate.contributors.len() as f64 >= completed as f64 * PARTLY_NAMED_MIN_EXPLAINED)
    });
    // NPCs standing among the ones the objective is about share fewer of its words (94888: Rog'mar
    // Scouts among the Farholde Scouts to rescue).
    let most_shared = candidates.iter().map(|(_, candidate)| shared_words(text, &candidate.name)).max()?;
    let (mut ranked, less_shared): (Candidates, Candidates) = candidates
        .into_iter()
        .partition(|(_, candidate)| shared_words(text, &candidate.name) == most_shared);
    // An NPC the objective names is trusted however few completions it explains; one it does not
    // must explain enough of them on its own.
    if let Some(completed) = completed {
        if ranked.iter().any(|(_, candidate)| names_npc(text, &candidate.name)) {
            ranked
                .retain(|(_, candidate)| names_npc(text, &candidate.name) || candidate.contributors.len() as f64 >= completed as f64 * PROGRESS_MIN_EXPLAINED);
        }
    }
    let (kept, mut dropped) = split_unambiguous(ranked, most_contributors);
    // What is exported must explain the completions, not what was left out.
    let contributors = kept.iter().flat_map(|(_, candidate)| &candidate.contributors).collect::<HashSet<_>>().len();
    let named = kept.iter().any(|(_, candidate)| names_npc(text, &candidate.name));
    let too_few = match completed {
        None => contributors < PROGRESS_MIN_CONTRIBUTORS,
        Some(completed) => !named && (contributors as f64) < completed as f64 * PROGRESS_MIN_EXPLAINED,
    };
    if too_few {
        return None;
    }
    dropped.extend(less_shared);
    dropped.sort_by(by_contributors);
    Some(ProgressCandidates { kept, dropped })
}

/// The NPCs whose names share no word with the objective, the targets at its steps: each must
/// have [`UNSHARED_MIN_CONTRIBUTORS`] and explain [`UNSHARED_MIN_EXPLAINED`] of the completions, or when those are not
/// known, [`UNSHARED_MIN_SHARE`] of the contributors whose objective progressed with such an NPC.
fn unshared_progress_candidates(candidates: Candidates, completed: Option<usize>, most_contributors: usize) -> Option<ProgressCandidates> {
    let progressed = candidates
        .iter()
        .flat_map(|(_, candidate)| &candidate.contributors)
        .collect::<HashSet<_>>()
        .len();
    let needed = match completed {
        Some(completed) => completed as f64 * UNSHARED_MIN_EXPLAINED,
        None => progressed as f64 * UNSHARED_MIN_SHARE,
    };
    let (passing, mut dropped): (Candidates, Candidates) = candidates.into_iter().partition(|(_, candidate)| {
        let contributors = candidate.contributors.len();
        contributors >= UNSHARED_MIN_CONTRIBUTORS && contributors as f64 >= needed
    });
    if passing.is_empty() {
        return None;
    }
    let (kept, ambiguous) = split_unambiguous(passing, most_contributors);
    dropped.extend(ambiguous);
    dropped.sort_by(by_contributors);
    Some(ProgressCandidates { kept, dropped })
}

/// Merges matched objectives across observations into Questie's positional buckets.
///
/// Ids are ordered by their objective's index in the GetQuestObjectives result, since unmatched
/// objectives leave gaps in each observation's matches. Observations may resolve one objective to
/// different ids (creatures sharing a name), so a slot matched by name gets one id: the one matched
/// in the most sessions, lowest id on ties. A slot matched by its progress keeps every NPC that
/// made it progress often enough: with several, it is one objective credited by any of them.
/// `contributor_of` names the contributor of a session. `completions` are the contributors who
/// completed an objective, by its text without progress: known for objectives completed by a
/// single credit, from their triggerEnd observations.
pub fn merge(
    observations: &[Observation<Vec<ObjectiveSlot>>],
    contributor_of: impl Fn(SessionId) -> ContributorId,
    completions: &HashMap<String, usize>,
) -> QuestObjectivesValue {
    let (mut monsters, mut objects, mut items) = (CandidatesBySlot::new(), CandidatesBySlot::new(), CandidatesBySlot::new());
    // Objective index -> the text of the progress match last seen there.
    let mut progress_slots: HashMap<usize, &str> = HashMap::new();
    // (faction, value) -> sessions that matched it, in the order first seen.
    let mut reputation_sessions: IndexMap<(Num, Num), IndexSet<SessionId>> = IndexMap::new();
    for observation in observations {
        let contributor = contributor_of(observation.session);
        for objective in &observation.value {
            let slots = match objective.kind {
                ObjectiveKind::Monster => &mut monsters,
                ObjectiveKind::Object => &mut objects,
                ObjectiveKind::Item => &mut items,
                ObjectiveKind::Reputation => {
                    let pair = (objective.id, objective.value.unwrap_or(Num(0.0)));
                    reputation_sessions.entry(pair).or_default().insert(observation.session);
                    continue;
                }
            };
            if let Some(progress) = &objective.progress {
                progress_slots.insert(objective.index, &progress.text);
            }
            let candidate = slots.entry(objective.index).or_default().entry(objective.id).or_insert_with(|| Candidate {
                name: objective.name.clone(),
                weak: objective.progress.as_ref().is_some_and(|progress| progress.weak),
                exact: false,
                progressed: false,
                unshared: objective.progress.as_ref().is_some_and(|progress| progress.unshared),
                sessions: HashSet::new(),
                contributors: HashSet::new(),
                unambiguous: HashSet::new(),
            });
            if let Some(progress) = &objective.progress {
                candidate.progressed = true;
                candidate.unshared &= progress.unshared;
                if !progress.tied {
                    candidate.unambiguous.insert(contributor);
                }
            } else {
                candidate.exact = true;
            }
            candidate.sessions.insert(observation.session);
            candidate.contributors.insert(contributor);
        }
    }

    let by_index = |slots: CandidatesBySlot| -> Vec<(usize, Candidates)> {
        let mut slots: Vec<(usize, Candidates)> = slots.into_iter().map(|(index, candidates)| (index, candidates.into_iter().collect())).collect();
        slots.sort_by_key(|(index, _)| *index);
        slots
    };
    let ordered = |slots: CandidatesBySlot| -> Vec<f64> {
        let ids: IndexSet<Num> = by_index(slots).iter().map(|(_, candidates)| pick(candidates)).collect();
        ids.into_iter().map(|id| id.0).collect()
    };

    let mut kill_credits = Vec::new();
    let mut kill_credit_review = Vec::new();
    // Per creature slot, its creature and the icon its progress matches give it.
    let mut creature_slots: Vec<(Num, Option<CreatureIcon>)> = Vec::new();
    for (index, candidates) in by_index(monsters) {
        let Some(&text) = progress_slots.get(&index) else {
            creature_slots.push((pick(&candidates), None));
            continue;
        };
        // Creatures matched by their name are what the objective is about whatever its progress
        // shows; those its progress made must pass progress_candidates.
        let most_contributors = candidates.iter().map(|(_, candidate)| candidate.contributors.len()).max().unwrap_or(0);
        let exact: Candidates = candidates.iter().filter(|(_, candidate)| candidate.exact).cloned().collect();
        let progressed: Candidates = candidates.into_iter().filter(|(_, candidate)| candidate.progressed).collect();
        let progressed = progress_candidates(progressed, text, completions.get(text).copied(), most_contributors);
        let icon = progress_icon(text);
        let progressed_kept = progressed.as_ref().map_or(0, |progressed| progressed.kept.len());
        if !exact.is_empty() && progressed_kept < 2 {
            let kept = progressed.as_ref().map_or(&[][..], |progressed| &progressed.kept[..]);
            creature_slots.push((pick(exact.iter().chain(kept)), icon));
            continue;
        }
        let Some(ProgressCandidates { kept, dropped }) = progressed else { continue };
        let is_exact = |id: &Num| exact.iter().any(|(exact_id, _)| exact_id == id);
        let dropped: Candidates = dropped.into_iter().filter(|(id, _)| !is_exact(id)).collect();
        // Creatures matched by name are part of a kill credit next to those its progress made.
        let by_name: Candidates = exact.iter().filter(|(id, _)| !kept.iter().any(|(kept_id, _)| kept_id == id)).cloned().collect();
        let kept: Candidates = kept.into_iter().chain(by_name).collect();
        if kept.len() == 1 {
            creature_slots.push((kept[0].0, icon));
            continue;
        }
        let mut ids: Vec<f64> = kept.iter().map(|(id, _)| id.0).collect();
        ids.sort_by(f64::total_cmp);
        kill_credits.push(KillCredit {
            ids,
            base_id: kept[0].0 .0,
            icon: if is_kill_objective(text) {
                Some(ObjectiveIcon::Slay)
            } else {
                icon.map(ObjectiveIcon::from)
            },
        });
        let reviewed = |(id, candidate): &(Num, Candidate)| ReviewedNpc {
            id: id.0,
            name: candidate.name.clone(),
            contributors: candidate.contributors.len(),
        };
        kill_credit_review.push(KillCreditReview {
            index,
            text: text.to_owned(),
            kept: kept.iter().map(reviewed).collect(),
            dropped: dropped.iter().map(reviewed).collect(),
        });
    }

    // The pair seen in the most sessions; ties to the lowest faction, then the lowest value.
    let mut reputations: Vec<(&(Num, Num), &IndexSet<SessionId>)> = reputation_sessions.iter().collect();
    reputations.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| a.0 .0 .0.total_cmp(&b.0 .0 .0))
            .then_with(|| a.0 .1 .0.total_cmp(&b.0 .1 .0))
    });

    let creatures: IndexSet<Num> = creature_slots.iter().map(|&(id, _)| id).collect();
    // A creature's icon is the first its slots give it.
    let mut icons: IndexMap<Num, CreatureIcon> = IndexMap::new();
    for &(id, icon) in &creature_slots {
        if let Some(icon) = icon {
            icons.entry(id).or_insert(icon);
        }
    }
    QuestObjectivesValue {
        creatures: creatures.into_iter().map(|id| id.0).collect(),
        objects: ordered(objects),
        items: ordered(items),
        reputation: reputations.first().map(|((faction, value), _)| (faction.0, value.0)),
        kill_credits,
        creature_icons: icons.into_iter().map(|(id, icon)| (id.0, icon)).collect(),
        kill_credit_review,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::Confidence;
    use crate::observers::quest::objectives::{per_session, ObjectiveMatch};

    fn matched(kind: ObjectiveKind, name: &str, text: &str, id: f64, index: usize) -> ObjectiveMatch {
        ObjectiveMatch {
            kind,
            name: name.to_owned(),
            text: text.to_owned(),
            id,
            value: None,
            index,
            progress: false,
            tied: false,
            unshared: false,
        }
    }

    /// A match by the objective's progress.
    fn by_progress(name: &str, text: &str, id: f64, index: usize) -> ObjectiveMatch {
        ObjectiveMatch {
            progress: true,
            ..matched(ObjectiveKind::Monster, name, text, id, index)
        }
    }

    fn obs(value: Vec<ObjectiveMatch>, t: f64, session: u32) -> Observation<Vec<ObjectiveSlot>> {
        Observation {
            entity_id: 33,
            value: value.iter().filter_map(ObjectiveMatch::slot).collect(),
            confidence: Confidence::Low,
            t,
            session: SessionId(session),
        }
    }

    fn item(id: f64, index: usize) -> ObjectiveMatch {
        matched(ObjectiveKind::Item, &format!("Item {id}"), &format!("Item {id}: 0/1"), id, index)
    }

    fn value(creatures: &[f64], objects: &[f64], items: &[f64]) -> QuestObjectivesValue {
        QuestObjectivesValue {
            creatures: creatures.to_vec(),
            objects: objects.to_vec(),
            items: items.to_vec(),
            ..QuestObjectivesValue::default()
        }
    }

    /// A progress match needs 5 contributors when how many completed the objective is not known.
    fn in_five_sessions(found: ObjectiveMatch) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        (1..=5).map(|session| obs(vec![found.clone()], 1.0, session)).collect()
    }

    /// The merge with every session its own contributor, the completions unknown.
    fn merged(observations: &[Observation<Vec<ObjectiveSlot>>]) -> QuestObjectivesValue {
        merge(observations, |session| ContributorId(session.0), &HashMap::new())
    }

    #[test]
    fn gives_creatures_matched_by_progress_the_icon_of_their_objectives_text() {
        let cases = [
            ("0/1 Report to Shari Stilwell in Brill", "Shari Stilwell", Some(CreatureIcon::Talk)),
            ("0/1 Listen to Illaya", "Illaya Amberwind", Some(CreatureIcon::Event)),
            (
                "1/1 Veteran of the Third War met in Mount Hyjal",
                "Veteran of the Third War",
                Some(CreatureIcon::Talk),
            ),
            ("0/1 Recieve Instructions from Randal Emerson", "Randal Emerson", Some(CreatureIcon::Talk)),
            ("0/1 Pinto Horse", "Pinto", Some(CreatureIcon::Interact)),
            ("Poultice Delivered to Maruke: 0/1", "Maruke", Some(CreatureIcon::Interact)),
            ("0/8 Scourge Invaders slain", "Scourge Invader", None),
            ("0/3 Destroy the Gnoll Tents", "Gnoll Tent", None),
            ("0/8 Enchanted Skyhopper Exterminated", "Skyhopper", None),
            ("0/6 Shen'dralas wildlife slain with the blade", "Shen'dralas Bear", None),
            ("0/1 Bones of the Slain gathered", "Slain Bones", Some(CreatureIcon::Interact)),
            ("0/1 Watch Ott craft the blade", "Ott", Some(CreatureIcon::Event)),
            ("0/1 Witness the Stormpike Apocalypse", "Stormpike Apocalypse", Some(CreatureIcon::Event)),
            ("0/5 Ogre Miners recruited", "Ogre Miner", Some(CreatureIcon::Talk)),
            ("0/1 Convince the Twilight Miner", "Twilight Miner", Some(CreatureIcon::Talk)),
            ("0/3 Persuade the Farmers", "Farmer", Some(CreatureIcon::Talk)),
            ("0/8 Deathguards motivated", "Deathguard Cyrus", Some(CreatureIcon::Interact)),
        ];
        for (text, npc, icon) in cases {
            let merged = merged(&in_five_sessions(by_progress(npc, text, 7.0, 0)));
            assert_eq!(merged.creature_icons, icon.map(|icon| (7.0, icon)).into_iter().collect::<Vec<_>>(), "{text}");
        }
    }

    /// Whether a progress match of `text` to the NPC `npc` reaches the merged creatures.
    fn progress_kept(text: &str, npc: &str) -> bool {
        !merged(&in_five_sessions(by_progress(npc, text, 7.0, 0))).creatures.is_empty()
    }

    #[test]
    fn keeps_progress_matches_whose_npc_the_objective_is_about() {
        let cases = [
            ("0/1 Pinto Horse", "Pinto"),
            ("0/5 Kodos Tamed", "Tamed Kodo"),
            ("0/8 Deathguards motivated", "Deathguard Cyrus"),
            ("0/10 Kobold Workers slain", "Kobold Worker"),
            ("0/5 Rats captured", "Deeprun Rat"),
            ("0/5 Peons Awoken", "Lazy Peon"),
            ("0/1 Listen to Illaya", "Illaya Amberwind"),
            ("0/1 Gauge Neeru Fireblade's reaction", "Neeru Fireblade"),
            ("0/1 Report to Shari Stilwell in Brill", "Shari Stilwell"),
            ("0/6 Lost One slain", "Lost One Muckdweller"),
            ("0/1 Confront Lorthuna", "High Priestess Lorthuna"),
            ("0/1 Report to Sergeant Ulka", "Sergeant Ulka"),
            ("0/1 Speak with Sully", "Sully McCleary"),
            ("0/1 Ghansurok baited with Nightsaber meat", "Ghansurok"),
            ("0/1 Poultice Delivered to Maruke", "Maruke"),
            ("0/1 Farholde Scouts rescued", "Farholde Scout"),
            ("0/1 Inspect the Striped Frostsaber", "Riding Striped Frostsaber"),
            ("0/1 Inspect Striped Frostsaber", "Riding Striped Frostsaber"),
            ("0/1 Offer aid to the Frightened Paladin", "Frightened Paladin"),
            ("0/1 Bring the Seed to Tharnariun", "Tharnariun Treetender"),
            ("0/1 Take the Helmet to Gorn", "Gorn Steelhelm"),
        ];
        for (text, npc) in cases {
            assert!(progress_kept(text, npc), "{text} matched to {npc}");
        }
    }

    #[test]
    fn drops_progress_matches_whose_npc_shares_too_little_of_the_objectives_name() {
        let cases = [
            ("0/8 Tarantula Egg destroyed", "Greater Tarantula"),
            ("0/3 Twilight Ritual Circle destroyed", "Twilight Ritualist"),
            ("0/1 Eastern pylon repaired", "Decrepit Pylon Protector"),
            ("0/4 Portals Banished", "Demon Portal Guardian"),
            ("0/7 Deviate Ravager slain", "Deviate Slayer"),
            ("0/1 Twilight miner convinced", "Twilight Shadowmancer"),
            ("0/1 Fallrook Varietal delivered to Dun Garok", "Dun Garok Mountaineer"),
            ("0/1 Warlock Bones Thrown on Slime Altar", "Noxious Slime"),
            ("0/1 Ghansurok baited with Nightsaber meat", "Nightsaber Guardian"),
            ("0/1 Sealed Company Request delivered to Hillsbrad council", "Hillsbrad Footman"),
        ];
        for (text, npc) in cases {
            assert!(!progress_kept(text, npc), "{text} matched to {npc}");
        }
    }

    // describe("progress matches that explain too few completions")

    const POUCH: &str = "0/1 Pouch of Tomb Dust thrown into the sea behind Stromgarde";

    #[test]
    fn drops_a_progress_match_fewer_than_a_fifth_of_the_contributors_who_completed_the_objective_made() {
        // 92872: three characters had a Stromgarde Cavalryman targeted when they threw the pouch,
        // 234 completed it.
        let completions = HashMap::from([("Pouch of Tomb Dust thrown into the sea behind Stromgarde".to_owned(), 234)]);
        let cavalrymen = progressed(2738.0, "Stromgarde Cavalryman", POUCH, 30, 0, 0);
        assert_eq!(
            merge(&cavalrymen, |session| ContributorId(session.0), &completions).creatures,
            Vec::<f64>::new()
        );
    }

    #[test]
    fn keeps_a_progress_match_a_fifth_of_the_completions_were_made_with() {
        let completions = HashMap::from([("Pinto Horse".to_owned(), 100)]);
        let pintos = progressed(1.0, "Pinto", "0/1 Pinto Horse", 20, 0, 0);
        assert_eq!(merge(&pintos, |session| ContributorId(session.0), &completions).creatures, [1.0]);
    }

    #[test]
    fn drops_a_progress_match_of_fewer_than_5_contributors_when_the_completions_are_unknown() {
        assert_eq!(merged(&progressed(1.0, "Pinto", "0/3 Pinto Horse", 4, 0, 0)).creatures, Vec::<f64>::new());
        assert_eq!(merged(&progressed(1.0, "Pinto", "0/3 Pinto Horse", 5, 0, 0)).creatures, [1.0]);
    }

    // describe("npcs named only partly after what an objective did")

    #[test]
    fn keeps_an_npc_named_only_partly_after_the_objective_at_least_half_of_the_completions_were_made_with() {
        // "to Enho" names Enho Runehoof only by his first name; all 119 completions had him targeted.
        let completions = HashMap::from([("Poultice Delivered to Enho".to_owned(), 119)]);
        let enho = progressed(265862.0, "Enho Runehoof", "0/1 Poultice Delivered to Enho", 119, 0, 0);
        assert_eq!(merge(&enho, |session| ContributorId(session.0), &completions).creatures, [265862.0]);
    }

    #[test]
    fn drops_an_npc_named_only_after_the_place_fewer_than_half_of_the_completions_were_made_with() {
        let completions = HashMap::from([("Fallrook Varietal delivered to Dun Garok".to_owned(), 513)]);
        let mountaineers = progressed(2344.0, "Dun Garok Mountaineer", "0/1 Fallrook Varietal delivered to Dun Garok", 114, 0, 0);
        assert_eq!(
            merge(&mountaineers, |session| ContributorId(session.0), &completions).creatures,
            Vec::<f64>::new()
        );
    }

    #[test]
    fn drops_an_npc_named_only_partly_after_the_objective_when_its_completions_are_unknown() {
        let enho = progressed(265862.0, "Enho Runehoof", "0/3 Poultice Delivered to Enho", 119, 0, 0);
        assert_eq!(merged(&enho).creatures, Vec::<f64>::new());
    }

    // describe("npcs an objective names")

    #[test]
    fn keeps_npcs_the_objective_names_however_few_of_its_completions_were_made_with_them() {
        for (text, npc) in [
            ("0/1 Recruit the Windshapers", "Windshaper Shaman"),
            ("0/1 Confront Lorthuna", "High Priestess Lorthuna"),
        ] {
            let completions = HashMap::from([(text[4..].to_owned(), 936)]);
            let matched = progressed(259058.0, npc, text, 29, 0, 0);
            assert_eq!(
                merge(&matched, |session| ContributorId(session.0), &completions).creatures,
                [259058.0],
                "{text}"
            );
        }
    }

    #[test]
    fn still_drops_npcs_that_only_share_a_place_with_the_objective_when_too_few_completions_were_made_with_them() {
        let cases = [
            ("0/1 Find Shaw's Agent in Theramore", "Theramore Guard"),
            ("0/1 Travel to Theramore and find the mysterious merchant.", "Theramore Guard"),
            ("0/1 Find the secluded house in Shen'dar Highlands", "Highlands Ursera"),
        ];
        for (text, npc) in cases {
            let completions = HashMap::from([(text[4..].to_owned(), 460)]);
            let matched = progressed(4979.0, npc, text, 7, 0, 0);
            assert_eq!(
                merge(&matched, |session| ContributorId(session.0), &completions).creatures,
                Vec::<f64>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn does_not_let_an_npc_the_objective_does_not_name_pass_along_with_one_it_names() {
        // Both share one word with the text, but only the agent is what it is about.
        let text = "0/1 Find the Agent in Theramore";
        let completions = HashMap::from([(text[4..].to_owned(), 460)]);
        let quest = [
            progressed(1.0, "Agent Smith", text, 10, 0, 0),
            progressed(4979.0, "Theramore Guard", text, 7, 0, 100),
        ]
        .concat();
        assert_eq!(merge(&quest, |session| ContributorId(session.0), &completions).creatures, [1.0]);
    }

    #[test]
    fn keeps_only_the_npcs_sharing_the_most_words_with_the_objective() {
        // 94888: Rog'mar Scouts stand among the Farholde Scouts to rescue.
        let scouts = [
            progressed(256904.0, "Farholde Scout", "0/5 Farholde Scouts rescued", 417, 0, 0),
            progressed(257450.0, "Rog'mar Scout", "0/5 Farholde Scouts rescued", 159, 0, 1000),
        ]
        .concat();
        let value = merged(&scouts);
        assert_eq!((value.creatures, value.kill_credits), (vec![256904.0], vec![]));
    }

    #[test]
    fn reviews_the_npcs_sharing_fewer_words_among_those_left_out() {
        let text = "0/5 Farholde Scouts rescued";
        let scouts = [
            progressed(256904.0, "Farholde Scout", text, 417, 0, 0),
            progressed(256905.0, "Farholde Scout", text, 300, 0, 1000),
            progressed(257450.0, "Rog'mar Scout", text, 159, 0, 2000),
        ]
        .concat();
        let review = merged(&scouts).kill_credit_review;
        let ids = |npcs: &[ReviewedNpc]| npcs.iter().map(|npc| npc.id).collect::<Vec<_>>();
        assert_eq!((ids(&review[0].kept), ids(&review[0].dropped)), (vec![256904.0, 256905.0], vec![257450.0]));
    }

    // describe("objective slots")

    /// `contributors` sessions of different contributors, numbered from `first_session`, with
    /// `found` as their one match.
    fn matched_in(found: ObjectiveMatch, contributors: u32, first_session: u32) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        (0..contributors).map(|i| obs(vec![found.clone()], 1.0, first_session + i)).collect()
    }

    #[test]
    fn does_not_give_a_creature_the_icon_of_a_progress_match_of_another_slot_that_was_dropped() {
        let quest = [
            matched_in(by_progress("Sully McCleary", "0/1 Speak with Sully", 7.0, 0), 1, 0),
            matched_in(matched(ObjectiveKind::Monster, "Sully McCleary", "Sully McCleary slain: 0/1", 7.0, 1), 3, 100),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.creature_icons), (vec![7.0], vec![]));
    }

    #[test]
    fn keeps_a_creature_matched_by_name_in_a_slot_whose_progress_matches_are_too_few() {
        let quest = [
            matched_in(matched(ObjectiveKind::Monster, "Kobold Vermin", "Kobold Vermin slain: 0/10", 6.0, 0), 3, 0),
            matched_in(by_progress("Kobold Vermin", "Kobold Vermin slain: 1/10", 6.0, 0), 1, 100),
        ]
        .concat();
        assert_eq!(merged(&quest).creatures, [6.0]);
    }

    #[test]
    fn drops_a_progress_match_whose_exported_npc_alone_explains_too_few_completions() {
        // Together they reach a fifth of the 900 completions, but the Highlands Bear is left out of
        // the export.
        let text = "0/1 Find the secluded house in Shen'dar Highlands";
        let quest = [
            matched_in(by_progress("Highlands Ursera", text, 1.0, 0), 150, 0),
            matched_in(by_progress("Highlands Bear", text, 2.0, 0), 30, 1000),
        ]
        .concat();
        let completions = HashMap::from([(text[4..].to_owned(), 900)]);
        assert_eq!(merge(&quest, |session| ContributorId(session.0), &completions).creatures, Vec::<f64>::new());
    }

    #[test]
    fn still_makes_a_kill_credit_of_a_slot_that_progressed_with_several_npcs_when_one_was_also_matched_by_name() {
        let text = "Lost One slain: 0/10";
        let quest = [
            matched_in(matched(ObjectiveKind::Monster, "Lost One Hunter", text, 759.0, 0), 3, 0),
            matched_in(by_progress("Lost One Hunter", text, 759.0, 0), 20, 100),
            matched_in(by_progress("Lost One Seer", text, 761.0, 0), 15, 200),
        ]
        .concat();
        assert_eq!(merged(&quest).kill_credits, [credit(&[759.0, 761.0], 759.0, Some(ObjectiveIcon::Slay))]);
    }

    #[test]
    fn adds_creatures_matched_by_name_to_a_kill_credit_though_its_progress_left_them_out() {
        // 758 progressed with too few contributors to be kept, but was matched by name too.
        let text = "Lost One slain: 0/10";
        let quest = [
            matched_in(matched(ObjectiveKind::Monster, "Lost One Fisherman", text, 758.0, 0), 3, 0),
            matched_in(by_progress("Lost One Fisherman", text, 758.0, 0), 1, 50),
            matched_in(by_progress("Lost One Hunter", text, 759.0, 0), 20, 100),
            matched_in(by_progress("Lost One Seer", text, 761.0, 0), 15, 200),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!(value.kill_credits, [credit(&[758.0, 759.0, 761.0], 759.0, Some(ObjectiveIcon::Slay))]);
        let review = &value.kill_credit_review[0];
        assert_eq!(
            (review.kept.iter().map(|npc| npc.id).collect::<Vec<_>>(), review.dropped.len()),
            (vec![759.0, 761.0, 758.0], 0)
        );
    }

    #[test]
    fn gives_the_creature_a_slot_exports_its_progress_icon_also_when_it_was_matched_by_name() {
        let text = "Speak with Sully McCleary: 0/1";
        let quest = [
            matched_in(matched(ObjectiveKind::Monster, "Sully McCleary", text, 7.0, 0), 3, 0),
            matched_in(by_progress("Sully McCleary", text, 7.0, 0), 5, 100),
        ]
        .concat();
        assert_eq!(merged(&quest).creature_icons, [(7.0, CreatureIcon::Talk)]);
    }

    // describe("kill credits")

    /// `contributors` sessions of different contributors whose objective at `index` progressed with
    /// NPC `id`; sessions numbered from `first_session`.
    fn progressed(id: f64, name: &str, text: &str, contributors: u32, index: usize, first_session: u32) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        progressed_as(by_progress(name, text, id, index), contributors, first_session)
    }

    /// As [`progressed`], but another NPC always scored as high.
    fn progressed_tied(id: f64, name: &str, text: &str, contributors: u32, first_session: u32) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        let tied = ObjectiveMatch {
            tied: true,
            ..by_progress(name, text, id, 0)
        };
        progressed_as(tied, contributors, first_session)
    }

    /// As [`progressed`], with its NPC's name sharing no word with the text.
    fn progressed_unshared(id: f64, name: &str, text: &str, contributors: u32, first_session: u32) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        let unshared = ObjectiveMatch {
            unshared: true,
            ..by_progress(name, text, id, 0)
        };
        progressed_as(unshared, contributors, first_session)
    }

    fn progressed_as(found: ObjectiveMatch, contributors: u32, first_session: u32) -> Vec<Observation<Vec<ObjectiveSlot>>> {
        (0..contributors)
            .map(|i| {
                let slots = [found.clone()].iter().filter_map(ObjectiveMatch::slot).collect();
                Observation {
                    session: SessionId(first_session + i),
                    ..Observation::new(93429, slots, Confidence::Low, 1.0)
                }
            })
            .collect()
    }

    fn lost_ones() -> Vec<Observation<Vec<ObjectiveSlot>>> {
        let text = "0/10 Lost One slain";
        [
            progressed(759.0, "Lost One Hunter", text, 40, 0, 0),
            progressed(760.0, "Lost One Muckdweller", text, 39, 0, 100),
            progressed(762.0, "Lost One Riftseeker", text, 22, 0, 200),
            progressed(761.0, "Lost One Seer", text, 19, 0, 300),
            progressed_tied(757.0, "Lost One Fisherman", text, 30, 400),
        ]
        .concat()
    }

    fn credit(ids: &[f64], base_id: f64, icon: Option<ObjectiveIcon>) -> KillCredit {
        KillCredit {
            ids: ids.to_vec(),
            base_id,
            icon,
        }
    }

    #[test]
    fn credits_an_objective_that_progressed_with_several_npcs_to_each_of_them_the_most_common_as_base() {
        let value = merged(&lost_ones());
        // The Fisherman (757) was only matched where another Lost One scored as high.
        assert_eq!(value.kill_credits, [credit(&[759.0, 760.0, 761.0, 762.0], 759.0, Some(ObjectiveIcon::Slay))]);
        assert_eq!(value.creatures, Vec::<f64>::new());
    }

    #[test]
    fn gives_a_kill_credit_of_another_action_its_progress_icon() {
        let kodos = [
            progressed(4700.0, "Tamed Kodo", "0/5 Kodos Tamed", 10, 0, 0),
            progressed(4701.0, "Tamed Kodo", "0/5 Kodos Tamed", 9, 0, 100),
        ]
        .concat();
        assert_eq!(merged(&kodos).kill_credits, [credit(&[4700.0, 4701.0], 4700.0, Some(ObjectiveIcon::Interact))]);
    }

    #[test]
    fn keeps_an_objective_with_a_single_npc_a_creature_objective_next_to_a_kill_credit() {
        let quest = [lost_ones(), progressed(1.0, "Pinto", "0/1 Pinto Horse", 30, 1, 1000)].concat();
        let value = merged(&quest);
        assert_eq!(value.creatures, [1.0]);
        assert_eq!(value.kill_credits, [credit(&[759.0, 760.0, 761.0, 762.0], 759.0, Some(ObjectiveIcon::Slay))]);
    }

    #[test]
    fn makes_a_kill_credit_of_rare_npcs_that_were_matched_unambiguously() {
        // The stopgap left out NPCs below a quarter of the most common one's contributors.
        let text = "0/10 Lost One slain";
        let quest = [
            progressed(759.0, "Lost One Hunter", text, 40, 0, 0),
            progressed(757.0, "Lost One Fisherman", text, 4, 0, 100),
        ]
        .concat();
        assert_eq!(merged(&quest).kill_credits, [credit(&[757.0, 759.0], 759.0, Some(ObjectiveIcon::Slay))]);
    }

    #[test]
    fn leaves_an_npc_out_of_a_kill_credit_that_a_single_contributor_matched_unambiguously() {
        let text = "0/10 Lost One slain";
        let quest = [
            progressed(759.0, "Lost One Hunter", text, 40, 0, 0),
            progressed(757.0, "Lost One Fisherman", text, 1, 0, 100),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![759.0], vec![]));
    }

    #[test]
    fn exports_a_single_creature_when_the_other_npc_of_its_name_was_only_matched_in_a_tie() {
        // 93949: two NPC ids are named Skyhopper; only 251727 gives credit.
        let text = "0/8 Enchanted Skyhopper Exterminated";
        let quest = [
            progressed(251727.0, "Skyhopper", text, 40, 0, 0),
            progressed_tied(251314.0, "Skyhopper", text, 15, 100),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![251727.0], vec![]));
    }

    #[test]
    fn leaves_an_npc_out_of_a_kill_credit_below_a_tenth_of_the_most_unambiguous_ones_contributors() {
        // 93949: 251314 is matched alone now and then, when 251727 was killed untargeted.
        let text = "0/8 Enchanted Skyhopper Exterminated";
        let quest = [
            progressed(251727.0, "Skyhopper", text, 70, 0, 0),
            progressed(251314.0, "Skyhopper", text, 6, 0, 100),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![251727.0], vec![]));
    }

    #[test]
    fn leaves_an_npc_out_of_a_kill_credit_below_a_tenth_of_the_most_common_ones_contributors_though_matched_unambiguously() {
        // 92745: the Kobold Diggers 95 and 504 were only targeted while killing 1236, whose matches
        // were all ties, so only the two rare ones were matched unambiguously.
        let text = "0/4 Kobold Digger slain";
        let quest = [
            progressed_tied(1236.0, "Kobold Digger", text, 200, 0),
            progressed(95.0, "Kobold Digger", text, 19, 0, 1000),
            progressed(504.0, "Kobold Digger", text, 19, 0, 2000),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![1236.0], vec![]));
    }

    #[test]
    fn counts_an_npc_matched_only_by_name_when_leaving_rare_npcs_out_of_a_kill_credit() {
        let text = "Malduko Cloudcrush slain: 0/1";
        let unshared = |name: &str, id: f64| ObjectiveMatch {
            unshared: true,
            ..by_progress(name, text, id, 0)
        };
        let quest = [
            matched_in(matched(ObjectiveKind::Monster, "Malduko Cloudcrush", text, 256935.0, 0), 200, 0),
            matched_in(unshared("Al'Aketh Brute", 251145.0), 19, 1000),
            matched_in(unshared("Al'Aketh Neophyte", 251448.0), 19, 2000),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![256935.0], vec![]));
    }

    #[test]
    fn exports_the_most_common_npc_when_every_match_was_a_tie() {
        let text = "0/1 Carry Fillion Flamebreeze to safety";
        let quest = [
            progressed_tied(253002.0, "Fillion Flamebreeze", text, 20, 0),
            progressed_tied(253281.0, "Fillion Flamebreeze", text, 6, 100),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![253002.0], vec![]));
    }

    #[test]
    fn keeps_npcs_sharing_no_word_with_the_objective_that_enough_contributors_progressed_with() {
        // 96060: the wildlife shares no word with "Shen'dralas wildlife slain with the blade".
        let text = "0/6 Shen'dralas wildlife slain with the blade";
        let quest = [
            progressed_unshared(1.0, "Moonglade Stag", text, 30, 0),
            progressed_unshared(2.0, "Moonglade Owl", text, 20, 100),
            progressed_unshared(3.0, "Wandering Guard", text, 9, 200),
        ]
        .concat();
        assert_eq!(merged(&quest).kill_credits, [credit(&[1.0, 2.0], 1.0, Some(ObjectiveIcon::Slay))]);
    }

    #[test]
    fn drops_npcs_sharing_no_word_with_the_objective_below_a_quarter_of_its_progress() {
        let text = "0/5 Injured Druids healed";
        let quest = [
            progressed_unshared(1.0, "Wounded Keeper", text, 100, 0),
            progressed_unshared(2.0, "Grove Attendant", text, 20, 1000),
        ]
        .concat();
        let value = merged(&quest);
        assert_eq!((value.creatures, value.kill_credits), (vec![1.0], vec![]));
    }

    #[test]
    fn drops_npcs_sharing_no_word_with_the_objective_that_too_few_contributors_progressed_with() {
        let quest = progressed_unshared(1.0, "Wounded Keeper", "0/5 Injured Druids healed", 9, 0);
        assert_eq!(merged(&quest).creatures, Vec::<f64>::new());
    }

    #[test]
    fn keeps_an_npc_sharing_no_word_with_the_objective_that_half_of_its_completions_were_made_with() {
        let text = "0/1 Learn about the cultists' plans";
        let completions = HashMap::from([(text[4..].to_owned(), 40)]);
        let wardrobe = progressed_unshared(254128.0, "Wardrobe", text, 20, 0);
        assert_eq!(merge(&wardrobe, |session| ContributorId(session.0), &completions).creatures, [254128.0]);
        let wardrobe = progressed_unshared(254128.0, "Wardrobe", text, 19, 0);
        assert_eq!(merge(&wardrobe, |session| ContributorId(session.0), &completions).creatures, Vec::<f64>::new());
    }

    #[test]
    fn prefers_npcs_sharing_a_word_with_the_objective_over_those_sharing_none() {
        let text = "0/5 Injured Druids healed";
        let quest = [
            progressed(1.0, "Injured Druid", text, 10, 0, 0),
            progressed_unshared(2.0, "Wounded Keeper", text, 100, 1000),
        ]
        .concat();
        assert_eq!(merged(&quest).creatures, [1.0]);
    }

    #[test]
    fn reports_the_npcs_of_each_kill_credit_also_those_left_out() {
        let npc = |id: f64, name: &str, contributors: usize| ReviewedNpc {
            id,
            name: name.into(),
            contributors,
        };
        assert_eq!(
            merged(&lost_ones()).kill_credit_review,
            [KillCreditReview {
                index: 0,
                text: "Lost One slain".into(),
                kept: vec![
                    npc(759.0, "Lost One Hunter", 40),
                    npc(760.0, "Lost One Muckdweller", 39),
                    npc(762.0, "Lost One Riftseeker", 22),
                    npc(761.0, "Lost One Seer", 19),
                ],
                dropped: vec![npc(757.0, "Lost One Fisherman", 30)]
            }]
        );
    }

    #[test]
    fn gives_creatures_matched_by_name_no_icon() {
        let killed = matched(ObjectiveKind::Monster, "Kobold Vermin", "0/1 Pinto Horse", 299.0, 1);
        assert_eq!(merged(&[obs(vec![killed], 1.0, 1)]), value(&[299.0], &[], &[]));
    }

    fn reputation(faction: f64, standing: f64) -> ObjectiveMatch {
        let text = "Friendly / Friendly Magram Clan Centaur";
        ObjectiveMatch {
            value: Some(standing),
            ..matched(ObjectiveKind::Reputation, "Friendly Magram Clan Centaur", text, faction, 1)
        }
    }

    #[test]
    fn merges_the_reputation_objective_next_to_the_others_as_the_pair_seen_in_the_most_sessions() {
        assert_eq!(
            merged(&[obs(vec![item(254392.0, 0), reputation(93.0, 3000.0)], 1.0, 1)]),
            QuestObjectivesValue {
                reputation: Some((93.0, 3000.0)),
                ..value(&[], &[], &[254392.0])
            }
        );
        let observations = [
            obs(vec![reputation(93.0, 9000.0)], 1.0, 1),
            obs(vec![reputation(93.0, 3000.0)], 2.0, 2),
            obs(vec![reputation(93.0, 3000.0)], 3.0, 3),
        ];
        assert_eq!(merged(&observations).reputation, Some((93.0, 3000.0)));
    }

    #[test]
    fn merge_fills_only_the_buckets_that_have_data() {
        let matches = vec![
            matched(ObjectiveKind::Object, "Suspicious Cache", "0/1 Suspicious Cache", 2843.0, 0),
            matched(ObjectiveKind::Item, "Tough Wolf Meat", "Tough Wolf Meat: 0/8", 750.0, 1),
        ];
        assert_eq!(merged(&[obs(matches, 1.0, 0)]), value(&[], &[2843.0], &[750.0]));
    }

    #[test]
    fn merge_dedupes_ids_of_one_objective_seen_in_several_observations() {
        let matches = vec![matched(ObjectiveKind::Monster, "Kobold Vermin", "0/10 Kobold Vermin slain", 299.0, 0)];
        assert_eq!(merged(&[obs(matches.clone(), 1.0, 0), obs(matches, 2.0, 0)]), value(&[299.0], &[], &[]));
    }

    #[test]
    fn merge_emits_one_id_per_objective_when_observations_disagree() {
        let hecklefang = |id| matched(ObjectiveKind::Monster, "Hecklefang Stalker", "0/7 Hecklefang Stalker slain", id, 0);
        let stormhide = |id| matched(ObjectiveKind::Monster, "Stormhide", "0/7 Stormhide slain", id, 1);
        let result = merged(&[
            obs(vec![hecklefang(4128.0), stormhide(3456.0)], 1.0, 1),
            obs(vec![hecklefang(4128.0), stormhide(3238.0)], 2.0, 2),
            obs(vec![stormhide(3238.0)], 3.0, 3),
        ]);
        assert_eq!(result, value(&[4128.0, 3238.0], &[], &[]));
    }

    #[test]
    fn merge_prefers_the_lowest_id_seen_in_equally_many_sessions() {
        let result = merged(&[obs(vec![item(20.0, 0)], 1.0, 1), obs(vec![item(10.0, 0)], 2.0, 2)]);
        assert_eq!(result.items, [10.0]);
    }

    #[test]
    fn merge_counts_repeated_observations_of_one_session_once() {
        let result = merged(&[
            obs(vec![item(10.0, 0)], 1.0, 1),
            obs(vec![item(10.0, 0)], 2.0, 1),
            obs(vec![item(10.0, 0)], 3.0, 1),
            obs(vec![item(20.0, 0)], 4.0, 2),
            obs(vec![item(20.0, 0)], 5.0, 3),
        ]);
        assert_eq!(result.items, [20.0]);
    }

    #[test]
    fn merge_of_no_observations_is_empty() {
        assert_eq!(merged(&[]), QuestObjectivesValue::default());
    }

    #[test]
    fn merge_orders_ids_by_api_objective_index_not_numerically() {
        let result = merged(&[obs(vec![item(251291.0, 0), item(251284.0, 1), item(251261.0, 2)], 1.0, 0)]);
        assert_eq!(result.items, [251291.0, 251284.0, 251261.0]);
    }

    #[test]
    fn merge_keeps_api_order_when_observations_matched_only_some_objectives() {
        // Water(0), Earth(1), Fire(2), Air(3): evidence for each totem shows up at different times.
        let result = merged(&[
            obs(vec![item(274046.0, 2)], 1.0, 0),
            obs(vec![item(274044.0, 1), item(274046.0, 2), item(274047.0, 3)], 2.0, 0),
            obs(vec![item(274045.0, 0), item(274044.0, 1), item(274046.0, 2), item(274047.0, 3)], 3.0, 1),
        ]);
        assert_eq!(result.items, [274045.0, 274044.0, 274046.0, 274047.0]);
    }

    #[test]
    fn merge_keeps_api_order_for_each_objective_type_independently() {
        let matches = vec![
            matched(ObjectiveKind::Monster, "Mob B", "0/1 Mob B slain", 200.0, 0),
            matched(ObjectiveKind::Object, "Obj A", "0/1 Obj A", 100.0, 1),
            matched(ObjectiveKind::Monster, "Mob A", "0/1 Mob A slain", 100.0, 2),
            matched(ObjectiveKind::Item, "Item B", "Item B: 0/1", 300.0, 3),
            matched(ObjectiveKind::Object, "Obj B", "0/1 Obj B", 200.0, 4),
            matched(ObjectiveKind::Item, "Item A", "Item A: 0/1", 100.0, 5),
        ];
        assert_eq!(merged(&[obs(matches, 1.0, 0)]), value(&[200.0, 100.0], &[100.0, 200.0], &[300.0, 100.0]));
    }

    #[test]
    fn per_session_keeps_the_text_of_an_objectives_last_progress_match() {
        // Each of 5 sessions sees index 0 progress with Elrick, then with Pinto under another text,
        // then with Elrick again: the objective is Elrick's talk objective, as its last text says.
        let observations: Vec<Observation<Vec<ObjectiveSlot>>> = (1..=5)
            .flat_map(|session| {
                let at = |found: ObjectiveMatch, t: f64| Observation {
                    entity_id: 33,
                    value: vec![found],
                    confidence: Confidence::Low,
                    t,
                    session: SessionId(session),
                };
                per_session(vec![
                    at(by_progress("Elrick", "0/1 Speak with Elrick", 1.0, 0), 5.0),
                    at(by_progress("Pinto", "0/1 Pinto Horse", 2.0, 0), 30.0),
                    at(by_progress("Elrick", "1/1 Speak with Elrick", 1.0, 0), 60.0),
                ])
            })
            .collect();
        let merged = merged(&observations);
        assert_eq!((merged.creatures, merged.creature_icons), (vec![1.0], vec![(1.0, CreatureIcon::Talk)]));
    }

    #[test]
    fn per_session_keeps_each_slot_of_a_quest_once_and_merges_alike() {
        let at = |entity_id: i64, matches: Vec<ObjectiveMatch>, t: f64| Observation {
            entity_id,
            value: matches,
            confidence: Confidence::Low,
            t,
            session: SessionId::UNSET,
        };
        let observations = vec![
            at(33, vec![item(750.0, 0), item(751.0, 1)], 1.0),
            at(44, vec![item(900.0, 0)], 2.0),
            at(33, vec![item(751.0, 1), item(752.0, 1)], 3.0),
        ];
        let reduced = per_session(observations.clone());
        let slots = |o: &Observation<Vec<ObjectiveSlot>>| (o.entity_id, o.t, o.value.iter().map(|s| (s.index, s.id.0)).collect::<Vec<_>>());
        assert_eq!(
            reduced.iter().map(slots).collect::<Vec<_>>(),
            [(33, 1.0, vec![(0, 750.0), (1, 751.0), (1, 752.0)]), (44, 2.0, vec![(0, 900.0)])]
        );
        // The merge cannot tell: it counts sessions per slot (progress texts aside, see below).
        let quest_33: Vec<_> = observations
            .iter()
            .filter(|o| o.entity_id == 33)
            .map(|o| o.clone().map(|m| m.iter().filter_map(ObjectiveMatch::slot).collect()))
            .collect();
        assert_eq!(merged(&reduced[..1]), merged(&quest_33));
    }
}
