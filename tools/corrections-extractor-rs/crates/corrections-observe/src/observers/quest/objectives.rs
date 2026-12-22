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
use crate::observation::{Confidence, Observation};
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
    /// A progress match where another NPC scored as high (see [`progress_matches`]).
    pub tied: bool,
    /// A progress match whose NPC's name shares no word with the text: the target at the step.
    pub unshared: bool,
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
pub fn strip_objective_progress(text: &str) -> &str {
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
//
// A unit targeted right after the one that gave the credit, before the quest log updated, would
// win as the latest: a target switched to just before the progress gives way to the one held
// before it (RETARGET_SECONDS). Each match says whether another NPC scored as high (the merge
// builds kill credits only from unambiguous ones), and when no name shares a word with the text,
// the target at the step is recorded (94489 "Injured Druids healed"), which the merge takes under
// a stricter rule.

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
pub fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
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
pub fn talk_objective_icon(name: &str) -> Option<CreatureIcon> {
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

/// The NPCs the player interacted with in a session, and the states of its target.
struct Sightings {
    /// Every NPC the player interacted with, by time (in token order at the same time).
    npcs: Vec<NpcSighting>,
    /// Every change of the target, by time: the NPC targeted (its index in `npcs`), or None when
    /// the target was cleared or is no NPC known by name.
    targets: Vec<(f64, Option<usize>)>,
}

/// Every NPC the player interacted with in the session, and every change of its target. Every
/// trace entry has a time; one without could not be placed, so it is left out.
fn npc_sightings(session: &Session) -> Sightings {
    let mut sightings = Vec::new();
    let mut cleared_targets = Vec::new();
    for token in INTERACTION_TOKENS {
        for entry in get_stream(session, "UnitGUID", &[KeyRef::Str(token)]).unwrap_or(&[]) {
            let t = entry_t(entry);
            let parsed = parse_guid(entry_v(entry).and_then(Value::as_str));
            let id = parsed.id.filter(|&id| id != 0.0 && !id.is_nan() && parsed.kind == GuidKind::Npc);
            let name = id.and(unit_name_at(session, token, t)).filter(|name| !name.is_empty() && !t.is_nan());
            let (Some(id), Some(name)) = (id, name) else {
                if token == "target" && !t.is_nan() {
                    cleared_targets.push(t);
                }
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
    let mut targets: Vec<(f64, Option<usize>)> = cleared_targets.into_iter().map(|t| (t, None)).collect();
    targets.extend((0..sightings.len()).filter(|&at| sightings[at].targeted).map(|at| (sightings[at].t, Some(at))));
    targets.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    Sightings { npcs: sightings, targets }
}

/// The target state at `t`, as [`step_target`] reads the targets: the latest change at or before
/// `t`, unless it was made only [`RETARGET_SECONDS`] before, then the NPC held before it. A target
/// newly acquired from no target or a cleared one is kept, and a clear is never deferred. None
/// without a change before `t`; Some(None) when the target was cleared or is no NPC known by name.
fn target_held_at(targets: &[(f64, Option<usize>)], t: f64) -> Option<Option<usize>> {
    let before = &targets[..targets.partition_point(|&(at, _)| at <= t)];
    let (latest, earlier) = before.split_last()?;
    if latest.0 < t - RETARGET_SECONDS || latest.1.is_none() {
        return Some(latest.1);
    }
    Some(earlier.last().and_then(|&(_, held)| held).or(latest.1))
}

/// Index of the first sighting at or after `t` (TS `firstAtOrAfter`).
fn first_at_or_after(sightings: &[NpcSighting], t: f64) -> usize {
    sightings.partition_point(|sighting| sighting.t < t)
}

/// The NPC chosen to have made an objective progress.
struct Partner<'s> {
    sighting: &'s NpcSighting,
    /// Another NPC (another id) scored as high, so the choice between them was a guess.
    tied: bool,
    /// Its name shares no word with the objective text: it is only the target at the step.
    unshared: bool,
}

/// Whether sightings of more than one NPC id are among `sightings`.
fn several_ids<'s>(mut sightings: impl Iterator<Item = &'s NpcSighting>) -> bool {
    let Some(first) = sightings.next() else { return false };
    sightings.any(|sighting| sighting.id != first.id)
}

/// The NPC with the longest name of two or more words that the text (`text_phrase`, its words
/// padded like [`NpcSighting::phrase`]) has in full, among the sightings up to `until`; of NPCs
/// sharing that name, the one seen last. One-word names ("Peasant", "Guard") are too generic to be
/// matched outside the progress window.
fn npc_named_in<'s>(sightings: &'s [NpcSighting], text_phrase: &str, until: f64) -> Option<Partner<'s>> {
    // (sighting, its phrase's length in UTF-16 units)
    let mut best: Option<(&NpcSighting, usize)> = None;
    // `until + Number.EPSILON`, which is `until` itself from 1 up.
    let seen = &sightings[..first_at_or_after(sightings, until + f64::EPSILON)];
    for sighting in seen {
        if sighting.words.len() < 2 || !text_phrase.contains(&sighting.phrase) {
            continue;
        }
        let length = sighting.phrase.encode_utf16().count();
        if best.is_none_or(|(_, best_length)| length >= best_length) {
            best = Some((sighting, length));
        }
    }
    let (sighting, _) = best?;
    Some(Partner {
        sighting,
        tied: several_ids(seen.iter().filter(|other| other.phrase == sighting.phrase)),
        unshared: false,
    })
}

/// How long (seconds) before an objective's progress a target switch is taken for one right after
/// the credit: the credit reaches the client a moment after the kill or click, and the player
/// often targets the next unit before it does.
const RETARGET_SECONDS: f64 = 0.5;

/// The position of the target held when the objective progressed at `t`, if `eligible` allows it:
/// the latest at or before `t`, unless it was switched to only [`RETARGET_SECONDS`] before, then the
/// one held before that switch. When that one is not eligible, the latest eligible target at or
/// before `t`; without one, the first eligible after it.
fn step_target(window: &[NpcSighting], t: f64, eligible: impl Fn(usize) -> bool) -> Option<usize> {
    let targets = (0..window.len()).filter(|&at| window[at].targeted);
    let mut before = targets.clone().rev().filter(|&at| window[at].t <= t);
    let held = before.next().map(|latest| {
        if window[latest].t < t - RETARGET_SECONDS {
            latest
        } else {
            before.next().unwrap_or(latest)
        }
    });
    if let Some(held) = held.filter(|&held| eligible(held)) {
        return Some(held);
    }
    let mut eligible_targets = targets.filter(|&at| eligible(at));
    eligible_targets
        .clone()
        .rev()
        .find(|&at| window[at].t <= t)
        .or_else(|| eligible_targets.find(|&at| window[at].t > t))
}

/// How many distinct words of `words` are in `text_words`.
fn shared_word_count(words: &[String], text_words: &HashSet<String>) -> usize {
    let distinct = |at: usize| !words[..at].contains(&words[at]);
    (0..words.len()).filter(|&at| text_words.contains(&words[at]) && distinct(at)).count()
}

/// The NPC seen between `from` and `t` (and [`PROGRESS_SLACK_SECONDS`] after) whose name shares
/// the most words with the text; on ties the target held at the progress (see [`step_target`]),
/// then the latest. It is tied when another NPC seen up to the progress scored as high. Without a
/// name that shares a word, the target held at the progress (see [`step_target`]), never tied,
/// and none when the target was cleared by then (see [`target_held_at`]).
fn progress_partner<'s>(sightings: &'s Sightings, text_words: &HashSet<String>, from: f64, t: f64) -> Option<Partner<'s>> {
    let npcs = &sightings.npcs;
    let until = t + PROGRESS_SLACK_SECONDS;
    let start = first_at_or_after(npcs, from);
    let window = &npcs[start..start + npcs[start..].iter().take_while(|sighting| sighting.t <= until).count()];
    let scores: Vec<usize> = window.iter().map(|sighting| shared_word_count(&sighting.words, text_words)).collect();
    let best_score = scores.iter().copied().max().unwrap_or(0);
    if best_score == 0 {
        if target_held_at(&sightings.targets, t) == Some(None) {
            return None;
        }
        return step_target(window, t, |_| true).map(|at| Partner {
            sighting: &window[at],
            tied: false,
            unshared: true,
        });
    }
    let best = |at: usize| scores[at] == best_score;
    let chosen = step_target(window, t, best).or_else(|| (0..window.len()).rev().find(|&at| best(at)))?;
    let sighting = &window[chosen];
    let rivals = (0..window.len()).filter(|&at| best(at) && window[at].t <= t).map(|at| &window[at]);
    Some(Partner {
        sighting,
        tied: several_ids(std::iter::once(sighting).chain(rivals)),
        unshared: false,
    })
}

