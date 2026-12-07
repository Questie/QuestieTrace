//! questKeys.objectives - Questie field 10. Port of `extract/observers/quest/objectives.ts`.
//!
//! A positional table {creatureObjective, objectObjective, itemObjective, reputationObjective,
//! killCreditObjective, spellObjective}; only the first three are populated here.
//!
//! C_QuestLog.GetQuestObjectives exposes each objective's type, text and progress, but not the
//! entity ids Questie needs. Objectives are matched by name against ids seen anywhere in the
//! same session (kills and loot usually happen well after the quest was accepted):
//!   item    -> GetLootSlotLink + GetLootSlotInfo, the turn-in window's
//!              GetQuestItemLink("required", i), and GetMerchantItemLink
//!   monster -> UnitName + UnitGUID
//!   object  -> UnitName + UnitGUID
//!
//! Blizzard's "object" type also covers in-place actions (emotes, casting a quest spell) whose
//! text never names a GameObject; those simply match nothing.

use crate::aggregate::Num;
use crate::guid::{parse_guid, GuidKind};
use crate::item_link::parse_item_link;
use crate::js;
use crate::observation::{Confidence, ContributorId, Observation, SessionId};
use crate::probes::{locale_at, stream_value_at, unit_name_at};
use crate::resources::faction_id_for_name;
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use std::cell::OnceCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use trace_data::stream::{emulated_list, entry_t, entry_v, get_stream, param_keys, value_at, Stream};
use trace_data::{KeyRef, Session, Value};

const OBJECTIVES: &str = "C_QuestLog.GetQuestObjectives";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ObjectiveKind {
    Item,
    Monster,
    Object,
    Reputation,
}

impl ObjectiveKind {
    /// The objective `type` the API reports; None for the types without an entity id.
    fn from_type(objective_type: Option<&Value>) -> Option<ObjectiveKind> {
        match objective_type?.as_str()? {
            "reputation" => Some(ObjectiveKind::Reputation),
            "item" => Some(ObjectiveKind::Item),
            "monster" => Some(ObjectiveKind::Monster),
            "object" => Some(ObjectiveKind::Object),
            _ => None,
        }
    }
}

/// One objective of one GetQuestObjectives sample, matched to an entity id.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectiveMatch {
    pub kind: ObjectiveKind,
    /// The name that matched: the objective text without its progress (and maybe its verb).
    pub name: String,
    pub text: String,
    /// npcID, objectID or itemID; the faction id for reputation objectives.
    pub id: f64,
    /// Reputation objectives only: the standing value required with the faction.
    pub value: Option<f64>,
    /// Position in the C_QuestLog.GetQuestObjectives result (0-based).
    pub index: usize,
    /// Matched by the objective's progress (see [`progress_matches`]), not by name; the merge
    /// gives these their map icon.
    pub progress: bool,
}

/// The map icon of a creature matched by its progress.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CreatureIcon {
    Talk,
    Event,
    Interact,
}

impl CreatureIcon {
    /// As TS writes it: `"talk"`, `"event"`, `"interact"`.
    pub fn name(self) -> &'static str {
        match self {
            CreatureIcon::Talk => "talk",
            CreatureIcon::Event => "event",
            CreatureIcon::Interact => "interact",
        }
    }
}

/// What the tracker's privacy filter replaces player names with (Core.SanitizeText).
pub const REDACTED_NAME: &str = "<name>";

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

#[derive(Clone, Copy, PartialEq)]
enum EvidenceKind {
    Item,
    Npc,
    Object,
}

/// Whether evidence wins over same-named alternatives for a quest (TS `preferredFor`).
#[derive(Clone, Copy)]
enum Preference {
    Never,
    /// An item GetLootSlotInfo flags as a quest item.
    Always,
    /// A unit seen while GetQuestID() reported this quest: a weak "which dialog was open".
    ForQuest(f64),
}

impl Preference {
    fn prefers(self, quest_id: f64) -> bool {
        match self {
            Preference::Never => false,
            Preference::Always => true,
            Preference::ForQuest(dialog_quest_id) => dialog_quest_id == quest_id,
        }
    }
}

struct Evidence {
    kind: EvidenceKind,
    /// `normalizeName(name)`, computed once instead of per comparison.
    normalized_name: String,
    id: f64,
    preference: Preference,
    /// The quest this item starts (GetLootSlotInfo). It ranks below same-named alternatives for
    /// that quest, but stays a valid fallback.
    starts_quest_id: Option<f64>,
    /// The quest whose turn-in window listed this item as required. Wins over all other evidence.
    required_for_quest_id: Option<f64>,
}

/// `name.trim().toLocaleLowerCase()`.
fn normalize_name(name: &str) -> String {
    js::trim(name).to_lowercase()
}

/// Removes `\d+` at the start of `s`; None without a digit.
fn strip_digits(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| &s[digits..])
}

fn trim_start_ws(s: &str) -> &str {
    s.trim_start_matches(js::is_whitespace)
}

fn trim_end_ws(s: &str) -> &str {
    s.trim_end_matches(js::is_whitespace)
}

/// `s.replace(/^\s*\d+\s*\/\s*\d+\s*/, "")`: the progress prefix of "0/8 Juvenile Vuldren slain".
fn strip_progress_prefix(s: &str) -> &str {
    let stripped = strip_digits(trim_start_ws(s))
        .and_then(|rest| trim_start_ws(rest).strip_prefix('/'))
        .and_then(|rest| strip_digits(trim_start_ws(rest)))
        .map(trim_start_ws);
    stripped.unwrap_or(s)
}

/// `s.replace(/\s*:\s*\d+\s*\/\s*\d+\s*$/, "")`: the progress suffix of "Anaya's Pendant: 0/1".
fn strip_progress_suffix(s: &str) -> &str {
    // A match holds no ':' after its own, so only the last colon can start one; the leftmost
    // match then starts at the whitespace before that colon.
    let Some(colon) = s.rfind(':') else { return s };
    let tail = strip_digits(trim_start_ws(&s[colon + 1..]))
        .and_then(|rest| trim_start_ws(rest).strip_prefix('/'))
        .and_then(|rest| strip_digits(trim_start_ws(rest)))
        .map(trim_start_ws);
    match tail {
        Some("") => trim_end_ws(&s[..colon]),
        _ => s,
    }
}

/// `s.replace(/\s+slain$/i, "")`.
fn strip_slain_suffix(s: &str) -> &str {
    const SLAIN: &str = "slain";
    // Non-unicode /i only folds ASCII letters into "slain".
    let Some(before) = s
        .len()
        .checked_sub(SLAIN.len())
        .filter(|&at| s.as_bytes()[at..].eq_ignore_ascii_case(SLAIN.as_bytes()))
        .map(|at| &s[..at])
    else {
        return s;
    };
    let trimmed = trim_end_ws(before);
    // \s+ needs at least one whitespace character.
    if trimmed.len() == before.len() {
        s
    } else {
        trimmed
    }
}

/// `s.replace(/\s+\S+ed$/i, "")`: the last word, when it ends in "ed" after at least one
/// character, together with the whitespace before it.
fn strip_trailing_past_tense_word(s: &str) -> &str {
    let Some(space) = s.rfind(js::is_whitespace) else { return s };
    let word_start = space + s[space..].chars().next().map_or(0, char::len_utf8);
    let word = &s.as_bytes()[word_start..];
    if word.len() > 2 && word[word.len() - 2..].eq_ignore_ascii_case(b"ed") {
        trim_end_ws(&s[..word_start])
    } else {
        s
    }
}

/// Standing thresholds as written in Questie's reputationObjective. Standings without an entry
/// (e.g. Neutral, hostile ones) are not exported.
const STANDING_VALUES: [(&str, f64); 4] = [("Friendly", 3000.0), ("Honored", 9000.0), ("Revered", 21000.0), ("Exalted", 42000.0)];

/// The (faction id, standing value) a reputation objective requires. Blizzard's
/// QUEST_FACTION_NEEDED is "%2$s / %3$s %1$s" (current standing / required standing + faction
/// name) and QUEST_FACTION_NEEDED_NOPROGRESS is "%2$s %1$s". The current standing depends on the
/// player, so only the required one is read.
fn parse_reputation_objective(text: &str) -> Option<(f64, f64)> {
    let required = text.find(" / ").map_or(text, |at| &text[at + 3..]);
    for (label, value) in STANDING_VALUES {
        // `toLocaleLowerCase().startsWith("<label> ")`: no other character lowercases to these
        // ASCII letters, so an ASCII-insensitive compare is the same.
        let starts = required.len() > label.len()
            && required.as_bytes()[..label.len()].eq_ignore_ascii_case(label.as_bytes())
            && required.as_bytes()[label.len()] == b' ';
        if starts {
            return faction_id_for_name(&required[label.len() + 1..]).map(|faction| (faction, value));
        }
    }
    None
}

/// The objective's text without its progress counter, in either the prefix ("0/1 Name") or
/// suffix ("Name: 0/1") layout.
pub(crate) fn strip_objective_progress(text: &str) -> &str {
    strip_progress_suffix(strip_progress_prefix(text))
}

/// The objective's name without its progress counter and, for kill objectives, without a
/// trailing " slain". enUS Classic writes monster/object progress as a prefix ("0/8 Juvenile
/// Vuldren slain", "0/1 Destroy the Demon Seed") and item progress as a suffix ("Anaya's
/// Pendant: 0/1"); both are stripped since only one can match. " slain" is only stripped for
/// monsters, so an item or object name ending in "slain" stays intact.
fn objective_name(text: &str, kind: ObjectiveKind) -> Option<String> {
    let without_suffix = strip_objective_progress(text);
    let without_kill_suffix = if kind == ObjectiveKind::Monster {
        strip_slain_suffix(without_suffix)
    } else {
        without_suffix
    };
    let trimmed = js::trim(without_kill_suffix);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// "slain" is only the most common kill verb: Blizzard also writes "0/6 Roiling Winds destroyed"
/// or "0/5 Sickly Gazelle cured". When the full name matches nothing, monster and object
/// objectives retry without a trailing past-tense word. Items are excluded: "Cured Ham".
fn name_without_trailing_verb(name: &str, kind: ObjectiveKind) -> Option<String> {
    if kind == ObjectiveKind::Item {
        return None;
    }
    let stripped = js::trim(strip_trailing_past_tense_word(name));
    (!stripped.is_empty() && stripped != name).then(|| stripped.to_owned())
}

/// `GetQuestID()` at or before `t`. Unlike `probes::quest_id_at`, NaN counts as a quest id.
fn quest_id_at(session: &Session, t: f64) -> Option<f64> {
    stream_value_at(session, "GetQuestID", &[], t).and_then(Value::as_num).filter(|&id| id != 0.0)
}

fn item_evidence(name: &str, id: f64, preference: Preference, starts_quest_id: Option<f64>, required_for_quest_id: Option<f64>) -> Evidence {
    Evidence {
        kind: EvidenceKind::Item,
        normalized_name: normalize_name(name),
        id,
        preference,
        starts_quest_id,
        required_for_quest_id,
    }
}

fn collect_loot_evidence(session: &Session) -> Vec<Evidence> {
    let Some(link_streams) = session.function("GetLootSlotLink") else {
        return Vec::new();
    };

    // Older traces store both as one flat stream, newer ones as streams keyed by loot slot.
    // Keyed streams are paired by slot: filtering each root separately would shift info from
    // another slot onto links without samples.
    let info_root = session.function("GetLootSlotInfo");
    let groups: Vec<(Stream, Stream)> = match link_streams.as_array() {
        Some(links) => vec![(links, info_root.and_then(Value::as_array).unwrap_or(&[]))],
        None => param_keys(link_streams)
            .iter()
            .map(|slot| {
                let links = get_stream(session, "GetLootSlotLink", &[KeyRef::Str(slot)]).unwrap_or(&[]);
                let infos = match info_root {
                    Some(root) if !root.is_array() => get_stream(session, "GetLootSlotInfo", &[KeyRef::Str(slot)]).unwrap_or(&[]),
                    _ => &[],
                };
                (links, infos)
            })
            .filter(|(links, _)| !links.is_empty())
            .collect(),
    };

    let mut evidence = Vec::new();
    for (links, infos) in groups {
        for link_entry in links {
            let Some(parsed) = entry_v(link_entry).and_then(Value::as_str).and_then(|link| parse_item_link(Some(link))) else {
                continue;
            };
            // GetLootSlotInfo returns (icon, name, quantity, currencyID, quality, locked,
            // isQuestItem, questID, isActive); questID is the quest the item starts.
            let info = if infos.is_empty() {
                None
            } else {
                emulated_list(value_at(infos, entry_t(link_entry)))
            };
            let info_value = |index: usize| info.as_ref().and_then(|info| info.get(index).copied().flatten());
            let is_quest_item = info_value(6).and_then(Value::as_bool) == Some(true);
            let starts_quest_id = info_value(7).and_then(Value::as_num).filter(|&id| id != 0.0);
            let preference = if is_quest_item { Preference::Always } else { Preference::Never };
            evidence.push(item_evidence(parsed.name, parsed.item_id, preference, starts_quest_id, None));
        }
    }
    evidence
}

/// Entries of the streams of `function_name` keyed by index under `prefix`, e.g.
/// GetMerchantItemLink[index] or GetQuestItemLink.required[index].
fn link_entries_by_index<'v, 'a>(session: &Session<'v, 'a>, function_name: &str, prefix: &[&str]) -> Vec<&'v Value<'a>> {
    let mut root = session.function(function_name);
    for &key in prefix {
        root = root.filter(|node| !node.is_array()).and_then(|node| node.get(key));
    }
    let Some(root) = root.and_then(Value::as_object) else { return Vec::new() };
    // getStream(session, functionName, ...prefix, index) is the value under each key, when it
    // is a leaf stream.
    root.entries().filter_map(|(_, node)| node.as_array()).flatten().collect()
}

/// Required items of a quest's turn-in window (attributed to the quest from GetQuestID) and
/// items a merchant sells, e.g. vendor-bought objectives like Empty Vial.
fn collect_link_evidence(session: &Session) -> Vec<Evidence> {
    let mut evidence = Vec::new();
    for entry in link_entries_by_index(session, "GetQuestItemLink", &["required"]) {
        let Some(parsed) = entry_v(entry).and_then(Value::as_str).and_then(|link| parse_item_link(Some(link))) else {
            continue;
        };
        let required_for = quest_id_at(session, entry_t(entry));
        evidence.push(item_evidence(parsed.name, parsed.item_id, Preference::Never, None, required_for));
    }
    for entry in link_entries_by_index(session, "GetMerchantItemLink", &[]) {
        let Some(parsed) = entry_v(entry).and_then(Value::as_str).and_then(|link| parse_item_link(Some(link))) else {
            continue;
        };
        evidence.push(item_evidence(parsed.name, parsed.item_id, Preference::Never, None, None));
    }
    evidence
}

/// Normalized names of the NPCs the player targeted or talked to in the session.
pub(crate) fn observed_npc_names(session: &Session) -> HashSet<String> {
    collect_unit_evidence(session)
        .into_iter()
        .filter(|evidence| evidence.kind == EvidenceKind::Npc)
        .map(|evidence| evidence.normalized_name)
        .collect()
}

/// Whether a monster objective's text names one of `npc_names`, also without a trailing
/// past-tense verb.
pub(crate) fn monster_objective_names_npc(npc_names: &HashSet<String>, text: &str) -> bool {
    let Some(name) = objective_name(text, ObjectiveKind::Monster) else {
        return false;
    };
    let short_name = name_without_trailing_verb(&name, ObjectiveKind::Monster);
    npc_names.contains(&normalize_name(&name)) || short_name.is_some_and(|short| npc_names.contains(&normalize_name(&short)))
}

const UNIT_EVIDENCE_TOKENS: [&str; 3] = ["target", "npc", "questnpc"];

fn collect_unit_evidence(session: &Session) -> Vec<Evidence> {
    let mut evidence = Vec::new();
    for token in UNIT_EVIDENCE_TOKENS {
        let Some(guid_stream) = get_stream(session, "UnitGUID", &[KeyRef::Str(token)]) else {
            continue;
        };
        for entry in guid_stream {
            let Some(guid) = entry_v(entry).and_then(Value::as_str) else { continue };
            let parsed = parse_guid(Some(guid));
            let kind = match parsed.kind {
                GuidKind::Npc => EvidenceKind::Npc,
                GuidKind::Object => EvidenceKind::Object,
                _ => continue,
            };
            let Some(id) = parsed.id.filter(|&id| id != 0.0) else { continue };
            let t = entry_t(entry);
            let Some(name) = unit_name_at(session, token, t) else { continue };
            let preference = quest_id_at(session, t).map_or(Preference::Never, Preference::ForQuest);
            evidence.push(Evidence {
                kind,
                normalized_name: normalize_name(&name),
                id,
                preference,
                starts_quest_id: None,
                required_for_quest_id: None,
            });
        }
    }
    evidence
}

/// The best evidence with exactly the objective's normalized name, ranked: items the quest's
/// turn-in window requires, then preferred evidence, then other evidence, then items that start
/// the quest (some quests ask to bring back the item that started them). Remaining ties go to
/// the lowest id.
fn candidate_for_objective(kind: ObjectiveKind, name: &str, evidence: &[Evidence], quest_id: f64) -> Option<f64> {
    let evidence_kind = match kind {
        ObjectiveKind::Item => EvidenceKind::Item,
        ObjectiveKind::Monster => EvidenceKind::Npc,
        ObjectiveKind::Object => EvidenceKind::Object,
        // Matched to a faction by its text, never to evidence.
        ObjectiveKind::Reputation => return None,
    };
    let wanted_name = normalize_name(name);
    let mut best: Option<(f64, u8)> = None;
    for item in evidence {
        if item.kind != evidence_kind || item.normalized_name != wanted_name {
            continue;
        }
        let rank = if item.required_for_quest_id == Some(quest_id) {
            3
        } else if item.preference.prefers(quest_id) {
            2
        } else if item.starts_quest_id == Some(quest_id) {
            0
        } else {
            1
        };
        if best.is_none_or(|(best_id, best_rank)| rank > best_rank || (rank == best_rank && item.id < best_id)) {
            best = Some((item.id, rank));
        }
    }
    best.map(|(id, _)| id)
}

// Progress matches: "monster" objectives whose text names no NPC exactly, e.g. "0/1 Pinto Horse"
// (the NPC is "Pinto"), "0/1 Speak with Elrick and learn more" or "0/5 Kodos Tamed" (two "Tamed
// Kodo" NPCs). Each time such an objective progresses, the NPC the player interacted with since its
// previous sample - targeted, talked to - whose name shares the most words with the text made it
// progress. On real traces that NPC is the target within a few seconds before a kill or click, but
// up to a minute before a talk objective completes, as the conversation comes right after the quest
// was accepted; WINDOW_SECONDS bounds it when samples are far apart. The mouse is not an interaction, so NPCs only under it never count. An NPC whose
// full name (two or more words) the text has counts when seen any time before the progress ("Listen
// to Rathiril Sunlance": he speaks for a while after giving the quest). Every NPC that made an
// objective progress is kept; several of them are one objective credited by several NPCs. The
// merge gives these matches their map icon.

/// Unit tokens of an interaction: the mouse over an NPC is none.
const INTERACTION_TOKENS: [&str; 3] = ["target", "npc", "questnpc"];
/// How long (seconds) before the previous objective sample an interaction still counts: both are
/// recorded in the same moment.
const PREVIOUS_SAMPLE_SLACK_SECONDS: f64 = 1.0;
/// How long (seconds) after the progress an interaction still counts: the dialog token is sampled
/// in the same moment.
const PROGRESS_SLACK_SECONDS: f64 = 1.0;
/// Longest time (seconds) between an interaction and the progress it made.
const WINDOW_SECONDS: f64 = 120.0;
const NAME_STOPWORDS: [&str; 3] = ["the", "of", "and"];

/// Whether `s` starts with `prefix`, ASCII letters in either case. The TS patterns are ASCII
/// under a non-unicode /i, where no other character folds to an ASCII letter, so this is exact.
fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Whether `s` ends with whitespace followed by `word` (`/\s<word>$/i`).
fn ends_with_whitespace_and(s: &str, word: &str) -> bool {
    s.len() > word.len()
        && s.as_bytes()[s.len() - word.len()..].eq_ignore_ascii_case(word.as_bytes())
        && s[..s.len() - word.len()].chars().next_back().is_some_and(js::is_whitespace)
}

/// Whether `s` has whitespace, `word`, then whitespace or its end (`/\s<word>(\s|$)/i`).
fn has_whitespace_word(s: &str, word: &str) -> bool {
    s.char_indices().any(|(at, c)| {
        let rest = &s[at + c.len_utf8()..];
        js::is_whitespace(c) && starts_with_ascii_ci(rest, word) && rest[word.len()..].chars().next().is_none_or(js::is_whitespace)
    })
}

/// The map icon of a talk objective (`TALK_OBJECTIVES`), or None when the objective text is no
/// talk objective: `/^listen to /i` is an event, `/^(speak|talk) (with|to) |^report (back )?to
/// |^meet |^return to |\smet(\s|$)|^(obtain|receive|recieve) instructions from /i` a talk.
pub(crate) fn talk_objective_icon(name: &str) -> Option<CreatureIcon> {
    if starts_with_ascii_ci(name, "listen to ") {
        return Some(CreatureIcon::Event);
    }
    const TALK_PREFIXES: [&str; 11] = [
        "speak with ",
        "speak to ",
        "talk with ",
        "talk to ",
        "report to ",
        "report back to ",
        "meet ",
        "return to ",
        "obtain instructions from ",
        "receive instructions from ",
        "recieve instructions from ",
    ];
    let talk = has_whitespace_word(name, "met") || TALK_PREFIXES.iter().any(|prefix| starts_with_ascii_ci(name, prefix));
    talk.then_some(CreatureIcon::Talk)
}

/// Kill objectives, which keep Questie's default kill icon:
/// `/^(kill|slay|destroy|defeat) |\s(slain|killed|destroyed|defeated)$/i`.
fn is_kill_objective(name: &str) -> bool {
    ["kill ", "slay ", "destroy ", "defeat "]
        .iter()
        .any(|prefix| starts_with_ascii_ci(name, prefix))
        || ["slain", "killed", "destroyed", "defeated"]
            .iter()
            .any(|word| ends_with_whitespace_and(name, word))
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

/// `/[^\p{L}'-]+/u`: what separates the words of a name.
static WORD_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}'-]+").expect("a valid pattern"));

/// The words of a name or text: lowercased, at least three UTF-16 units long, stopwords left out,
/// and without a plural "s" ("Kodos" is "kodo").
fn name_words(text: &str) -> Vec<String> {
    WORD_SEPARATOR
        .split(&text.to_lowercase())
        .filter(|word| word.encode_utf16().count() >= 3 && !NAME_STOPWORDS.contains(word))
        .map(|word| match word.strip_suffix('s') {
            Some(singular) if word.encode_utf16().count() > 3 && !word.ends_with("ss") => singular.to_owned(),
            _ => word.to_owned(),
        })
        .collect()
}

/// An NPC the player interacted with, with when it was recorded.
struct NpcSighting {
    id: f64,
    name: String,
    t: f64,
    /// Whether it was the target, which wins over the dialog tokens on a tie.
    targeted: bool,
    words: Vec<String>,
    /// The name's words joined by spaces, padded with one: what a text containing the full name
    /// contains.
    phrase: String,
}

/// Every NPC the player interacted with in the session, by time (in token order at the same
/// time). Every trace entry has a time; one without could not be placed, so it is left out.
fn npc_sightings(session: &Session) -> Vec<NpcSighting> {
    let mut sightings = Vec::new();
    for token in INTERACTION_TOKENS {
        for entry in get_stream(session, "UnitGUID", &[KeyRef::Str(token)]).unwrap_or(&[]) {
            let Some(guid) = entry_v(entry).and_then(Value::as_str) else { continue };
            let parsed = parse_guid(Some(guid));
            let Some(id) = parsed.id.filter(|&id| id != 0.0 && !id.is_nan()) else {
                continue;
            };
            if parsed.kind != GuidKind::Npc {
                continue;
            }
            let t = entry_t(entry);
            let Some(name) = unit_name_at(session, token, t).filter(|name| !name.is_empty() && !t.is_nan()) else {
                continue;
            };
            let words = name_words(&name);
            let phrase = format!(" {} ", words.join(" "));
            sightings.push(NpcSighting {
                id,
                name,
                t,
                targeted: token == "target",
                words,
                phrase,
            });
        }
    }
    // Stable, as JS sorts: without NaN, partial_cmp is a total order.
    sightings.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(Ordering::Equal));
    sightings
}