/// An NPC that made a monster objective progress.
struct ProgressMatch {
    id: f64,
    name: String,
    tied: bool,
    unshared: bool,
}

/// Per monster objective of one quest's objective stream (by its text without progress), the NPCs
/// that made it progress. Objectives `matched_by_name` names exactly are skipped: their NPC is
/// known.
fn progress_matches(
    session: &Session,
    stream: &[Value],
    sightings: &OnceCell<Sightings>,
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
            let partner = npc_named_in(&sightings.npcs, &format!(" {} ", words.join(" ")), until)
                .or_else(|| progress_partner(sightings, &words.into_iter().collect(), from, t));
            let Some(Partner { sighting, tied, unshared }) = partner else { continue };
            let found = matches.entry(name.to_owned()).or_default();
            // An NPC is tied only when every step it made progress at was.
            if let Some(known) = found.iter_mut().find(|known| known.id == sighting.id) {
                known.tied &= tied;
            } else {
                found.push(ProgressMatch {
                    id: sighting.id,
                    name: sighting.name.clone(),
                    tied,
                    unshared,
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
                            tied: false,
                            unshared: false,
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
                        tied: false,
                        unshared: false,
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
                        tied: false,
                        unshared: false,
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
                        tied: progress.tied,
                        unshared: progress.unshared,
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
    /// Another NPC scored as high at the step, so this one may not be what gave the credit.
    pub tied: bool,
    /// The NPC's name shares no word with the text: only the target at the step, which the
    /// merge takes under a stricter rule.
    pub unshared: bool,
}

impl ObjectiveMatch {
    /// The match's slot; None for a progress match whose NPC cannot be what the objective is about
    /// (TS skips those in the merge, by their text and NPC name alone, so the fold drops them here).
    pub fn slot(&self) -> Option<ObjectiveSlot> {
        let progress = if self.progress {
            let weak = !self.unshared && progress_match_strength(&self.text, &self.name)? == MatchStrength::Weak;
            Some(Progress {
                text: js::trim(strip_objective_progress(&self.text)).to_owned(),
                weak,
                tied: self.tied,
                unshared: self.unshared,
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
pub const PREPOSITIONS: [&str; 16] = [
    "to", "on", "onto", "into", "in", "at", "with", "by", "from", "for", "behind", "under", "near", "over", "inside", "upon",
];

fn is_participle(word: &str) -> bool {
    PARTICIPLE_ENDINGS
        .iter()
        .any(|ending| word.len() >= ending.len() && word.as_bytes()[word.len() - ending.len()..].eq_ignore_ascii_case(ending.as_bytes()))
}

/// The merge's words of a text: lower-case words of three or more letters, without stopwords, a
/// possessive "'s" and a plural "s".
pub fn merge_words(text: &str) -> Vec<String> {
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

/// The position of the done action among `parts`: the first done word after the first word, not
/// after an article, and last or followed by a preposition.
pub fn done_index(parts: &[&str]) -> Option<usize> {
    (1..parts.len()).find(|&at| {
        !ARTICLES.contains(&parts[at - 1].to_lowercase().as_str())
            && is_participle(parts[at])
            && (at == parts.len() - 1 || PREPOSITIONS.contains(&parts[at + 1].to_lowercase().as_str()))
    })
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
            "UnitName": names})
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
    fn prefers_the_target_held_before_a_switch_right_before_the_progress() {
        // 251727 gave the credit; 251314 was targeted right after, before the quest log updated.
        let units = [(15.0, 251727, "Skyhopper", "target"), (19.8, 251314, "Skyhopper", "target")];
        let found = first_match(progress_session("Enchanted Skyhopper Exterminated", &units, None));
        assert_eq!(found.map(|found| (found.id, found.tied)), Some((251727.0, true)));
    }

    #[test]
    fn takes_the_target_held_at_the_progress_over_those_switched_to_after_it() {
        let units = [
            (15.0, 1, "Skyhopper", "target"),
            (20.3, 2, "Skyhopper", "target"),
            (20.6, 3, "Skyhopper", "target"),
        ];
        let found = first_match(progress_session("Enchanted Skyhopper Exterminated", &units, None));
        assert_eq!(found.map(|found| (found.id, found.tied)), Some((1.0, false)));
    }

    #[test]
    fn keeps_the_latest_best_target_when_the_one_held_before_a_late_switch_scores_lower() {
        let units = [
            (6.0, 1, "Skyhopper", "target"),
            (15.0, 9, "Grove Attendant", "target"),
            (19.8, 2, "Skyhopper", "target"),
        ];
        let found = first_match(progress_session("Enchanted Skyhopper Exterminated", &units, None));
        assert_eq!(found.map(|found| found.id), Some(2.0));
    }

    #[test]
    fn records_an_npc_once_and_untied_when_one_of_its_steps_was() {
        let text = "Enchanted Skyhopper Exterminated";
        let samples = vec![step(text, 0, 2), step(text, 1, 2), step(text, 2, 2)];
        // Tied at the first step (t=20), alone at the second (t=35).
        let units = [
            (10.0, 2, "Skyhopper", "npc"),
            (15.0, 1, "Skyhopper", "target"),
            (30.0, 1, "Skyhopper", "target"),
        ];
        let matches = progress_matches_of(progress_session(text, &units, Some(samples)));
        let last = matches.last().expect("matches");
        assert_eq!(last.iter().map(|found| (found.id, found.tied)).collect::<Vec<_>>(), [(1.0, false)]);
    }

    #[test]
    fn keeps_the_latest_target_when_it_was_switched_to_well_before_the_progress() {
        let units = [(6.0, 1, "Skyhopper", "target"), (15.0, 2, "Skyhopper", "target")];
        let found = first_match(progress_session("Enchanted Skyhopper Exterminated", &units, None));
        assert_eq!(found.map(|found| found.id), Some(2.0));
    }

    #[test]
    fn marks_a_progress_match_unambiguous_when_no_other_npc_scored_as_high() {
        let units = [(15.0, 251727, "Skyhopper", "target"), (16.0, 251727, "Skyhopper", "npc")];
        let found = first_match(progress_session("Enchanted Skyhopper Exterminated", &units, None));
        assert_eq!(found.map(|found| (found.id, found.tied, found.unshared)), Some((251727.0, false, false)));
    }

    #[test]
    fn marks_npcs_of_the_same_full_name_seen_before_the_progress_as_tied() {
        let units = [(1.0, 253002, "Fillion Flamebreeze", "target"), (15.0, 253281, "Fillion Flamebreeze", "target")];
        let found = first_match(progress_session("Carry Fillion Flamebreeze to safety", &units, None));
        assert_eq!(found.map(|found| (found.id, found.tied)), Some((253281.0, true)));
    }

    #[test]
    fn matches_the_target_at_the_step_when_no_name_shares_a_word_with_the_text() {
        // 94489: the healed druid is targeted about 2.6 seconds before each step.
        let units = [(17.4, 7, "Wounded Keeper", "target"), (19.0, 8, "Grove Attendant", "npc")];
        let found = first_match(progress_session("Injured Druids healed", &units, None));
        assert_eq!(
            found,
            Some(ObjectiveMatch {
                unshared: true,
                ..by_progress("Wounded Keeper", "0/1 Injured Druids healed", 7.0, 0)
            })
        );
    }

    #[test]
    fn matches_a_target_acquired_right_before_a_step_from_no_target_no_name_shares_a_word_with() {
        // Nothing targeted (a nil sample at the start), then the Wounded Keeper 0.2 seconds before the step.
        let mut functions = progress_session("Injured Druids healed", &[(19.8, 7, "Wounded Keeper", "target")], None);
        functions["UnitGUID"]["target"] = stream([(1.0, Json::Null), (19.8, json!("Creature-0-5208-0-7-7-000123"))]);
        assert_eq!(first_match(functions).map(|found| (found.id, found.unshared)), Some((7.0, true)));
    }

    #[test]
    fn matches_no_target_cleared_right_before_a_step_no_name_shares_a_word_with() {
        let mut functions = progress_session("Injured Druids healed", &[(15.0, 7, "Wounded Keeper", "target")], None);
        functions["UnitGUID"]["target"] = stream([(15.0, json!("Creature-0-5208-0-7-7-000123")), (19.8, Json::Null)]);
        assert_eq!(first_match(functions), None);
    }

    #[test]
    fn matches_no_target_cleared_before_a_step_no_name_shares_a_word_with() {
        // The Wounded Keeper is targeted, then the target cleared before the druid is healed.
        let mut functions = progress_session("Injured Druids healed", &[(17.4, 7, "Wounded Keeper", "target")], None);
        functions["UnitGUID"]["target"] = stream([(17.4, json!("Creature-0-5208-0-7-7-000123")), (18.0, Json::Null)]);
        assert_eq!(first_match(functions), None);
    }

    #[test]
    fn gives_a_match_without_shared_words_a_slot_marked_as_such() {
        let unshared = ObjectiveMatch {
            unshared: true,
            ..by_progress("Wounded Keeper", "0/1 Injured Druids healed", 7.0, 0)
        };
        let progress = unshared
            .slot()
            .and_then(|slot| slot.progress)
            .map(|progress| (progress.unshared, progress.weak));
        assert_eq!(progress, Some((true, false)));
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
            "C_QuestLog.GetQuestObjectives": { "92743": stream([(3.0, json!([{ "type": "reputation", "text": text }]))]) }}));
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
            "GetLootSlotInfo": { "1": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))]) }}));
        let observed: Vec<_> = observations.into_iter().map(|o| (o.entity_id, o.value, o.confidence, o.t)).collect();
        let expected = vec![matched(ObjectiveKind::Item, "Tough Wolf Meat", "Tough Wolf Meat: 0/8", 750.0, 0)];
        assert_eq!(observed, [(33, expected, Confidence::Low, 3.0)]);
    }

    #[test]
    fn pairs_keyed_loot_streams_by_slot_and_leaves_missing_info_streams_empty() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]), "2": stream([(5.0, json!(ITEM_LINK))]) },
            "GetLootSlotInfo": { "2": stream([(5.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))]) }}));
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
                "target": stream([(3.0, json!("GameObject-0-5208-0-7-2843-0000399"))])},
            "UnitName": {
                "npc": stream([(3.0, unit_name("Kobold Vermin"))]),
                "target": stream([(3.0, unit_name("Suspicious Cache"))])}}));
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
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) }}));
        assert_eq!(matches, [matched(ObjectiveKind::Item, "Tough Wolf Meat", "Tough Wolf Meat: 0/8", 750.0, 1)]);
    }

    #[test]
    fn does_not_match_singular_and_plural_name_variations() {
        let observations = observed(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/10 Kobold Workers slain" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Kobold Worker"))]) }}));
        assert_eq!(observations, []);
    }

    #[test]
    fn matches_evidence_observed_anywhere_in_the_session() {
        // The kill happens long after the objective sample: no time window around t=3.
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "monster", "text": "0/1 Kobold Vermin slain" }])) },
            "UnitGUID": { "target": stream([(250.0, json!("Creature-0-5208-0-7-299-000123"))]) },
            "UnitName": { "target": stream([(250.0, unit_name("Kobold Vermin"))]) }}));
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
            "UnitName": { "target": stream([(3.0, unit_name("Kobold Vermin"))]) }}));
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
                "npc": stream([(5.0, json!("Creature-0-5208-0-7-300-000456"))])},
            "UnitName": {
                "target": stream([(3.0, unit_name("Kobold Vermin"))]),
                "npc": stream([(5.0, unit_name("Kobold Vermin"))])}}));
        assert_eq!(id, 299.0);
    }

    #[test]
    fn falls_back_to_an_item_that_starts_the_quest_when_no_other_item_matches() {
        // GetLootSlotInfo: 7 = isQuestItem, 8 = questID of the quest the item starts, 9 = isActive.
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
            "GetLootSlotInfo": { "1": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": false, "8": 33, "9": false, "n": 10 }))]) }}));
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
            ]) }}));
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
            ]) }}));
        assert_eq!(id, 278398.0);
    }

    #[test]
    fn matches_an_item_objective_to_a_required_item_of_the_turn_in_window() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "92109": objectives(json!([{ "type": "item", "text": "0/5 Empty Vial" }])) },
            "GetQuestID": stream([(9.0, json!(92109))]),
            "GetQuestItemLink": { "required": { "1": stream([(9.0, json!("|cnIQ1:|Hitem:3371::::::::10:1485::::::::::|h[Empty Vial]|h|r"))]) } }}));
        assert_eq!(matches, [matched(ObjectiveKind::Item, "Empty Vial", "0/5 Empty Vial", 3371.0, 0)]);
    }

    #[test]
    fn matches_an_item_objective_to_an_item_a_merchant_sells() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "92109": objectives(json!([{ "type": "item", "text": "0/5 Empty Vial" }])) },
            "GetMerchantItemLink": { "4": stream([(5.0, json!("|cnIQ1:|Hitem:3371::::::::10:1485::::::::::|h[Empty Vial]|h|r"))]) }}));
        assert_eq!(id, 3371.0);
    }

    #[test]
    fn prefers_a_required_item_of_the_quest_over_a_same_named_looted_item() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": { "1": stream([(4.0, json!(ITEM_LINK))]) },
            "GetQuestID": stream([(9.0, json!(33))]),
            "GetQuestItemLink": { "required": { "1": stream([(9.0, json!("|Hitem:9999::::::::1::::::::::|h[Tough Wolf Meat]|h|r"))]) } }}));
        assert_eq!(id, 9999.0);
    }

    #[test]
    fn supports_legacy_flat_loot_streams_and_traces_without_get_locale() {
        let id = first_id(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Tough Wolf Meat: 0/8" }])) },
            "GetLootSlotLink": stream([(4.0, json!(ITEM_LINK))]),
            "GetLootSlotInfo": stream([(4.0, json!({ "2": "Tough Wolf Meat", "7": true, "n": 10 }))])}));
        assert_eq!(id, 750.0);
    }

    #[test]
    fn skips_non_en_us_objective_text() {
        let observations = observed(json!({
            "GetLocale": { "player": stream([(0.0, json!("deDE"))]) },
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "item", "text": "Wolfsfleisch: 0/8" }])) }}));
        assert_eq!(observations, []);
    }

    #[test]
    fn matches_a_kill_objective_that_ends_in_another_past_tense_verb() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "92465": objectives(json!([{ "type": "monster", "text": "0/6 Roiling Winds destroyed" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("Creature-0-5208-0-7-251143-000123"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Roiling Winds"))]) }}));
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
                "npc": stream([(3.0, json!("GameObject-0-5208-0-7-200-0000399"))])},
            "UnitName": {
                "target": stream([(3.0, unit_name("Ancient Seed"))]),
                "npc": stream([(3.0, unit_name("Ancient Seed Planted"))])}}));
        assert_eq!(id, 200.0);
    }

    #[test]
    fn does_not_strip_a_trailing_slain_from_non_monster_objective_names() {
        let matches = first_matches(json!({
            "C_QuestLog.GetQuestObjectives": { "33": objectives(json!([{ "type": "object", "text": "0/1 Bones of the Slain" }])) },
            "UnitGUID": { "target": stream([(3.0, json!("GameObject-0-5208-0-7-2843-0000399"))]) },
            "UnitName": { "target": stream([(3.0, unit_name("Bones of the Slain"))]) }}));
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
            ])) }}));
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
                ]},
            "UnitGUID": {
                "target": [
                    // An unrelated NPC targeted earlier in the session (noise).
                    { "t": 288.20600000001, "tp": 287.69539800001, "v": "Creature-0-6782-2991-380-251368-000031C01F" },
                    // The quest-objective kill: targeted well after the 0/8 objective sample.
                    { "t": 296.804, "tp": 296.29263139999, "v": "Creature-0-6782-2991-380-250873-0000326AFF" },
                ]},
            "UnitName": {
                "target": [
                    { "t": 288.20600000001, "tp": 287.69539800001, "v": { "1": "Elatrell Featherlight", "n": 2 } },
                    { "t": 296.804, "tp": 296.29263139999, "v": { "1": "Juvenile Vuldren", "n": 2 } },
                ]}}})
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

    // describe("progress matches that explain too few completions")

    // describe("npcs named only partly after what an objective did")

    // describe("npcs an objective names")

    // describe("objective slots")

    // describe("kill credits")
}