/// Index of the first sighting at or after `t` (TS `firstAtOrAfter`).
fn first_at_or_after(sightings: &[NpcSighting], t: f64) -> usize {
    sightings.partition_point(|sighting| sighting.t < t)
}

/// The NPC with the longest name of two or more words that the text (`text_phrase`, its words
/// padded like [`NpcSighting::phrase`]) has in full, among the sightings up to `until`; of NPCs
/// sharing that name, the one seen last. One-word names ("Peasant", "Guard") are too generic to be
/// matched outside the progress window.
fn npc_named_in<'s>(sightings: &'s [NpcSighting], text_phrase: &str, until: f64) -> Option<&'s NpcSighting> {
    // (sighting, its phrase's length in UTF-16 units)
    let mut best: Option<(&NpcSighting, usize)> = None;
    // `until + Number.EPSILON`, which is `until` itself from 1 up.
    for sighting in &sightings[..first_at_or_after(sightings, until + f64::EPSILON)] {
        if sighting.words.len() < 2 || !text_phrase.contains(&sighting.phrase) {
            continue;
        }
        let length = sighting.phrase.encode_utf16().count();
        if best.is_none_or(|(_, best_length)| length >= best_length) {
            best = Some((sighting, length));
        }
    }
    best.map(|(sighting, _)| sighting)
}

/// The NPC seen between `from` and `to` whose name shares the most words with the text; on ties
/// the target, then the latest.
fn progress_partner<'s>(sightings: &'s [NpcSighting], text_words: &HashSet<String>, from: f64, to: f64) -> Option<&'s NpcSighting> {
    let mut best: Option<(&NpcSighting, usize)> = None;
    for sighting in sightings[first_at_or_after(sightings, from)..].iter().take_while(|sighting| sighting.t <= to) {
        let shared: HashSet<&String> = sighting.words.iter().filter(|word| text_words.contains(*word)).collect();
        let score = shared.len();
        if score == 0 {
            continue;
        }
        let better = match best {
            Some((best, best_score)) if score == best_score => {
                if sighting.targeted != best.targeted {
                    sighting.targeted
                } else {
                    sighting.t >= best.t
                }
            }
            Some((_, best_score)) => score > best_score,
            None => true,
        };
        if better {
            best = Some((sighting, score));
        }
    }
    best.map(|(sighting, _)| sighting)
}

/// An NPC that made a monster objective progress.
struct ProgressMatch {
    id: f64,
    name: String,
}

/// Per monster objective of one quest's objective stream (by its text without progress), the NPCs
/// that made it progress. Objectives `matched_by_name` names exactly are skipped: their NPC is
/// known.
fn progress_matches(
    session: &Session,
    stream: &[Value],
    sightings: &OnceCell<Vec<NpcSighting>>,
    matched_by_name: impl Fn(&str) -> bool,
) -> HashMap<String, Vec<ProgressMatch>> {
    let mut matches: HashMap<String, Vec<ProgressMatch>> = HashMap::new();
    // Objective text -> (fulfilled, t) of its previous sample.
    let mut previous: HashMap<String, (f64, f64)> = HashMap::new();
    // Objective text -> whether it is matched by name, decided by its first sample.
    let mut skipped: HashMap<String, bool> = HashMap::new();
    for entry in stream {
        let t = entry_t(entry);
        if locale_at(session, t).is_some_and(|locale| locale != "enUS") {
            continue;
        }
        for objective in emulated_list(entry_v(entry)).unwrap_or_default().into_iter().flatten() {
            if objective.as_object().is_none() || objective.get("type").and_then(Value::as_str) != Some("monster") {
                continue;
            }
            let Some(text) = objective.get("text").and_then(Value::as_str).filter(|text| !text.contains(REDACTED_NAME)) else {
                continue;
            };
            let name = js::trim(strip_objective_progress(text));
            if name.is_empty() {
                continue;
            }
            if *skipped.entry(name.to_owned()).or_insert_with(|| matched_by_name(text)) {
                continue;
            }

            let finished = objective.get("finished").and_then(Value::as_bool) == Some(true);
            let fulfilled = objective
                .get("numFulfilled")
                .and_then(Value::as_num)
                .unwrap_or(if finished { 1.0 } else { 0.0 });
            let before = previous.insert(name.to_owned(), (fulfilled, t));
            let Some((before_fulfilled, before_t)) = before else { continue };
            if fulfilled <= before_fulfilled {
                continue;
            }

            let sightings = sightings.get_or_init(|| npc_sightings(session));
            let words = name_words(name);
            let until = t + PROGRESS_SLACK_SECONDS;
            let from = js::max(&[before_t - PREVIOUS_SAMPLE_SLACK_SECONDS, t - WINDOW_SECONDS]);
            let partner = npc_named_in(sightings, &format!(" {} ", words.join(" ")), until)
                .or_else(|| progress_partner(sightings, &words.into_iter().collect(), from, until));
            let Some(partner) = partner else { continue };
            let found = matches.entry(name.to_owned()).or_default();
            if !found.iter().any(|known| known.id == partner.id) {
                found.push(ProgressMatch {
                    id: partner.id,
                    name: partner.name.clone(),
                });
            }
        }
    }
    matches
}

/// Whether a monster objective's text names an NPC of `evidence`, also without a trailing
/// past-tense verb.
fn monster_matched_by_name(text: &str, evidence: &[Evidence], quest_id: f64) -> bool {
    let Some(name) = objective_name(text, ObjectiveKind::Monster) else {
        return false;
    };
    if candidate_for_objective(ObjectiveKind::Monster, &name, evidence, quest_id).is_some() {
        return true;
    }
    name_without_trailing_verb(&name, ObjectiveKind::Monster)
        .is_some_and(|short_name| candidate_for_objective(ObjectiveKind::Monster, &short_name, evidence, quest_id).is_some())
}

pub fn observe(session: &Session) -> Vec<Observation<Vec<ObjectiveMatch>>> {
    let mut observations = Vec::new();
    let Some(objectives_root) = session.function(OBJECTIVES).filter(|root| !root.is_array()) else {
        return observations;
    };
    // TS collects the evidence before this check; it is pure, so collecting after is the same.
    let item_evidence: Vec<Evidence> = collect_loot_evidence(session).into_iter().chain(collect_link_evidence(session)).collect();
    let unit_evidence = collect_unit_evidence(session);
    // Every NPC the player interacted with, collected once, when a monster objective first
    // progresses.
    let sightings = OnceCell::new();

    for quest_id_key in param_keys(objectives_root) {
        let quest_id = js::number(&quest_id_key);
        if !quest_id.is_finite() {
            continue;
        }
        let stream = get_stream(session, OBJECTIVES, &[KeyRef::Str(&quest_id_key)]).unwrap_or(&[]);
        let npc_progress = progress_matches(session, stream, &sightings, |text| monster_matched_by_name(text, &unit_evidence, quest_id));
        for entry in stream {
            let t = entry_t(entry);
            // Older traces may not contain GetLocale: no locale is the legacy enUS default.
            if locale_at(session, t).is_some_and(|locale| locale != "enUS") {
                continue;
            }

            // Unfiltered, so positions keep matching the API's objective indices.
            let objective_list = emulated_list(entry_v(entry)).unwrap_or_default();
            let mut matches = Vec::new();
            for (index, objective) in objective_list.into_iter().enumerate() {
                let Some(objective) = objective.filter(|o| o.as_object().is_some()) else {
                    continue;
                };
                let kind = ObjectiveKind::from_type(objective.get("type"));
                let text = objective.get("text").and_then(Value::as_str).filter(|text| !text.is_empty());
                if kind == Some(ObjectiveKind::Reputation) {
                    if let Some((text, (faction, value))) = text.and_then(|text| Some((text, parse_reputation_objective(text)?))) {
                        matches.push(ObjectiveMatch {
                            kind: ObjectiveKind::Reputation,
                            name: text.to_owned(),
                            text: text.to_owned(),
                            id: faction,
                            value: Some(value),
                            index,
                            progress: false,
                        });
                    }
                    continue;
                }
                let (Some(kind), Some(text)) = (kind, text) else { continue };
                let Some(name) = objective_name(text, kind) else { continue };

                let source = if kind == ObjectiveKind::Item { &item_evidence } else { &unit_evidence };
                if let Some(id) = candidate_for_objective(kind, &name, source, quest_id) {
                    matches.push(ObjectiveMatch {
                        kind,
                        name,
                        text: text.to_owned(),
                        id,
                        value: None,
                        index,
                        progress: false,
                    });
                    continue;
                }
                let short_name = name_without_trailing_verb(&name, kind);
                let short_match = short_name.and_then(|short_name| Some((candidate_for_objective(kind, &short_name, source, quest_id)?, short_name)));
                if let Some((id, short_name)) = short_match {
                    matches.push(ObjectiveMatch {
                        kind,
                        name: short_name,
                        text: text.to_owned(),
                        id,
                        value: None,
                        index,
                        progress: false,
                    });
                    continue;
                }
                if kind != ObjectiveKind::Monster {
                    continue;
                }
                for progress in npc_progress.get(js::trim(strip_objective_progress(text))).into_iter().flatten() {
                    matches.push(ObjectiveMatch {
                        kind,
                        name: progress.name.clone(),
                        text: text.to_owned(),
                        id: progress.id,
                        value: None,
                        index,
                        progress: true,
                    });
                }
            }

            if !matches.is_empty() {
                observations.push(Observation::new(quest_id as i64, matches, Confidence::Low, t));
            }
        }
    }
    observations
}

/// What the merge needs of a match: which objective (kind and position) and which id, and for the
/// kill credits of monster objectives, the matched name and the text of a progress match.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectiveSlot {
    pub kind: ObjectiveKind,
    pub index: usize,
    pub id: Num,
    /// Reputation objectives only: the standing value.
    pub value: Option<Num>,
    /// Monster objectives: the matched name, which the kill credit review lists; empty for the
    /// other kinds.
    pub name: String,
    /// Matched by the objective's progress: how (see [`Progress`]).
    pub progress: Option<Progress>,
}

/// How a slot was matched by its objective's progress.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Progress {
    /// The objective's text without progress, which gives the match its map icon. Kept without
    /// progress so a session's samples of one objective make one slot.
    pub text: String,
    /// The NPC is only named partly after what the objective did (see
    /// `progress_match_strength`), so it must explain more of the completions.
    pub weak: bool,
}

impl ObjectiveMatch {
    /// The match's slot; None for a progress match whose NPC cannot be what the objective is about
    /// (TS skips those in the merge, by their text and NPC name alone, so the fold drops them here).
    pub fn slot(&self) -> Option<ObjectiveSlot> {
        let progress = if self.progress {
            let strength = progress_match_strength(&self.text, &self.name)?;
            Some(Progress {
                text: js::trim(strip_objective_progress(&self.text)).to_owned(),
                weak: strength == MatchStrength::Weak,
            })
        } else {
            None
        };
        Some(ObjectiveSlot {
            kind: self.kind,
            index: self.index,
            id: Num(self.id),
            value: self.value.map(Num),
            name: if self.kind == ObjectiveKind::Monster {
                self.name.clone()
            } else {
                String::new()
            },
            progress,
        })
    }
}

/// Words of an objective text that are the done action, when last or followed by a preposition
/// ("Kodos Tamed", "Pouch thrown into the sea"): `/(ed|slain|awoken|...|struck|thrown)$/i`.
/// Elsewhere such a word is an adjective ("the Striped Frostsaber").
const PARTICIPLE_ENDINGS: [&str; 20] = [
    "ed", "slain", "awoken", "found", "met", "told", "fed", "taken", "given", "done", "seen", "beaten", "broken", "frozen", "stolen", "torn", "chosen",
    "shown", "struck", "thrown",
];

/// A word after an article is a noun, not the done action: "Bring the Seed to Tharnariun".
const ARTICLES: [&str; 3] = ["the", "a", "an"];
const PREPOSITIONS: [&str; 16] = [
    "to", "on", "onto", "into", "in", "at", "with", "by", "from", "for", "behind", "under", "near", "over", "inside", "upon",
];
/// Share of the completions of its objective an NPC named only partly after what was done must
/// explain.
const PARTLY_NAMED_MIN_EXPLAINED: f64 = 0.5;

fn is_participle(word: &str) -> bool {
    PARTICIPLE_ENDINGS
        .iter()
        .any(|ending| word.len() >= ending.len() && word.as_bytes()[word.len() - ending.len()..].eq_ignore_ascii_case(ending.as_bytes()))
}

/// The merge's words of a text: lower-case words of three or more letters, without stopwords, a
/// possessive "'s" and a plural "s".
fn merge_words(text: &str) -> Vec<String> {
    WORD_SEPARATOR
        .split(&text.to_lowercase())
        .map(|word| word.strip_suffix("'s").unwrap_or(word))
        .filter(|word| word.encode_utf16().count() >= 3 && !NAME_STOPWORDS.contains(word))
        .map(|word| match word.strip_suffix('s') {
            Some(singular) if word.encode_utf16().count() > 3 && !word.ends_with("ss") => singular.to_owned(),
            _ => word.to_owned(),
        })
        .collect()
}

/// The words of an objective text without progress, as `name.split(/\s+/)` gives them (the text
/// is trimmed, so no part is empty).
fn text_parts(text: &str) -> Vec<&str> {
    js::trim(strip_objective_progress(text))
        .split(js::is_whitespace)
        .filter(|part| !part.is_empty())
        .collect()
}

/// The position of the done action among `parts`: the first done word after the first word, not
/// after an article, and last or followed by a preposition.
fn done_index(parts: &[&str]) -> Option<usize> {
    (1..parts.len()).find(|&at| {
        !ARTICLES.contains(&parts[at - 1].to_lowercase().as_str())
            && is_participle(parts[at])
            && (at == parts.len() - 1 || PREPOSITIONS.contains(&parts[at + 1].to_lowercase().as_str()))
    })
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

/// How well the NPC a progress match names can be what the objective is about (TS
/// `"strong" | "weak" | false`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MatchStrength {
    /// Its name says so.
    Strong,
    /// It only might: named only partly after what the objective did.
    Weak,
}

/// TS merge `progressMatchStrength`: whether the NPC a progress match names can be what the
/// objective is about; None when not. The observer takes the NPC interacted with that shares most
/// name words with the text, which can be one only standing near the real target ("Tarantula Egg
/// destroyed" while a Greater Tarantula was targeted). So at least half of the NPC's name must be in
/// the text, or its last word, which is the name after a title ("Confront Lorthuna" for High
/// Priestess Lorthuna). In a text naming a thing and what was done to it ("<thing> <done>
/// [to/on/with ...]"), the NPC must be the thing (its last word is in the NPC's name) or be named in
/// full after what was done ("Poultice Delivered to Maruke"). An NPC whose name only starts with the
/// words after it is weak: "to Enho" names Enho Runehoof, but "to Dun Garok" names a place Dun Garok
/// Mountaineers stand at; only how many completions it explains tells them apart.
fn progress_match_strength(text: &str, npc_name: &str) -> Option<MatchStrength> {
    let name = js::trim(strip_objective_progress(text));
    let text_words: HashSet<String> = merge_words(name).into_iter().collect();
    let npc_name_words = merge_words(npc_name);
    let npc_words: HashSet<&String> = npc_name_words.iter().collect();
    let last_name_word = npc_name_words.last()?;
    let shared = npc_words.iter().filter(|word| text_words.contains(**word)).count();
    if shared * 2 < npc_words.len() && !text_words.contains(last_name_word) {
        return None;
    }
    // `name.split(/\s+/)`: the name is trimmed, so no part is empty.
    let parts: Vec<&str> = name.split(js::is_whitespace).filter(|part| !part.is_empty()).collect();
    let Some(done) = done_index(&parts) else {
        return Some(MatchStrength::Strong);
    };
    if merge_words(&parts[..done].join(" ")).last().is_some_and(|thing| npc_words.contains(thing)) {
        return Some(MatchStrength::Strong);
    }
    let after = merge_words(&parts[done + 1..].join(" "));
    if format!(" {} ", after.join(" ")).contains(&format!(" {} ", npc_name_words.join(" "))) {
        return Some(MatchStrength::Strong);
    }
    let starts_with_after =
        !after.is_empty() && after.len() < npc_name_words.len() && after.iter().zip(&npc_name_words).all(|(word, name_word)| word == name_word);
    starts_with_after.then_some(MatchStrength::Weak)
}

/// One session's observations reduced to what the merge reads: per quest, each slot once (the
/// merge counts sessions per slot, so a slot seen again in the same session adds nothing), in
/// the order first seen, which gives a candidate the name of its first match. The merge takes an
/// objective's text from its last progress match, so an index whose last progress slot was first
/// seen before another of its progress slots gets it again at the end (a text that came back:
/// A, B, A must read A). All `observations` must come from one session.
pub fn per_session(observations: Vec<Observation<Vec<ObjectiveMatch>>>) -> Vec<Observation<Vec<ObjectiveSlot>>> {
    let mut by_quest: IndexMap<i64, SessionSlots> = IndexMap::new();
    for observation in observations {
        let quest = by_quest.entry(observation.entity_id).or_insert_with(|| SessionSlots {
            first: observation.clone().map(|_| ()),
            seen: IndexSet::new(),
            last_progress: IndexMap::new(),
        });
        for slot in observation.value.iter().filter_map(ObjectiveMatch::slot) {
            let (index, progressed) = (slot.index, slot.progress.is_some());
            let (position, _) = quest.seen.insert_full(slot);
            if progressed {
                quest.last_progress.insert(index, position);
            }
        }
    }
    by_quest
        .into_values()
        .map(|SessionSlots { first, seen, last_progress }| {
            let mut slots: Vec<ObjectiveSlot> = seen.into_iter().collect();
            let came_back: Vec<ObjectiveSlot> = last_progress
                .into_iter()
                .filter(|&(index, position)| slots[position + 1..].iter().any(|slot| slot.index == index && slot.progress.is_some()))
                .map(|(_, position)| slots[position].clone())
                .collect();
            slots.extend(came_back);
            first.map(|()| slots)
        })
        .collect()
}

/// One quest's slots in one session, as per_session gathers them.
struct SessionSlots {
    /// The quest's first observation, whose session, time and confidence the result keeps.
    first: Observation<()>,
    /// In the order first seen.
    seen: IndexSet<ObjectiveSlot>,
    /// Objective index -> the position in `seen` of the progress slot seen there last.
    last_progress: IndexMap<usize, usize>,
}

/// Share of the contributors who completed an objective that its progress matches must account
/// for. Below it, the NPC was only by chance the one targeted (92872: 3 of 234 had a Stromgarde
/// Cavalryman targeted when they threw the pouch), or the objective is an event few happen to have
/// a target for.
const PROGRESS_MIN_EXPLAINED: f64 = 0.2;
/// Contributors a progress-matched objective needs when how many completed it is not known.
const PROGRESS_MIN_CONTRIBUTORS: usize = 5;

/// Share of the most common NPC's contributors an NPC needs to be part of a kill credit. A stopgap:
/// an NPC targeted right after the one that made the objective progress is sometimes taken for it,
/// and rare NPCs that do credit the objective are left out with them.
const KILL_CREDIT_MIN_SHARE: f64 = 0.25;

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
    sessions: HashSet<SessionId>,
    contributors: HashSet<ContributorId>,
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
    /// objective's words than others, and ones below a quarter of the most common one's
    /// contributors, are, most contributors first.
    dropped: Candidates,
}

/// TS `progressCandidates`: the creatures of `candidates`, matched by an objective's progress alone,
/// that are what it is about, and those left out. None when those left explain too few completions.
/// `completed` are the contributors who completed the objective, when known.
fn progress_candidates(mut candidates: Candidates, text: &str, completed: Option<usize>) -> Option<ProgressCandidates> {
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
    ranked.sort_by(by_contributors);
    let most = ranked[0].1.contributors.len() as f64;
    // Ranked by contributors, so the NPCs kept come first.
    let kept_count = ranked
        .iter()
        .take_while(|(_, candidate)| candidate.contributors.len() as f64 >= most * KILL_CREDIT_MIN_SHARE)
        .count();
    let mut dropped = ranked.split_off(kept_count);
    let kept = ranked;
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
                sessions: HashSet::new(),
                contributors: HashSet::new(),
            });
            if objective.progress.is_some() {
                candidate.progressed = true;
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
        let exact: Candidates = candidates.iter().filter(|(_, candidate)| candidate.exact).cloned().collect();
        let progressed: Candidates = candidates.into_iter().filter(|(_, candidate)| candidate.progressed).collect();
        let progressed = progress_candidates(progressed, text, completions.get(text).copied());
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
    use crate::test_support::{packed, session_json, stream, with_session};
    use serde_json::{json, Value as Json};

    const ITEM_LINK: &str = "|Hitem:750::::::::1::::::::::|h[Tough Wolf Meat]|h[|r";

    fn observed(functions: Json) -> Vec<Observation<Vec<ObjectiveMatch>>> {
        with_session(&session_json(functions, vec![]), observe)
    }

    /// The matches of the first observation.
    fn first_matches(functions: Json) -> Vec<ObjectiveMatch> {
        observed(functions).into_iter().next().expect("an observation").value
    }

    fn first_id(functions: Json) -> f64 {
        first_matches(functions)[0].id
    }

    fn matched(kind: ObjectiveKind, name: &str, text: &str, id: f64, index: usize) -> ObjectiveMatch {
        ObjectiveMatch {
            kind,
            name: name.to_owned(),
            text: text.to_owned(),
            id,
            value: None,
            index,
            progress: false,
        }
    }

    /// A match by the objective's progress.
    fn by_progress(name: &str, text: &str, id: f64, index: usize) -> ObjectiveMatch {
        ObjectiveMatch {
            progress: true,
            ..matched(ObjectiveKind::Monster, name, text, id, index)
        }
    }

    /// One sample of a monster objective with `done` of `required` before `text`.
    fn step(text: &str, done: u32, required: u32) -> Json {
        json!({ "type": "monster", "text": format!("{done}/{required} {text}"), "finished": done == required, "numFulfilled": done, "numRequired": required })
    }

    /// An NPC interacted with: (t, npc id, name, unit token).
    type Unit<'a> = (f64, u32, &'a str, &'a str);

    /// Quest 33's objective `text` goes from 0/1 at t=5 to 1/1 at t=20 (or through `samples`, one
    /// every 15 seconds from t=5); `units` are the NPCs interacted with.
    fn progress_session(text: &str, units: &[Unit], samples: Option<Vec<Json>>) -> Json {
        let samples = samples.unwrap_or_else(|| vec![step(text, 0, 1), step(text, 1, 1)]);
        let mut tokens: Vec<&str> = Vec::new();
        for &(_, _, _, token) in units {
            if !tokens.contains(&token) {
                tokens.push(token);
            }
        }
        let of_token = |token: &str| -> Vec<&Unit> { units.iter().filter(|unit| unit.3 == token).collect() };
        let guids: serde_json::Map<String, Json> = tokens
            .iter()
            .map(|&token| {
                (
                    token.to_owned(),
                    stream(
                        of_token(token)
                            .into_iter()
                            .map(|&(t, id, _, _)| (t, json!(format!("Creature-0-5208-0-7-{id}-000123")))),
                    ),
                )
            })
            .collect();
        let names: serde_json::Map<String, Json> = tokens
            .iter()
            .map(|&token| {
                (
                    token.to_owned(),
                    stream(of_token(token).into_iter().map(|&(t, _, name, _)| (t, unit_name(name)))),
                )
            })
            .collect();
        json!({
            "C_QuestLog.GetQuestObjectives": { "33": stream(samples.into_iter().enumerate().map(|(i, sample)| (5.0 + 15.0 * i as f64, json!([sample])))) },
            "UnitGUID": guids,
            "UnitName": names,
        })
    }

    fn progress_matches_of(functions: Json) -> Vec<Vec<ObjectiveMatch>> {
        observed(functions).into_iter().map(|observation| observation.value).collect()
    }

    /// The first match of the first observation, None without one.
    fn first_match(functions: Json) -> Option<ObjectiveMatch> {
        progress_matches_of(functions).into_iter().next()?.into_iter().next()
    }

    #[test]
    fn matches_a_talk_objective_to_the_npc_targeted_right_before_it_completed() {
        let text = "Report to Shari Stilwell in Brill";
        let functions = progress_session(
            text,
            &[(10.0, 1521, "Gretchen Dedmar", "target"), (19.6, 246152, "Shari Stilwell", "target")],
            None,
        );
        let talked = |prefix: &str| by_progress("Shari Stilwell", &format!("{prefix} {text}"), 246152.0, 0);
        assert_eq!(progress_matches_of(functions), [vec![talked("0/1")], vec![talked("1/1")]]);
    }

    #[test]
    fn matches_an_objective_named_differently_from_its_npc() {
        // Quest 97045: the "Pinto Horse" objective progresses when the player interacts with "Pinto".
        let units = [(19.6, 267678, "Pinto", "target"), (19.9, 267678, "Pinto", "npc")];
        assert_eq!(
            first_match(progress_session("Pinto Horse", &units, None)),
            Some(by_progress("Pinto", "0/1 Pinto Horse", 267678.0, 0))
        );
    }

    #[test]
    fn matches_each_kind_of_objective_to_its_npc() {
        let cases = [
            ("Listen to Illaya", "Illaya Amberwind"),
            ("Elder Mistpaw met", "Elder Mistpaw"),
            ("Veteran of the Third War met in Mount Hyjal", "Veteran of the Third War"),
            ("Obtain Instructions from Nazgrel", "Nazgrel"),
            ("Poultice Delivered to Maruke", "Maruke"),
            ("Brie found", "Brie"),
            ("Kodos Tamed", "Tamed Kodo"),
            ("Scourge Invaders slain", "Scourge Invader"),
            // Only the plural joins these: "Murlocs" shares no other word with "Murloc".
            ("Murlocs slain", "Murloc"),
        ];
        for (text, npc) in cases {
            let found = first_match(progress_session(text, &[(19.6, 1, npc, "target")], None)).map(|found| (found.id, found.progress));
            assert_eq!(found, Some((1.0, true)), "{text}");
        }
    }

    #[test]
    fn does_not_look_for_progress_matches_of_objectives_that_match_an_npc_by_name() {
        let functions = progress_session("Kobold Vermin slain", &[(19.6, 299, "Kobold Vermin", "target")], None);
        assert_eq!(
            first_match(functions),
            Some(matched(ObjectiveKind::Monster, "Kobold Vermin", "0/1 Kobold Vermin slain", 299.0, 0))
        );
    }

    #[test]
    fn does_not_match_npcs_seen_more_than_120_seconds_before_the_progress() {
        let text = "Speak with Elrick and learn more";
        let mut functions = progress_session(text, &[(4.9, 221575, "Elrick", "npc")], None);
        functions["C_QuestLog.GetQuestObjectives"]["33"] = stream([(5.0, json!([step(text, 0, 1)])), (130.0, json!([step(text, 1, 1)]))]);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    #[test]
    fn keeps_the_window_from_the_previous_enus_sample_across_samples_in_another_locale() {
        // Forever's own quests are untranslated, so the deDE sample has the same text. Pinto, seen
        // at 8, is in the window from the enUS sample at 5, not in one from the deDE sample at 12.
        let text = "Pinto Horse";
        let mut functions = progress_session(text, &[(8.0, 267678, "Pinto", "target")], None);
        functions["GetLocale"] = json!({ "player": stream([(0.0, json!("enUS")), (10.0, json!("deDE")), (15.0, json!("enUS"))]) });
        functions["C_QuestLog.GetQuestObjectives"]["33"] = stream([
            (5.0, json!([step(text, 0, 1)])),
            (12.0, json!([step(text, 0, 1)])),
            (20.0, json!([step(text, 1, 1)])),
        ]);
        assert_eq!(first_match(functions).map(|found| found.id), Some(267678.0));
    }

    #[test]
    fn ignores_objectives_with_a_redacted_player_name() {
        let functions = progress_session("Pinto Horse of <name>", &[(19.6, 267678, "Pinto", "target")], None);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    #[test]
    fn matches_every_npc_that_made_the_objective_progress() {
        let units = [(19.6, 4701, "Tamed Kodo", "npc"), (34.6, 4702, "Tamed Kodo", "npc")];
        let samples = vec![step("Kodos Tamed", 0, 5), step("Kodos Tamed", 1, 5), step("Kodos Tamed", 2, 5)];
        let matches = progress_matches_of(progress_session("Kodos Tamed", &units, Some(samples)));
        assert_eq!(matches[0].iter().map(|found| found.id).collect::<Vec<_>>(), [4701.0, 4702.0]);
    }

    #[test]
    fn ignores_npcs_only_under_the_mouse() {
        let functions = progress_session("Pinto Horse", &[(19.6, 267678, "Pinto", "mouseover")], None);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    #[test]
    fn prefers_the_npc_whose_name_shares_the_most_words_with_the_text_then_the_target() {
        let units = [
            (17.0, 256650, "Elder Pinespeaker", "target"),
            (19.8, 256627, "Elder Mistpaw", "npc"),
            (19.9, 249219, "Barkskin Den Watcher", "target"),
        ];
        assert_eq!(
            first_match(progress_session("Elder Mistpaw met", &units, None)).map(|found| found.id),
            Some(256627.0)
        );
        let units = [(19.5, 1, "Pinto", "target"), (19.8, 2, "Pinto", "npc")];
        assert_eq!(first_match(progress_session("Pinto Horse", &units, None)).map(|found| found.id), Some(1.0));
    }

    #[test]
    fn does_not_match_an_objective_whose_text_shares_no_word_with_the_npcs_interacted_with() {
        let functions = progress_session("Speak with the worker", &[(19.9, 251320, "Peasant", "npc")], None);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    #[test]
    fn matches_npcs_seen_since_the_previous_objective_sample_however_long_before_the_progress() {
        // Quest 81765: Elrick is talked to right after accepting; the objective completes about 50
        // seconds later.
        let text = "Speak with Elrick and learn more";
        let units = [(4.9, 221575, "Elrick", "npc"), (60.5, 221656, "Stern-faced Bar Patron", "target")];
        let mut functions = progress_session(text, &units, None);
        functions["C_QuestLog.GetQuestObjectives"]["33"] = stream([(5.0, json!([step(text, 0, 1)])), (60.0, json!([step(text, 1, 1)]))]);
        assert_eq!(first_match(functions).map(|found| found.id), Some(221575.0));
    }

    #[test]
    fn does_not_match_npcs_seen_more_than_a_second_before_the_previous_objective_sample() {
        let functions = progress_session("Speak with Elrick and learn more", &[(3.5, 221575, "Elrick Stormhand", "target")], None);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    #[test]
    fn matches_the_npc_whose_full_name_the_text_has_seen_anywhere_in_the_session() {
        // Rathiril gives the quest and speaks for about 40 seconds before the objective completes.
        let found = first_match(progress_session(
            "Listen to Rathiril Sunlance",
            &[(1.0, 251903, "Rathiril Sunlance", "npc")],
            None,
        ));
        assert_eq!(found.map(|found| (found.id, found.progress)), Some((251903.0, true)));
    }

    #[test]
    fn prefers_the_npc_whose_full_name_the_text_has_over_one_seen_closer_to_the_progress() {
        let units = [(1.0, 246152, "Shari Stilwell", "target"), (19.0, 2, "Brill Innkeeper", "target")];
        let found = first_match(progress_session("Report to Shari Stilwell in Brill", &units, None));
        assert_eq!(found.map(|found| found.id), Some(246152.0));
    }

    #[test]
    fn takes_the_latest_sighting_before_the_progress_among_npcs_of_the_same_full_name() {
        let units = [
            (1.0, 10181, "Lady Sylvanas Windrunner", "target"),
            (3.0, 999, "Lady Sylvanas Windrunner", "target"),
            (25.0, 1, "Lady Sylvanas Windrunner", "target"),
        ];
        let found = first_match(progress_session("Speak with Lady Sylvanas Windrunner", &units, None));
        assert_eq!(found.map(|found| found.id), Some(999.0));
    }

    #[test]
    fn only_matches_one_word_names_between_the_previous_sample_and_the_progress() {
        let functions = progress_session("Speak with the Peasant", &[(1.0, 251320, "Peasant", "target")], None);
        assert_eq!(progress_matches_of(functions), Vec::<Vec<ObjectiveMatch>>::new());
    }

    /// The first matches of a session that reads `text` as quest 92743's one reputation objective.
    fn reputation_matches(text: &str) -> Vec<ObjectiveMatch> {
        let observations = observed(json!({
            "GetLocale": { "player": stream([(0.0, json!("enUS"))]) },
            "C_QuestLog.GetQuestObjectives": { "92743": stream([(3.0, json!([{ "type": "reputation", "text": text }]))]) },
        }));
        observations.into_iter().next().map(|observation| observation.value).unwrap_or_default()
    }

    #[test]
    fn matches_the_required_standing_and_faction_of_a_reputation_objective() {
        let text = "Friendly / Friendly Magram Clan Centaur";
        assert_eq!(
            reputation_matches(text),
            [ObjectiveMatch {
                value: Some(3000.0),
                ..matched(ObjectiveKind::Reputation, text, text, 93.0, 0)
            }]
        );
        // The player's current standing comes first and is not what the quest needs.
        let current = reputation_matches("Honored / Friendly Magram Clan Centaur");
        assert_eq!((current[0].id, current[0].value), (93.0, Some(3000.0)));
        // The text without progress.
        let no_progress = reputation_matches("Honored Gelkis Clan Centaur");
        assert_eq!((no_progress[0].id, no_progress[0].value), (92.0, Some(9000.0)));
    }

    #[test]
    fn skips_a_reputation_objective_of_an_unknown_faction_or_a_standing_without_a_value() {
        assert_eq!(reputation_matches("Friendly / Friendly Nobody"), []);
        assert_eq!(reputation_matches("Neutral / Neutral Magram Clan Centaur"), []);
    }

    fn objectives(list: Json) -> Json {
        stream([(3.0, list)])
    }

    fn unit_name(name: &str) -> Json {
        packed(&[json!(name)])
    }

    #[test]
    fn matches_an_item_objective_with_suffix_progress_to_a_quest_item_link_and_slot_info() {
        let observations = observed(json!({
            "GetLocale": { "player": stream([(0.0, json!("enUS"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
            "GetLootSlotInfo": { "1": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))]) },
        }));
        let observed: Vec<_> = observations.into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect();
        let expected = vec![matched(ObjectiveKind::Item, "Tough Wolf Meat", "Tough Wolf Meat: 0/8", 750.0, 0)];
        assert_eq!(observed, [(33, expected, Confidence::Low, 3.0)]);
    }

    #[test]
    fn pairs_keyed_loot_streams_by_slot_and_leaves_missing_info_streams_empty() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]), "2": stream([(5.0, json!(ITEM_LINK))]) },
            "GetLootSlotInfo": { "2": stream([(5.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))]) },
        }));
        assert_eq!(id, 750.0);
    }

    #[test]
    fn matches_monster_and_object_objectives_with_prefix_progress_and_kill_suffix_to_unit_name_and_guid() {
        let matches = first_matches(json!({
            "GetLocale": { "player": stream([(0.0, json!("enUS"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([
                { "type": "monster", "text": "0/10 Kobold Vermin slain" },
                { "type": "object", "text": "0/1 Suspicious Cache" },
            ])) },
            "UnitGUID": {
                "npc": stream([(3.0, json!("Creature-0-5208-0-7-299-000123"))]),
                "target": stream([(3.0, json!("GameObject-0-5208-0-7-2843-0000399"))]),
            },
            "UnitName": {
                "npc": stream([(3.0, unit_name("Kobold Vermin"))]),
                "target": stream([(3.0, unit_name("Suspicious Cache"))]),
            },
        }));
        assert_eq!(
            matches,
            [
                matched(ObjectiveKind::Monster, "Kobold Vermin", "0/10 Kobold Vermin slain", 299.0, 0),
                matched(ObjectiveKind::Object, "Suspicious Cache", "0/1 Suspicious Cache", 2843.0, 1),
            ]
        );
    }

    #[test]
    fn keeps_the_api_index_of_a_matched_objective_that_follows_an_unmatched_one() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([
                { "type": "item", "text": "Twisted Water Totem: 0/5" },
                { "type": "item", "text": "Tough Wolf Meat: 0/8" },
            ])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
        }));
        assert_eq!(matches, [matched(ObjectiveKind::Item, "Tough Wolf Meat", "Tough Wolf Meat: 0/8", 750.0, 1)]);
    }

    #[test]
    fn does_not_match_singular_and_plural_name_variations() {
        let observations = observed(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/10 Kobold Workers slain" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Kobold Worker"))]) },
        }));
        assert_eq!(observations, []);
    }

    #[test]
    fn matches_evidence_observed_anywhere_in_the_session() {
        // The kill happens long after the objective sample: no time window around t=3.
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/1 Kobold Vermin slain" }])) },
            "UnitGUID": { "target": stream([(250.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(250.0, unit_name("Kobold Vermin"))]) },
        }));
        assert_eq!(
            matches[0],
            matched(ObjectiveKind::Monster, "Kobold Vermin", "0/1 Kobold Vermin slain", 299.0, 0)
        );
    }

    #[test]
    fn matches_unit_evidence_attributed_to_another_quest() {
        // GetQuestID reported another quest at the kill; the exact name still matches.
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/1 Kobold Vermin slain" }])) },
            "GetQuestID": stream([(3.0, json!(999))]),
            "UnitGUID": { "target": stream([(3.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Kobold Vermin"))]) },
        }));
        assert_eq!(
            matches[0],
            matched(ObjectiveKind::Monster, "Kobold Vermin", "0/1 Kobold Vermin slain", 299.0, 0)
        );
    }

    #[test]
    fn prefers_same_quest_unit_evidence_over_cross_quest_evidence() {
        // Both units match; the one seen while quest 33's dialog showed (299) beats 300.
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/1 Kobold Vermin slain" }])) },
            "GetQuestID": stream([(3.0, json!(33)), (5.0, json!(999))]),
            "UnitGUID": {
                "target": stream([(3.0, json!("Creature-0-5208-0-7-299-000123"))]),
                "npc": stream([(5.0, json!("Creature-0-5208-0-7-300-000456"))]),
            },
            "UnitName": {
                "target": stream([(3.0, unit_name("Kobold Vermin"))]),
                "npc": stream([(5.0, unit_name("Kobold Vermin"))]),
            },
        }));
        assert_eq!(id, 299.0);
    }

    #[test]
    fn falls_back_to_an_item_that_starts_the_quest_when_no_other_item_matches() {
        // GetLootSlotInfo: 7 = isQuestItem, 8 = questID of the quest the item starts, 9 = isActive.
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
            "GetLootSlotInfo": { "1": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": false, "8": 33, "9": false, "n": 10 }))]) },
        }));
        assert_eq!(id, 750.0);
    }

    #[test]
    fn prefers_any_other_same_named_item_over_one_that_starts_the_quest() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "86613": objectives(json!([{ "type": "item", "text": "0/6 Excavation Tools" }])) },
            "GetLootSlotLink": { "1": stream([
                (1.0, json!("|cnIQ1:|Hitem:278049::::::::15:1487:::::::::|h[Excavation Tools]|h|r")),
                (5.0, json!("|cnIQ1:|Hitem:278398::::::::15:1487:::::::::|h[Excavation Tools]|h|r")),
            ]) },
            "GetLootSlotInfo": { "1": stream([
                (1.0, json!({ "2": "Excavation Tools", "7": false, "8": 86613, "9": false, "n": 10 })),
                (5.0, json!({ "2": "Excavation Tools", "7": false, "n": 10 })),
            ]) },
        }));
        assert_eq!(id, 278398.0);
    }

    #[test]
    fn prefers_a_quest_item_over_a_same_named_starter_item_with_a_lower_id() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "86613": objectives(json!([{ "type": "item", "text": "0/6 Excavation Tools" }])) },
            "GetLootSlotLink": { "1": stream([
                (1.0, json!("|cnIQ1:|Hitem:278049::::::::15:1487:::::::::|h[Excavation Tools]|h|r")),
                (5.0, json!("|cnIQ1:|Hitem:278398::::::::15:1487:::::::::|h[Excavation Tools]|h|r")),
            ]) },
            "GetLootSlotInfo": { "1": stream([
                (1.0, json!({ "2": "Excavation Tools", "7": false, "8": 86000, "9": false, "n": 10 })),
                (5.0, json!({ "2": "Excavation Tools", "7": true, "n": 10 })),
            ]) },
        }));
        assert_eq!(id, 278398.0);
    }

    #[test]
    fn matches_an_item_objective_to_a_required_item_of_the_turn_in_window() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "92109": objectives(json!([{ "type": "item", "text": "0/5 Empty Vial" }])) },
            "GetQuestID": stream([(9.0, json!(92109))]),
            "GetQuestItemLink": { "required": { "1": stream([(9.0, json!("|cnIQ1:|Hitem:3371::::::::10:1485::::::::::|h[Empty Vial]|h|r"))]) } },
        }));
        assert_eq!(matches, [matched(ObjectiveKind::Item, "Empty Vial", "0/5 Empty Vial", 3371.0, 0)]);
    }

    #[test]
    fn matches_an_item_objective_to_an_item_a_merchant_sells() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "92109": objectives(json!([{ "type": "item", "text": "0/5 Empty Vial" }])) },
            "GetMerchantItemLink": { "4": stream([(5.0, json!("|cnIQ1:|Hitem:3371::::::::10:1485::::::::::|h[Empty Vial]|h|r"))]) },
        }));
        assert_eq!(id, 3371.0);
    }

    #[test]
    fn prefers_a_required_item_of_the_quest_over_a_same_named_looted_item() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
            "GetQuestID": stream([(9.0, json!(33))]),
            "GetQuestItemLink": { "required": { "1": stream([(9.0, json!("|Hitem:9999::::::::1::::::::::|h[Tough Wolf Meat]|h|r"))]) } },
        }));
        assert_eq!(id, 9999.0);
    }

    #[test]
    fn supports_legacy_flat_loot_streams_and_traces_without_get_locale() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": stream([(4.0, json!(ITEM_LINK))]),
            "GetLootSlotInfo": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))]),
        }));
        assert_eq!(id, 750.0);
    }

    #[test]
    fn skips_non_en_us_objective_text() {
        let observations = observed(json!({
            "GetLocale": { "player": stream([(0.0, json!("deDE"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Wolfsfleisch: 0/8" }])) },
        }));
        assert_eq!(observations, []);
    }

    #[test]
    fn matches_a_kill_objective_that_ends_in_another_past_tense_verb() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "92465": objectives(json!([{ "type": "monster", "text": "0/6 Roiling Winds destroyed" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("Creature-0-5208-0-7-251143-000123"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Roiling Winds"))]) },
        }));
        assert_eq!(
            matches,
            [matched(ObjectiveKind::Monster, "Roiling Winds", "0/6 Roiling Winds destroyed", 251143.0, 0)]
        );
    }

    #[test]
    fn prefers_the_full_objective_name_over_one_without_its_trailing_verb() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "object", "text": "0/1 Ancient Seed Planted" }])) },
            "UnitGUID": {
                "target": stream([(3.0, json!("GameObject-0-5208-0-7-100-0000399"))]),
                "npc": stream([(3.0, json!("GameObject-0-5208-0-7-200-0000399"))]),
            },
            "UnitName": {
                "target": stream([(3.0, unit_name("Ancient Seed"))]),
                "npc": stream([(3.0, unit_name("Ancient Seed Planted"))]),
            },
        }));
        assert_eq!(id, 200.0);
    }

    #[test]
    fn does_not_strip_a_trailing_slain_from_non_monster_objective_names() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "object", "text": "0/1 Bones of the Slain" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("GameObject-0-5208-0-7-2843-0000399"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Bones of the Slain"))]) },
        }));
        assert_eq!(
            matches[0],
            matched(ObjectiveKind::Object, "Bones of the Slain", "0/1 Bones of the Slain", 2843.0, 0)
        );
    }

    #[test]
    fn skips_objective_types_that_never_carry_an_entity_id() {
        let observations = observed(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([
                { "type": "log", "text": "Some flavor text" },
                { "type": "event", "text": "0/1 Something happened" },
                { "type": "", "text": "0/1 Untyped" },
            ])) },
        }));
        assert_eq!(observations, []);
    }

    /// Port of `__fixtures__/objectives.realTrace.fixture.ts`: a trimmed excerpt of a real
    /// session. Quest 92461 "Slay 8 Vuldren Juveniles in Thendal Grove.": the player targets a
    /// "Juvenile Vuldren" (creature 250873) well after the objective was first sampled at 0/8.
    fn objectives_real_trace_fixture() -> Json {
        let objective = |text: &str, fulfilled: u32| json!([{ "type": "monster", "numRequired": 8, "finished": false, "text": text, "objectiveType": 0, "numFulfilled": fulfilled }]);
        json!({
            "startedAt": 0,
            "startedAtPrecise": 0,
            "events": [],
            "functions": {
                "GetLocale": { "player": [{ "t": 0, "tp": 0.005454300029669, "v": "enUS" }] },
                "C_QuestLog.GetQuestObjectives": {
                    "92461": [
                        { "t": 31.988000000012, "tp": 31.720352599979, "v": objective("0/8 Juvenile Vuldren slain", 0) },
                        { "t": 297.72100000002, "tp": 297.2064575, "v": objective("1/8 Juvenile Vuldren slain", 1) },
                    ],
                },
                "UnitGUID": {
                    "target": [
                        // An unrelated NPC targeted earlier in the session (noise).
                        { "t": 288.20600000001, "tp": 287.69539800001, "v": "Creature-0-6782-2991-380-251368-000031C01F" },
                        // The quest-objective kill: targeted well after the 0/8 objective sample.
                        { "t": 296.804, "tp": 296.29263139999, "v": "Creature-0-6782-2991-380-250873-0000326AFF" },
                    ],
                },
                "UnitName": {
                    "target": [
                        { "t": 288.20600000001, "tp": 287.69539800001, "v": { "1": "Elatrell Featherlight", "n": 2 } },
                        { "t": 296.804, "tp": 296.29263139999, "v": { "1": "Juvenile Vuldren", "n": 2 } },
                    ],
                },
            },
        })
    }

    const JUVENILE_VULDREN_CREATURE_ID: f64 = 250873.0;
    const SLAY_VULDREN_QUEST_ID: i64 = 92461;

    #[test]
    fn matches_a_real_captured_objective_end_to_end() {
        let observations = with_session(&objectives_real_trace_fixture(), observe);
        // Both the 0/8 and 1/8 samples resolve to the same creature: the objective and evidence
        // times need not align.
        assert_eq!(observations.len(), 2);
        for observation in observations {
            assert_eq!(observation.entity_id, SLAY_VULDREN_QUEST_ID);
            let [only] = observation.value.as_slice() else {
                panic!("one match, got {:?}", observation.value)
            };
            assert_eq!(
                (only.kind, only.name.as_str(), only.id, only.index),
                (ObjectiveKind::Monster, "Juvenile Vuldren", JUVENILE_VULDREN_CREATURE_ID, 0)
            );
            assert!(only.text.contains("Juvenile Vuldren slain"), "text {:?}", only.text);
        }
    }

    #[test]
    fn objective_names_strip_progress_and_kill_suffixes_like_the_ts_regexes() {
        assert_eq!(
            objective_name(" 3 / 8  Juvenile Vuldren   SLAIN", ObjectiveKind::Monster).as_deref(),
            Some("Juvenile Vuldren")
        );
        assert_eq!(
            objective_name("Anaya's Pendant : 0 / 1 ", ObjectiveKind::Item).as_deref(),
            Some("Anaya's Pendant")
        );
        // Only a trailing counter after the last colon is progress.
        assert_eq!(
            objective_name("Note: 0/1 left over", ObjectiveKind::Item).as_deref(),
            Some("Note: 0/1 left over")
        );
        // \s+ is required before "slain".
        assert_eq!(objective_name("0/1 Unslain", ObjectiveKind::Monster).as_deref(), Some("Unslain"));
        assert_eq!(objective_name("0/1 ", ObjectiveKind::Object), None);
        assert_eq!(
            name_without_trailing_verb("Sickly Gazelle CURED", ObjectiveKind::Monster).as_deref(),
            Some("Sickly Gazelle")
        );
        // \S+ needs a character before "ed", and an item keeps its name.
        assert_eq!(name_without_trailing_verb("Roiling ed", ObjectiveKind::Monster), None);
        assert_eq!(name_without_trailing_verb("Cured Ham", ObjectiveKind::Item), None);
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
        (0..contributors)
            .map(|i| {
                let slots = [by_progress(name, text, id, index)].iter().filter_map(ObjectiveMatch::slot).collect();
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
            progressed(757.0, "Lost One Fisherman", text, 5, 0, 400),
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
        // Fewer than a quarter of the most common one's contributors saw the Fisherman (757).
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
    fn counts_the_contributors_not_the_sessions_of_each_npc() {
        // 40 sessions of one contributor saw 760, 8 contributors 759: 760 is under a quarter.
        let text = "0/10 Lost One slain";
        let quest = [
            progressed(759.0, "Lost One Hunter", text, 8, 0, 0),
            progressed(760.0, "Lost One Muckdweller", text, 40, 0, 100),
        ]
        .concat();
        let value = merge(&quest, |session| ContributorId(if session.0 >= 100 { 100 } else { session.0 }), &HashMap::new());
        assert_eq!((value.creatures, value.kill_credits), (vec![759.0], vec![]));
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
                dropped: vec![npc(757.0, "Lost One Fisherman", 5)],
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
