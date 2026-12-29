//! Merges the folded observations into one value per entity and field, builds the records and
//! renders the output modules. Ports `finalize` of `extract/index.ts`, `finalizeLookups` of
//! `extract/lookups.ts` and `extract/questRelations.ts`.
//!
//! Merges run on typed values; each exported value is turned into the JS shape the TS writer
//! renders ([`Js`]) only when its record is built.

use crate::accumulator::{Accumulator, LookupAccumulator};
use crate::aggregate::Num;
use crate::js::format_number;
use crate::lua::{write_corrections, write_dynamic_corrections, write_lookup, write_quest_xp, Header, Js, LookupTable, Record};
use crate::merge::ignored::{
    is_ignored_giver, without_ignored_entities, without_ignored_ids, without_ignored_objectives, Giver, IGNORED_NPC_IDS, IGNORED_OBJECT_IDS,
};
use crate::merge::item::drops;
use crate::merge::npc::{friendly_to_faction, level, rank, spawns as npc_spawns};
use crate::merge::object::spawns as object_spawns;
use crate::merge::quest::character_requirements::{merge_character_requirements, CharacterCounts, CharacterRequirements};
use crate::merge::quest::characters::CharacterTally;
use crate::merge::quest::faction_split::{givers_by_faction, is_faction_split, FactionValues, SessionFactions};
use crate::merge::quest::required_skill::RequiredSkill;
use crate::merge::quest::turn_in_poi::{turn_in_poi_spawn, TurnInSpawn};
use crate::merge::quest::{finished_by, objectives, quest_xp, reputation_reward, required_level, started_by, trigger_end};
use crate::merge::resources::item_name_for;
use crate::merge::scalars::ScalarSummary;
use crate::observation::{Confidence, Observation};
use crate::observe::{MaxIds, MAX_IDS};
use crate::observers::quest::trigger_end::QuestTriggerEndValue;
use indexmap::IndexMap;
use serde::Serialize;
use spill::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

/// Lookup directory -> (locale, module) pairs.
pub type LookupModules = Vec<(&'static str, Vec<(String, String)>)>;

/// Rendered output: file name -> module, and the lookups.
pub struct Bundle {
    pub modules: Vec<(&'static str, String)>,
    pub lookups: LookupModules,
    /// Exported items, in the corrections or a lookup, without a name in the ItemSparse CSV of
    /// their locale, so their trace name is used: the CSVs may need an update. Ascending.
    pub items_missing_from_csv: Vec<ItemMissingFromCsv>,
}

/// lookups.ts `ItemMissingFromCsv`: an exported item and the locales whose ItemSparse CSV has no
/// name for it, sorted.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ItemMissingFromCsv {
    pub id: i64,
    pub locales: Vec<String>,
}

/// lookups.ts `mergeItemsMissingFromCsv`: items missing from the CSVs of several locales, as one
/// entry per item, ascending, with its locales sorted.
fn merge_items_missing_from_csv(missing: impl IntoIterator<Item = (i64, String)>) -> Vec<ItemMissingFromCsv> {
    let mut locales: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for (id, locale) in missing {
        locales.entry(id).or_default().insert(locale);
    }
    locales
        .into_iter()
        .map(|(id, locales)| ItemMissingFromCsv {
            id,
            locales: locales.into_iter().collect(),
        })
        .collect()
}

/// Records under construction: id -> fields in the order they were added.
#[derive(Default)]
struct Records(IndexMap<i64, Record>);

impl Records {
    /// emit/records.ts: the field is set on every entity that has a value for it. Fields appear
    /// in a record (and in the Lua output) in the order they are added.
    fn field<T>(&mut self, name: &str, values: &IndexMap<i64, T>, to_js: impl Fn(&T) -> Js) {
        for (&id, value) in values {
            self.0.entry(id).or_default().push((name.to_owned(), to_js(value)));
        }
    }

    /// Entities at or below `max_id` keep only the fields Forever changes on Classic data too.
    fn below_max_dropped(self, max_id: i64) -> IndexMap<i64, Record> {
        self.0
            .into_iter()
            .filter_map(|(id, record)| {
                let record = if id > max_id { record } else { classic_fields(record) };
                (!record.is_empty()).then_some((id, record))
            })
            .collect()
    }
}

/// Fields exported for entities Classic already knows as well: Forever renamed and reworded
/// some of them.
const CLASSIC_FIELDS: [&str; 3] = ["name", "objectivesText", "reputationReward"];

fn classic_fields(record: Record) -> Record {
    record.into_iter().filter(|(field, _)| CLASSIC_FIELDS.contains(&field.as_str())).collect()
}

fn ids(values: &[i64]) -> Js {
    Js::nums(values.iter().map(|&id| id as f64))
}

/// `{[zoneID]: [[x, y], ...]}`.
fn zone_coordinates(zones: impl IntoIterator<Item = (f64, Vec<[f64; 2]>)>) -> Js {
    Js::object(
        zones
            .into_iter()
            .map(|(zone, coordinates)| (format_number(zone), Js::Array(coordinates.into_iter().map(|[x, y]| Js::nums([x, y])).collect()))),
    )
}

/// NPCs that can be spawned anywhere in the world, so their spawns and zoneID are never exported
/// (TS emit/npc.ts).
const SPAWN_ANYWHERE_NPC_IDS: [i64; 5] = [
    271929, // Shen'dorei Windwell
    // Profession NPCs players place
    242498, // Engineering, tier 1
    254695, // Engineering, tier 2
    259224, // Mining, tier 2
    260105, // Herbalism, tier 3
];

/// Objects that can be placed anywhere in the world, so their spawns and zoneID are never exported
/// (TS emit/object.ts).
const SPAWN_ANYWHERE_OBJECT_IDS: [i64; 80] = [
    // Profession objects players place
    651953, // First Aid, tier 1
    612091, // First Aid, tier 2
    612110, // First Aid, tier 4
    529161, // Cooking, tier 1
    630660, // Cooking, tier 2
    612073, // Cooking, tier 2
    650137, // Cooking, tier 3
    612132, // Cooking, tier 4
    651954, // Fishing, tier 1
    612090, // Fishing, tier 2
    612092, // Fishing, tier 3
    651948, // Alchemy, tier 1
    612120, // Alchemy, tier 2
    612139, // Alchemy, tier 3
    528996, // Leatherworking, tier 1
    612122, // Leatherworking, tier 2
    612140, // Leatherworking, tier 3
    651952, // Enchanting, tier 1
    612130, // Enchanting, tier 2
    612143, // Enchanting, tier 3
    612145, // Engineering, tier 3
    612350, // Tailoring, tier 1
    612351, // Tailoring, tier 1
    612123, // Tailoring, tier 2
    612142, // Tailoring, tier 4
    651950, // Blacksmithing, tier 1
    612125, // Blacksmithing, tier 2
    612136, // Blacksmithing, tier 3
    651956, // Mining, tier 1
    612134, // Mining, tier 3
    612275, // Skinning, tier 1
    612088, // Skinning, tier 2
    612082, // Skinning, tier 3
    651955, // Herbalism, tier 1
    612087, // Herbalism, tier 2
    // Herbs players plant
    657380, // Silverleaf
    657382, // Peacebloom
    657383, // Earthroot
    657384, // Mageroyal
    657385, // Briarthorn
    657386, // Bruiseweed
    657387, // Wild Steelbloom
    657388, // Kingsblood
    657389, // Grave Moss
    657390, // Liferoot
    657391, // Fadeleaf
    657392, // Khadgar's Whisker
    657393, // Wintersbite
    657394, // Stranglekelp
    657395, // Firebloom
    657396, // Purple Lotus
    657397, // Goldthorn
    657398, // Arthas' Tears
    657399, // Sungrass
    657400, // Blindweed
    657401, // Ghost Mushroom
    657402, // Gromsblood
    657403, // Golden Sansam
    657404, // Dreamfoil
    657405, // Mountain Silversage
    657406, // Icecap
    657408, // Plaguebloom
    657409, // Black Lotus
    657410, // Demonsage
    657411, // Marefoil
    657454, // Wilted Peacebloom
    657455, // Stunted Silverleaf
    657456, // Peacebloom
    657457, // Silverleaf
    657458, // Earthroot
    657459, // Mageroyal
    657460, // Briarthorn
    657461, // Bruiseweed
    657462, // Sungrass
    657463, // Gromsblood
    657464, // Golden Sansam
    657465, // Dreamfoil
    657466, // Mountain Silversage
    657467, // Plaguebloom
    657468, // Arthas' Tears
];

/// `values` without the entities of `spawn_anywhere`.
fn without_spawn_anywhere<T>(values: IndexMap<i64, T>, spawn_anywhere: &[i64]) -> IndexMap<i64, T> {
    values.into_iter().filter(|(id, _)| !spawn_anywhere.contains(id)).collect()
}

/// The values a merge decided to export (TS `onlyDefinedFacts`).
fn only_defined<T>(values: IndexMap<i64, Option<T>>) -> IndexMap<i64, T> {
    values.into_iter().filter_map(|(id, value)| value.map(|value| (id, value))).collect()
}

/// Two merged values per entity as two maps, in the same entity order.
fn unzip<A, B>(merged: IndexMap<i64, (A, B)>) -> (IndexMap<i64, A>, IndexMap<i64, B>) {
    merged.into_iter().map(|(id, (a, b))| ((id, a), (id, b))).unzip()
}

/// index.ts `withoutIgnoredGivers`: a merge of a quest's starters or finishers without the
/// observations of ignored NPCs and objects (merge/ignored.rs).
fn without_ignored_givers<T: Giver + Clone, R>(observations: &[Observation<T>], merge: impl Fn(&[Observation<T>]) -> R) -> R {
    let kept: Vec<Observation<T>> = observations.iter().filter(|obs| !is_ignored_giver(&obs.value)).cloned().collect();
    merge(&kept)
}

/// What a merge of a quest's starters or finishers gives for all of them (`seen`) and without
/// the ignored NPCs and objects (`exported`).
struct SeenAndExported<R> {
    seen: R,
    exported: R,
}

/// index.ts `seenAndExported`: a merge of a quest's starters or finishers as seen, which decides
/// its faction splits and turn-in points, and without the ignored NPCs and objects, which is
/// exported.
fn seen_and_exported<T: Giver + Clone, R>(observations: &[Observation<T>], merge: impl Fn(&[Observation<T>]) -> R) -> SeenAndExported<R> {
    SeenAndExported {
        seen: merge(observations),
        exported: without_ignored_givers(observations, &merge),
    }
}

fn started_by_js(value: &started_by::StartedByValue) -> Js {
    Js::object([
        ("creatures".to_owned(), ids(&value.creatures)),
        ("objects".to_owned(), ids(&value.objects)),
        ("items".to_owned(), ids(&value.items)),
    ])
}

fn finished_by_js(value: &finished_by::FinishedByValue) -> Js {
    Js::object([("creatures".to_owned(), ids(&value.creatures)), ("objects".to_owned(), ids(&value.objects))])
}

fn reputation_reward_js(rewards: &reputation_reward::QuestReputationRewardValue) -> Js {
    Js::Array(rewards.iter().map(|&(faction, amount)| Js::nums([faction, amount])).collect())
}

/// index.ts `factionSplitQuestValues`: the quest fields whose Alliance and Horde values differ, as
/// one record per quest and faction. The givers split when those seen or those exported differ;
/// the values exported leave out the ignored NPCs and objects (merge/ignored.rs), so a faction
/// left with no giver has no value of that field.
#[derive(Default)]
struct FactionSplits {
    alliance: IndexMap<i64, Record>,
    horde: IndexMap<i64, Record>,
}

impl FactionSplits {
    /// Sets `field` on the quest's record of each faction that has a value of it. Both factions
    /// get a record of the quest, which stays empty for one with no value of any field.
    fn add<R>(&mut self, field: &str, quest_id: i64, values: &FactionValues<R>, js: impl Fn(&R) -> Js) {
        for (records, value) in [(&mut self.alliance, &values.alliance), (&mut self.horde, &values.horde)] {
            let record = records.entry(quest_id).or_default();
            if let Some(value) = value {
                record.push((field.to_owned(), js(value)));
            }
        }
    }

    /// Adds the starters or finishers (`field`) of the quests whose factions differ in those seen
    /// or in those exported, and returns what was added: each faction's givers as exported, by
    /// quest.
    fn add_givers<R: PartialEq>(
        &mut self,
        field: &str,
        givers: IndexMap<i64, SeenAndExported<FactionValues<R>>>,
        js: impl Fn(&R) -> Js,
    ) -> Vec<(i64, FactionValues<R>)> {
        let mut split = Vec::new();
        let differ = |givers: &FactionValues<R>| is_faction_split(givers, |a, b| a == b);
        for (quest_id, SeenAndExported { seen, exported }) in givers {
            if differ(&seen) || differ(&exported) {
                self.add(field, quest_id, &exported, &js);
                split.push((quest_id, exported));
            }
        }
        split
    }

    /// Adds `field` for the quests whose factions decided on values that do not `print_alike`.
    fn add_others<R>(&mut self, field: &str, values: IndexMap<i64, FactionValues<R>>, print_alike: impl Fn(&R, &R) -> bool, js: impl Fn(&R) -> Js) {
        for (quest_id, values) in values {
            if is_faction_split(&values, &print_alike) {
                self.add(field, quest_id, &values, &js);
            }
        }
    }
}

/// index.ts `withFactionGivers`: the exported quest relations with the starters and finishers of
/// each faction's split values added, so NPCs and objects keep the relations of givers only one
/// faction's sessions accept. Each side becomes the ascending union of all.
fn with_faction_givers(
    mut relations: IndexMap<i64, (Option<Relation>, Option<Relation>)>,
    split_starters: &[(i64, FactionValues<started_by::StartedByValue>)],
    split_finishers: &[(i64, FactionValues<finished_by::FinishedByValue>)],
) -> IndexMap<i64, (Option<Relation>, Option<Relation>)> {
    fn union(side: &mut Option<Relation>, givers: impl IntoIterator<Item = (Vec<i64>, Vec<i64>)>) {
        let mut creatures: Vec<i64> = side.iter().flat_map(|relation| relation.creatures.iter().copied()).collect();
        let mut objects: Vec<i64> = side.iter().flat_map(|relation| relation.objects.iter().copied()).collect();
        let mut any = side.is_some();
        for (giver_creatures, giver_objects) in givers {
            any = true;
            creatures.extend(giver_creatures);
            objects.extend(giver_objects);
        }
        if !any {
            return;
        }
        for ids in [&mut creatures, &mut objects] {
            ids.sort_unstable();
            ids.dedup();
        }
        *side = Some(Relation { creatures, objects });
    }
    for (quest_id, givers) in split_starters {
        let (starts, _) = relations.entry(*quest_id).or_insert((None, None));
        let factions = [&givers.alliance, &givers.horde].into_iter().flatten();
        union(starts, factions.map(|value| (value.creatures.clone(), value.objects.clone())));
    }
    for (quest_id, givers) in split_finishers {
        let (_, ends) = relations.entry(*quest_id).or_insert((None, None));
        let factions = [&givers.alliance, &givers.horde].into_iter().flatten();
        union(ends, factions.map(|value| (value.creatures.clone(), value.objects.clone())));
    }
    relations
}

/// index.ts `matchedObjectiveCount`: the objectives matched to an id, the reputation pair as one.
fn matched_objective_count(value: &objectives::QuestObjectivesValue) -> usize {
    value.creatures.len() + value.objects.len() + value.items.len() + usize::from(value.reputation.is_some()) + value.kill_credits.len()
}

/// killCredit-review.json: per exported kill credit objective, the NPCs it names and those its
/// threshold left out (index.ts `killCreditReview`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KillCreditReviewEntry<'a> {
    quest_id: i64,
    index: usize,
    text: &'a str,
    kept: Vec<ReviewedNpcEntry<'a>>,
    dropped: Vec<ReviewedNpcEntry<'a>>,
}

#[derive(Serialize)]
struct ReviewedNpcEntry<'a> {
    #[serde(serialize_with = "js_number")]
    id: f64,
    name: &'a str,
    contributors: usize,
}

impl<'a> From<&'a objectives::ReviewedNpc> for ReviewedNpcEntry<'a> {
    fn from(npc: &'a objectives::ReviewedNpc) -> Self {
        ReviewedNpcEntry {
            id: npc.id,
            name: &npc.name,
            contributors: npc.contributors,
        }
    }
}

/// A number as `JSON.stringify` writes it: an integer without a fraction.
fn js_number<S: serde::Serializer>(value: &f64, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 2f64.powi(53) {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// The review of the kill credits of `quests` (`JSON.stringify(entries, null, 2)`).
fn kill_credit_review(quests: &[(i64, Record)], objectives: &IndexMap<i64, objectives::QuestObjectivesValue>) -> String {
    let entries: Vec<KillCreditReviewEntry> = quests
        .iter()
        .filter(|(_, record)| record.iter().any(|(field, _)| field == "objectives"))
        .flat_map(|&(quest_id, _)| {
            let reviews = objectives.get(&quest_id).map_or(&[][..], |value| &value.kill_credit_review);
            reviews.iter().map(move |review| (quest_id, review))
        })
        .map(|(quest_id, review)| KillCreditReviewEntry {
            quest_id,
            index: review.index,
            text: &review.text,
            kept: review.kept.iter().map(ReviewedNpcEntry::from).collect(),
            dropped: review.dropped.iter().map(ReviewedNpcEntry::from).collect(),
        })
        .collect();
    serde_json::to_string_pretty(&entries).expect("the review is JSON-representable")
}

/// requiredSkill-review.json: per exported requiredSkill, what decided it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RequiredSkillReviewEntry {
    quest_id: i64,
    #[serde(serialize_with = "js_number")]
    skill_line: f64,
    #[serde(serialize_with = "js_number")]
    skill: f64,
    acceptances: usize,
    contributors: usize,
    expected_without: f64,
    levels: Vec<LevelShareEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LevelShareEntry {
    level: i64,
    acceptances: usize,
    share_with: f64,
}

/// The review of the requiredSkill of `quests` (`JSON.stringify(entries, null, 2)`).
fn required_skill_review(quests: &[(i64, Record)], required_skill: &IndexMap<i64, RequiredSkill>) -> String {
    let entries: Vec<RequiredSkillReviewEntry> = quests
        .iter()
        .filter(|(_, record)| record.iter().any(|(field, _)| field == "requiredSkill"))
        .filter_map(|&(quest_id, _)| {
            let required = required_skill.get(&quest_id)?;
            Some(RequiredSkillReviewEntry {
                quest_id,
                skill_line: required.skill_line,
                skill: required.skill,
                acceptances: required.acceptances,
                contributors: required.contributors,
                expected_without: required.expected_without,
                levels: required
                    .levels
                    .iter()
                    .map(|share| LevelShareEntry {
                        level: share.level,
                        acceptances: share.acceptances,
                        share_with: share.share_with,
                    })
                    .collect(),
            })
        })
        .collect();
    serde_json::to_string_pretty(&entries).expect("the review is JSON-representable")
}

/// A quest's starters or finishers as exported: creatures and objects (starters also items).
struct Relation {
    creatures: Vec<i64>,
    objects: Vec<i64>,
}

/// questRelations.ts: npc/object questStarts and questEnds, the inverse of the exported quests'
/// startedBy and finishedBy, so both sides agree.
#[derive(Default)]
struct QuestRelations {
    quest_starts: Option<Vec<i64>>,
    quest_ends: Option<Vec<i64>>,
}

impl QuestRelations {
    fn fields(&self) -> Record {
        let mut fields = Vec::new();
        if let Some(starts) = &self.quest_starts {
            fields.push(("questStarts".to_owned(), ids(starts)));
        }
        if let Some(ends) = &self.quest_ends {
            fields.push(("questEnds".to_owned(), ids(ends)));
        }
        fields
    }
}

/// Inverts the exported relations; one pass per field, so questStarts is always created before questEnds.
fn invert_quest_relations(exported: &IndexMap<i64, (Option<Relation>, Option<Relation>)>) -> (IndexMap<i64, QuestRelations>, IndexMap<i64, QuestRelations>) {
    let mut npcs: IndexMap<i64, QuestRelations> = IndexMap::new();
    let mut objects: IndexMap<i64, QuestRelations> = IndexMap::new();
    let mut quest_ids: Vec<i64> = exported.keys().copied().collect();
    quest_ids.sort_unstable();
    for starts in [true, false] {
        for &quest_id in &quest_ids {
            let (started_by, finished_by) = &exported[&quest_id];
            let Some(relation) = (if starts { started_by } else { finished_by }) else {
                continue;
            };
            for (targets, entity_ids) in [(&mut npcs, &relation.creatures), (&mut objects, &relation.objects)] {
                for &id in entity_ids {
                    let relations = targets.entry(id).or_default();
                    let list = if starts { &mut relations.quest_starts } else { &mut relations.quest_ends };
                    list.get_or_insert_with(Vec::new).push(quest_id);
                }
            }
        }
    }
    (npcs, objects)
}

/// A record per entity (only its Classic fields at or below `max_id`), plus the quest relations
/// of every entity: quests always resolve their starters and finishers, even those below MAX_IDS.
fn with_quest_relations(records: Records, relations: &IndexMap<i64, QuestRelations>, max_id: i64) -> Vec<(i64, Record)> {
    let mut merged = records.below_max_dropped(max_id);
    for (&id, relation) in relations {
        merged.entry(id).or_default().extend(relation.fields());
    }
    merged.into_iter().collect()
}

/// A record per item, plus itemKeys.startQuest for every item that starts an exported new quest,
/// also items below MAX_IDS. Questie has one quest per item: an item starting several takes the
/// lowest. The items only one faction's sessions accept count too (`split_starters`).
fn with_start_quests(
    mut items: IndexMap<i64, Record>,
    started_by: &IndexMap<i64, started_by::StartedByValue>,
    split_starters: &[(i64, FactionValues<started_by::StartedByValue>)],
    exported: &IndexMap<i64, (Option<Relation>, Option<Relation>)>,
    max_quest: i64,
) -> Vec<(i64, Record)> {
    let mut start_quests: BTreeMap<i64, i64> = BTreeMap::new();
    let pooled = started_by.iter().map(|(&quest_id, value)| (quest_id, &value.items));
    let split = split_starters.iter().flat_map(|(quest_id, values)| {
        [&values.alliance, &values.horde]
            .into_iter()
            .flatten()
            .map(move |value| (*quest_id, &value.items))
    });
    for (quest_id, item_ids) in pooled.chain(split) {
        if quest_id <= max_quest || !exported.contains_key(&quest_id) {
            continue;
        }
        for &item_id in item_ids {
            start_quests
                .entry(item_id)
                .and_modify(|lowest| *lowest = (*lowest).min(quest_id))
                .or_insert(quest_id);
        }
    }
    for (item_id, quest_id) in start_quests {
        items.entry(item_id).or_default().push(("startQuest".to_owned(), Js::Num(quest_id as f64)));
    }
    items.into_iter().collect()
}

/// The name the client gives a unit whose name it does not know yet (UNKNOWNOBJECT, per locale).
/// It is no name: the NPC keeps the one other sessions saw.
const UNKNOWN_NPC_NAMES: [&str; 9] = [
    "Unknown",
    "Unbekannt",
    "Inconnu",
    "Entidad desconocida",
    "Desconhecido",
    "Неизвестно",
    "무엇인가",
    "未知目标",
    "未知",
];

fn without_unknown_npc_names(names: &mut ScalarSummary<String>) {
    names.retain(|name| !UNKNOWN_NPC_NAMES.contains(&name.as_str()));
}

/// Merges every field and renders the modules. Each log of observations is read back (one segment
/// at a time) where its field is merged; fields merged for two outputs are read once for both.
pub fn finalize(mut acc: Accumulator, source_file_count: usize, generated_at: &str) -> Result<Bundle> {
    without_unknown_npc_names(&mut acc.npc_name);
    acc.lookups.npc_name.values_mut().for_each(without_unknown_npc_names);
    let max = MAX_IDS;
    let header = Header {
        source_file_count,
        session_count: acc.session_count(),
        generated_at,
    };

    // Blizzard moves quests to other zones (Loch Modan took over some of Dun Morogh's in November
    // 2026): the newest zone wins, also when clients still report the old one.
    let zone_or_sort = acc.zone_or_sort.aggregate_newest_taken_over();
    // For the quests above the Classic maximum, the faction each session saw it as: their starters
    // and finishers are merged once per faction too, for the Dynamic Corrections. Quests known from
    // Classic already have their faction corrections in QuestieDB.
    let session_factions = only_defined(
        acc.quest_factions
            .finish()?
            .merge(|observations| (observations[0].entity_id > max.quest).then(|| SessionFactions::new(observations)))?,
    );
    let by_faction = |id: i64| (id > max.quest).then(|| session_factions.get(&id));
    let (finished_by_both, finished_by_factions) = unzip(acc.finished_by.finish()?.merge(|observations| {
        let id = observations[0].entity_id;
        let of_factions = |factions| seen_and_exported(observations, |givers| givers_by_faction(givers, factions, finished_by::merge));
        (seen_and_exported(observations, finished_by::merge), by_faction(id).map(of_factions))
    })?);
    // The turn-in points are placed on the finishers as seen, though the ignored ones are left
    // out of the export.
    let seen_finished_by = only_defined(finished_by_both.iter().map(|(&id, both)| (id, both.seen.clone())).collect());
    let finished_by = only_defined(finished_by_both.into_iter().map(|(id, both)| (id, both.exported)).collect());
    // Quest turn-in POIs are spawns of the quest's single finisher: they join its spawn
    // observations, after those (TS `store.groups([key, extraKey])`), in fold order.
    let (mut npc_spawns, mut object_spawns) = (acc.npc_spawns, acc.object_spawns);
    acc.turn_in_poi.finish()?.for_each(|poi| match turn_in_poi_spawn(&poi, &seen_finished_by) {
        Some(TurnInSpawn::Npc(spawn)) => npc_spawns.add([spawn]),
        Some(TurnInSpawn::Object(spawn)) => object_spawns.add([spawn]),
        None => Ok(()),
    })?;

    let quest_level = acc.quest_level.aggregate();
    let quest_xp_rows: Vec<(i64, f64, f64)> = acc
        .quest_xp
        .finish()?
        .merge(|observations| {
            let level = quest_level.get(&observations[0].entity_id).map(|level| level.0);
            quest_xp::merge(observations, level).zip(level)
        })?
        .into_iter()
        .filter_map(|(quest_id, merged)| merged.map(|(xp, level)| (quest_id, level, xp)))
        .collect();

    let (started_by, started_by_factions) = unzip(acc.started_by.finish()?.merge(|observations| {
        let id = observations[0].entity_id;
        let of_factions = |factions| seen_and_exported(observations, |givers| givers_by_faction(givers, factions, started_by::merge));
        (without_ignored_givers(observations, started_by::merge), by_faction(id).map(of_factions))
    })?);
    let started_by = only_defined(started_by);
    let friendly_to_faction = acc.npc_friendly_to_faction.finish()?.merge(friendly_to_faction::merge)?;
    let mut required_skill = acc.quest_professions.required_skills();
    let character_requirements = merge_all_character_requirements(&acc.quest_characters, &acc.character_levels, &mut required_skill);
    let required_races: IndexMap<i64, f64> = character_requirements
        .iter()
        .filter_map(|(&id, value)| Some((id, value.required_races?)))
        .collect();
    let required_classes: IndexMap<i64, f64> = character_requirements
        .iter()
        .filter_map(|(&id, value)| Some((id, value.required_classes?)))
        .collect();

    // Forever reveals a quest's objectives in stages: the highest count two sessions saw.
    let objective_count = acc.objective_count.aggregate_highest();
    let sessions = &acc.sessions;
    // Each triggerEnd with the highest confidence of its observations; a merge that exports
    // nothing leaves the quest out. Its credited objectives' completions are read along: the
    // objectives' progress matches must explain a share of them (TS reads the triggerEnd
    // observations with the objectives').
    let (merged_trigger_ends, completions) = unzip(acc.trigger_end.finish()?.merge(|obs| {
        let confidence = obs.iter().map(|o| o.confidence).max().unwrap_or(Confidence::Low);
        let merged = trigger_end::merge(obs, zone_or_sort.get(&obs[0].entity_id).map(|zone| zone.0)).map(|value| (value, confidence));
        (merged, trigger_end::credit_completions(obs, |session| sessions.contributor(session)))
    })?);
    let merged_trigger_ends: IndexMap<i64, (QuestTriggerEndValue, Confidence)> = only_defined(merged_trigger_ends);
    let no_completions = HashMap::new();
    // Objectives left without any objective (every match of the quest was rejected) are dropped.
    let merged_objectives: IndexMap<i64, objectives::QuestObjectivesValue> = acc
        .objectives
        .finish()?
        .merge(|observations| {
            let completions = completions.get(&observations[0].entity_id).unwrap_or(&no_completions);
            without_ignored_objectives(objectives::merge(observations, |session| sessions.contributor(session), completions))
        })?
        .into_iter()
        .filter(|(_, value)| matched_objective_count(value) > 0)
        .collect();
    // A quest's objectives and triggerEnd are kept only when together they cover every objective
    // the API reports. Event objectives are not counted by the API, so their triggerEnds (high and
    // low confidence) are always kept. A triggerEnd of a credited monster objective (medium
    // confidence) stands for exactly one objective: when the matched ids already cover every
    // objective, its sessions just never targeted the NPC they killed; when more than one objective
    // is left, the quest cannot be told completely, so neither is exported.
    let is_credit = |id: &i64| merged_trigger_ends.get(id).is_some_and(|(_, confidence)| *confidence == Confidence::Medium);
    let covers = |id: &i64, credit: bool| {
        let matched = merged_objectives.get(id).map_or(0, matched_objective_count);
        objective_count.get(id) == Some(&Num((matched + usize::from(credit)) as f64))
    };
    let quest_objectives: IndexMap<i64, objectives::QuestObjectivesValue> = merged_objectives
        .iter()
        .filter(|(id, _)| covers(id, false) || (is_credit(id) && covers(id, true)))
        .map(|(&id, value)| (id, value.clone()))
        .collect();
    let trigger_end: IndexMap<i64, QuestTriggerEndValue> = merged_trigger_ends
        .iter()
        .filter(|(id, _)| !is_credit(id) || covers(id, true))
        .map(|(&id, (value, _))| (id, value.clone()))
        .collect();
    // requiredLevel never exceeds questLevel.
    let required_level: IndexMap<i64, f64> = acc
        .required_level
        .finish()?
        .merge(required_level::merge)?
        .into_iter()
        .map(|(id, required)| match quest_level.get(&id) {
            Some(level) if required > level.0 => (id, level.0),
            _ => (id, required),
        })
        .collect();

    // The order of the field calls is the order of the fields in the Lua output (TS: the order of
    // the QuestFacts / NpcFacts / ... object literals in extract/index.ts).
    let mut quests = Records::default();
    let quest_names = acc.quest_name.aggregate_newest();
    quests.field("name", &quest_names, |name| Js::str(name));
    quests.field("questLevel", &quest_level, |level| Js::Num(level.0));
    quests.field("requiredLevel", &required_level, |level| Js::Num(*level));
    quests.field("zoneOrSort", &zone_or_sort, |zone| Js::Num(zone.0));
    quests.field("objectives", &quest_objectives, |value| {
        let reputation: Vec<f64> = value.reputation.map(|(faction, standing)| vec![faction, standing]).unwrap_or_default();
        let positions = [("1", &value.creatures), ("2", &value.objects), ("3", &value.items), ("4", &reputation)];
        let kill_credits = (!value.kill_credits.is_empty()).then(|| {
            let credits = value.kill_credits.iter().map(|credit| {
                let icon = credit.icon.map(|icon| ("icon".to_owned(), Js::str(icon.name())));
                Js::object(
                    [
                        ("ids".to_owned(), Js::nums(credit.ids.iter().copied())),
                        ("baseId".to_owned(), Js::Num(credit.base_id)),
                    ]
                    .into_iter()
                    .chain(icon),
                )
            });
            ("5".to_owned(), Js::Array(credits.collect()))
        });
        let icons = (!value.creature_icons.is_empty()).then(|| {
            let icons = value.creature_icons.iter().map(|&(id, icon)| (format_number(id), Js::str(icon.name())));
            ("creatureIcons".to_owned(), Js::object(icons))
        });
        Js::object(
            positions
                .into_iter()
                .filter(|(_, list)| !list.is_empty())
                .map(|(key, list)| (key.to_owned(), Js::nums(list.iter().copied())))
                .chain(kill_credits)
                .chain(icons),
        )
    });
    quests.field("objectivesText", &acc.objectives_text.aggregate(), |lines| {
        Js::Array(lines.iter().map(Js::str).collect())
    });
    quests.field("triggerEnd", &trigger_end, |value| {
        let locations = value
            .locations
            .iter()
            .map(|(zone, coordinates)| (*zone, coordinates.iter().map(|&(x, y)| [x, y]).collect()));
        Js::Array(vec![Js::str(&value.text), zone_coordinates(locations)])
    });
    quests.field("startedBy", &started_by, started_by_js);
    quests.field("requiredRaces", &required_races, |mask| Js::Num(*mask));
    quests.field("requiredClasses", &required_classes, |mask| Js::Num(*mask));
    quests.field("requiredSkill", &required_skill, |required| Js::nums([required.skill_line, required.skill]));
    quests.field("finishedBy", &finished_by, finished_by_js);
    let server_time = |session| sessions.server_time(session);
    let (reputation_reward, reputation_reward_factions) = unzip(acc.reputation_reward.finish()?.merge(|observations| {
        let new_quest = observations[0].entity_id > max.quest;
        (
            reputation_reward::merge(observations, &server_time),
            new_quest.then(|| reputation_reward::merge_by_faction(observations, &server_time)),
        )
    })?);
    quests.field("reputationReward", &only_defined(reputation_reward), reputation_reward_js);

    // Values that differ between Alliance and Horde go into Dynamic Corrections of each faction, in
    // this order of fields. The static quest corrections leave them out, but the NPCs and objects
    // keep both factions' relations.
    let mut faction_splits = FactionSplits::default();
    let split_finishers = faction_splits.add_givers("finishedBy", only_defined(finished_by_factions), finished_by_js);
    let split_starters = faction_splits.add_givers("startedBy", only_defined(started_by_factions), started_by_js);
    faction_splits.add_others(
        "reputationReward",
        only_defined(reputation_reward_factions),
        reputation_reward::print_alike,
        reputation_reward_js,
    );

    // Quest givers and enders stand still, so they get a single spawn per zone.
    let mut quest_npc_ids = HashSet::new();
    let mut quest_object_ids = HashSet::new();
    for id in quests.0.keys() {
        let starters = started_by.get(id).map(|v| (&v.creatures, &v.objects));
        let finishers = finished_by.get(id).map(|v| (&v.creatures, &v.objects));
        for (creatures, objects) in starters.into_iter().chain(finishers) {
            quest_npc_ids.extend(creatures.iter().copied());
            quest_object_ids.extend(objects.iter().copied());
        }
    }

    let npc_level = only_defined(acc.npc_level.finish()?.merge(level::merge)?);
    let (npc_spawns, npc_zones) = unzip(
        npc_spawns
            .finish()?
            .merge_parallel(|id, obs| (npc_spawns::merge_spawns(obs, quest_npc_ids.contains(&id)), npc_spawns::merge_zone_id(obs)))?,
    );
    let (npc_spawns, npc_zones) = (
        without_spawn_anywhere(npc_spawns, &SPAWN_ANYWHERE_NPC_IDS),
        without_spawn_anywhere(npc_zones, &SPAWN_ANYWHERE_NPC_IDS),
    );
    let mut npcs = Records::default();
    npcs.field("name", &acc.npc_name.aggregate_newest(), |name| Js::str(name));
    // "" means the NPC has no subname, which is Questie's default.
    let npc_sub_names: IndexMap<i64, String> = acc
        .npc_sub_name
        .aggregate_agreed()
        .into_iter()
        .filter(|(_, sub_name)| !sub_name.is_empty())
        .collect();
    npcs.field("subName", &npc_sub_names, |sub_name| Js::str(sub_name));
    npcs.field("minLevel", &npc_level, |range| Js::Num(range.min));
    npcs.field("maxLevel", &npc_level, |range| Js::Num(range.max));
    npcs.field("spawns", &npc_spawns, |spawns| zone_coordinates(spawns.iter().cloned()));
    npcs.field("zoneID", &npc_zones, |zone| Js::Num(*zone));
    npcs.field("friendlyToFaction", &only_defined(friendly_to_faction), |factions| Js::str(*factions));
    npcs.field("rank", &only_defined(acc.npc_rank.finish()?.merge(rank::merge)?), |rank| Js::Num(*rank as f64));
    // Nothing of an ignored NPC is exported: TS emit/npc.ts leaves it out of every field.
    npcs.0 = without_ignored_entities(npcs.0, &IGNORED_NPC_IDS);

    let mut items = Records::default();
    // Names from the ItemSparse CSV have no random suffix ("of the Bear"); trace names only for
    // items it lacks.
    let item_names: IndexMap<i64, String> = acc
        .item_name
        .aggregate_newest()
        .into_iter()
        .map(|(id, name)| (id, item_name_for("enUS", id).map_or(name, str::to_owned)))
        .collect();
    items.field("name", &item_names, |name| Js::str(name));
    let npc_drops = drops::without_world_drops(acc.npc_drops.finish()?.merge(drops::merge_npc_drops)?);
    let object_drops = drops::without_world_drops(acc.object_drops.finish()?.merge(drops::merge_object_drops)?);
    let npc_drops = without_ignored_ids(npc_drops, &IGNORED_NPC_IDS);
    let object_drops = without_ignored_ids(object_drops, &IGNORED_OBJECT_IDS);
    items.field("npcDrops", &npc_drops, |drops| ids(drops));
    items.field("objectDrops", &object_drops, |drops| ids(drops));

    let (object_spawns, object_zones) = unzip(object_spawns.finish()?.merge_parallel(|id, obs| {
        (
            object_spawns::merge_spawns(obs, quest_object_ids.contains(&id)),
            object_spawns::merge_zone_id(obs),
        )
    })?);
    let (object_spawns, object_zones) = (
        without_spawn_anywhere(object_spawns, &SPAWN_ANYWHERE_OBJECT_IDS),
        without_spawn_anywhere(object_zones, &SPAWN_ANYWHERE_OBJECT_IDS),
    );
    let mut objects = Records::default();
    objects.field("name", &acc.object_name.aggregate_agreed_or_uncontested(), |name| Js::str(name));
    objects.field("spawns", &object_spawns, |spawns| zone_coordinates(spawns.iter().cloned()));
    objects.field("zoneID", &object_zones, |zone| Js::Num(*zone));
    // Nothing of an ignored object is exported: TS emit/object.ts leaves it out of every field.
    objects.0 = without_ignored_entities(objects.0, &IGNORED_OBJECT_IDS);

    // Quests below MAX_IDS are already known to Questie: they keep only their name, objectives text
    // and reputation reward, but may be started or finished by new npcs/objects: those relations
    // are exported on the quest, and below on the entity.
    let mut exported_quests: Vec<(i64, Record)> = Vec::new();
    let mut exported_relations: IndexMap<i64, (Option<Relation>, Option<Relation>)> = IndexMap::new();
    for (id, record) in quests.0 {
        let starters = started_by.get(&id);
        let finishers = finished_by.get(&id);
        let (record, starts, ends) = if id > max.quest {
            let starts = starters.map(|v| Relation {
                creatures: v.creatures.clone(),
                objects: v.objects.clone(),
            });
            let ends = finishers.map(|v| Relation {
                creatures: v.creatures.clone(),
                objects: v.objects.clone(),
            });
            (record, starts, ends)
        } else {
            let (relations, starts, ends) = relations_to_new_entities(
                starters.map(|v| (&v.creatures, &v.objects)),
                finishers.map(|v| (&v.creatures, &v.objects)),
                &max,
            );
            let mut record = classic_fields(record);
            record.extend(relations);
            (record, starts, ends)
        };
        if !record.is_empty() {
            exported_quests.push((id, record));
            exported_relations.insert(id, (starts, ends));
        }
    }
    // The static quest corrections leave split values out, but the NPCs and objects keep both
    // factions' relations, also those of givers that only one faction's sessions accept.
    let exported_relations = with_faction_givers(exported_relations, &split_starters, &split_finishers);
    let (npc_relations, object_relations) = invert_quest_relations(&exported_relations);
    let static_quests: Vec<(i64, Record)> = exported_quests
        .into_iter()
        .filter_map(|(id, record)| {
            // A faction left with no giver has no value of the field, so a field is split when
            // either faction has it.
            let splits = [faction_splits.alliance.get(&id), faction_splits.horde.get(&id)];
            let is_split = |field: &str| splits.iter().flatten().any(|split| split.iter().any(|(split_field, _)| split_field == field));
            let kept: Record = record.into_iter().filter(|(field, _)| !is_split(field)).collect();
            (!kept.is_empty()).then_some((id, kept))
        })
        .collect();

    let dynamic_quest_names: HashMap<i64, String> = faction_splits
        .alliance
        .keys()
        .filter_map(|id| Some((*id, quest_names.get(id)?.clone())))
        .collect();
    let exported_items: Vec<(i64, Record)> = with_start_quests(items.below_max_dropped(max.item), &started_by, &split_starters, &exported_relations, max.quest);
    let (lookups, lookup_items_missing) = finalize_lookups(&acc.lookups);
    let items_missing_from_csv = merge_items_missing_from_csv(
        exported_items
            .iter()
            .map(|&(id, _)| id)
            .filter(|&id| item_name_for("enUS", id).is_none())
            .map(|id| (id, "enUS".to_owned()))
            .chain(lookup_items_missing),
    );
    Ok(Bundle {
        modules: vec![
            (
                "foreverNpcTraces.lua",
                write_corrections("ForeverNpcTraces", "npcKeys", &with_quest_relations(npcs, &npc_relations, max.npc), &header),
            ),
            (
                "foreverQuestTraces.lua",
                write_corrections("ForeverQuestTraces", "questKeys", &static_quests, &header),
            ),
            (
                "foreverItemTraces.lua",
                write_corrections("ForeverItemTraces", "itemKeys", &exported_items, &header),
            ),
            (
                "foreverObjectTraces.lua",
                write_corrections(
                    "ForeverObjectTraces",
                    "objectKeys",
                    &with_quest_relations(objects, &object_relations, max.object),
                    &header,
                ),
            ),
            ("xpDB-traces.lua", write_quest_xp(&quest_xp_rows, &header)),
            (
                "foreverQuestDynamicTraces.lua",
                write_dynamic_corrections(
                    "ForeverQuestDynamicTraces",
                    "questKeys",
                    &faction_splits.alliance.into_iter().collect::<Vec<_>>(),
                    &faction_splits.horde.into_iter().collect::<Vec<_>>(),
                    &header,
                    &dynamic_quest_names,
                ),
            ),
            ("killCredit-review.json", kill_credit_review(&static_quests, &quest_objectives)),
            ("requiredSkill-review.json", required_skill_review(&static_quests, &required_skill)),
        ],
        lookups,
        items_missing_from_csv,
    })
}

type Ids<'r> = (&'r Vec<i64>, &'r Vec<i64>);

/// For a quest below MAX_IDS: only its starters and finishers that are new npcs or objects.
fn relations_to_new_entities(starters: Option<Ids>, finishers: Option<Ids>, max: &MaxIds) -> (Record, Option<Relation>, Option<Relation>) {
    let new_only = |(creatures, objects): Ids| Relation {
        creatures: creatures.iter().copied().filter(|&id| id > max.npc).collect(),
        objects: objects.iter().copied().filter(|&id| id > max.object).collect(),
    };
    let mut record = Vec::new();
    let starts = starters.map(new_only).filter(|r| !r.creatures.is_empty() || !r.objects.is_empty());
    if let Some(r) = &starts {
        record.push((
            "startedBy".to_owned(),
            Js::object([
                ("creatures".to_owned(), ids(&r.creatures)),
                ("objects".to_owned(), ids(&r.objects)),
                ("items".to_owned(), ids(&[])),
            ]),
        ));
    }
    let ends = finishers.map(new_only).filter(|r| !r.creatures.is_empty() || !r.objects.is_empty());
    if let Some(r) = &ends {
        record.push((
            "finishedBy".to_owned(),
            Js::object([("creatures".to_owned(), ids(&r.creatures)), ("objects".to_owned(), ids(&r.objects))]),
        ));
    }
    (record, starts, ends)
}

/// index.ts `playedCounts`: characters played per (raceId, classId): the most contributors the
/// combination had at any one level, as a character is seen at every level it played.
fn played_counts(character_levels: &CharacterTally) -> CharacterCounts {
    let mut counts = CharacterCounts::new();
    for (_, characters) in character_levels.counts() {
        for (character, count) in characters {
            let most = counts.entry(character).or_insert(0);
            *most = (*most).max(count);
        }
    }
    counts
}

/// index.ts `mergeAllCharacterRequirements`: requiredRaces and requiredClasses of every quest the
/// characters of the sessions saw, counted by their distinct contributors. Quests that need a
/// profession (`required_skill`) are open to every class and to the races of the factions seen,
/// unless a single class took them: no quest needs both, and a class often takes up the same
/// profession, so the profession is dropped from `required_skill`. Characters of several classes
/// are no such sign: some classes rarely take up a profession.
fn merge_all_character_requirements(
    quest_characters: &CharacterTally,
    character_levels: &CharacterTally,
    required_skill: &mut IndexMap<i64, RequiredSkill>,
) -> IndexMap<i64, CharacterRequirements> {
    let played = played_counts(character_levels);
    quest_characters
        .counts()
        .map(|(quest_id, sightings)| {
            let by_class = merge_character_requirements(&sightings, &played, false);
            // Counted, not read off the mask: one that every class played took reads every class.
            let mut classes = sightings.iter().filter(|&(_, &count)| count > 0).map(|(&(_, class_id), _)| class_id);
            let one_class = classes.next().is_some_and(|first| classes.all(|class_id| class_id == first));
            if one_class {
                required_skill.shift_remove(&quest_id);
            }
            let profession = required_skill.contains_key(&quest_id);
            let requirements = if profession {
                merge_character_requirements(&sightings, &played, true)
            } else {
                by_class
            };
            (quest_id, requirements)
        })
        .collect()
}

/// lookups.ts `valuesFor`: one value per entity in `locale`, Classic ones included, chosen by `aggregate`.
fn values_for<T: Eq + Hash>(
    by_locale: &IndexMap<String, ScalarSummary<T>>,
    locale: &str,
    aggregate: impl Fn(&ScalarSummary<T>) -> IndexMap<i64, T>,
) -> IndexMap<i64, T> {
    by_locale.get(locale).map(aggregate).unwrap_or_default()
}

fn sorted_locales<T: Eq + Hash>(by_locale: &IndexMap<String, ScalarSummary<T>>) -> Vec<String> {
    let mut locales: Vec<String> = by_locale.keys().cloned().collect();
    locales.sort();
    locales
}

/// lookups.ts `finalizeLookups`: per entity and locale, a Questie l10n module of every observed
/// id (unlike the corrections, Classic ones too). Names can change over time (a renamed NPC), so
/// the newest one wins, except that an NPC that spawns as male and as female has both forms of its
/// name, and the choice between them must not depend on the newest session. Subnames rarely change but are sometimes attached to the wrong NPC, so
/// they need agreement between sessions. Object names never change, but a looted object can be
/// named after a neighbour whose tooltip was last shown, so they need it too, unless no other name
/// was observed (a rare object is seen in one session). Objective texts use the default policy.
///
/// Also returns the items without a name in the ItemSparse CSV of a locale they are written for,
/// with that locale, in no particular order.
fn finalize_lookups(acc: &LookupAccumulator) -> (LookupModules, Vec<(i64, String)>) {
    let mut npcs = Vec::new();
    for locale in sorted_locales(&acc.npc_name) {
        let sub_names = values_for(&acc.npc_sub_name, &locale, ScalarSummary::aggregate_agreed);
        let entries: Vec<(i64, Js)> = values_for(&acc.npc_name, &locale, ScalarSummary::aggregate_newest_name)
            .into_iter()
            .map(|(id, name)| {
                // "" means the NPC has no subname.
                let sub_name = sub_names.get(&id).filter(|sub_name| !sub_name.is_empty());
                (id, Js::Array(vec![Js::Str(name), sub_name.map_or(Js::Null, Js::str)]))
            })
            .collect();
        if !entries.is_empty() {
            npcs.push((locale.clone(), write_lookup(LookupTable::Npc, &locale, &entries)));
        }
    }
    let mut quests = Vec::new();
    for locale in sorted_locales(&acc.quest_name) {
        let objectives = values_for(&acc.objectives_text, &locale, ScalarSummary::aggregate);
        // Quests without an observed title are left out: Questie needs the title.
        let entries: Vec<(i64, Js)> = values_for(&acc.quest_name, &locale, ScalarSummary::aggregate_newest)
            .into_iter()
            .map(|(id, name)| {
                let text = objectives.get(&id).map_or(Js::Null, |lines| Js::Array(lines.iter().map(Js::str).collect()));
                (id, Js::Array(vec![Js::Str(name), text]))
            })
            .collect();
        if !entries.is_empty() {
            quests.push((locale.clone(), write_lookup(LookupTable::Quest, &locale, &entries)));
        }
    }
    let names = |by_locale: &IndexMap<String, ScalarSummary<String>>,
                 table: LookupTable,
                 aggregate: fn(&ScalarSummary<String>) -> IndexMap<i64, String>|
     -> Vec<(String, String)> {
        sorted_locales(by_locale)
            .into_iter()
            .filter_map(|locale| {
                let entries: Vec<(i64, Js)> = values_for(by_locale, &locale, aggregate)
                    .into_iter()
                    .map(|(id, name)| (id, Js::Str(name)))
                    .collect();
                (!entries.is_empty()).then(|| {
                    let module = write_lookup(table, &locale, &entries);
                    (locale, module)
                })
            })
            .collect()
    };
    let mut items = Vec::new();
    let mut items_missing_from_csv = Vec::new();
    for locale in sorted_locales(&acc.item_name) {
        // Names from the locale's ItemSparse CSV have no random suffix ("des Bären"); trace names
        // only for items it lacks.
        let entries: Vec<(i64, Js)> = values_for(&acc.item_name, &locale, ScalarSummary::aggregate_newest)
            .into_iter()
            .map(|(id, name)| {
                let csv_name = item_name_for(&locale, id);
                if csv_name.is_none() {
                    items_missing_from_csv.push((id, locale.clone()));
                }
                (id, Js::Str(csv_name.map_or(name, str::to_owned)))
            })
            .collect();
        if !entries.is_empty() {
            items.push((locale.clone(), write_lookup(LookupTable::Item, &locale, &entries)));
        }
    }
    let lookups = vec![
        ("lookupNpcs", npcs),
        ("lookupQuests", quests),
        ("lookupItems", items),
        (
            "lookupObjects",
            names(&acc.object_name, LookupTable::Object, ScalarSummary::aggregate_agreed_or_uncontested),
        ),
    ];
    (lookups, items_missing_from_csv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::SessionScalars;
    use crate::merge::quest::givers::MIN_GIVER_SESSIONS;
    use crate::observation::{Confidence, Localized, Observation};
    use crate::observe::StagedSession;
    use crate::observers::item::npc_drops::NpcDrop;
    use crate::observers::item::object_drops::ObjectDrop;
    use crate::observers::quest::characters::ProfessionsValue;
    use crate::observers::quest::finished_by::FinishedByFinisher;
    use crate::observers::quest::objectives::{per_session, ObjectiveKind, ObjectiveMatch, ObjectiveSlot};
    use crate::observers::quest::reputation_reward::ReputationTurnInValue;
    use crate::observers::quest::started_by::StartedByStarter;
    use crate::observers::quest::turn_in_poi::TurnInPoiValue;
    use crate::observers::spawn::{SpawnObservation, SpawnToken};
    use crate::probes::Faction;

    const QUEST: i64 = 96659;

    fn obs<T>(entity_id: i64, value: T) -> Observation<T> {
        Observation::new(entity_id, value, Confidence::High, 0.0)
    }

    /// Folds one staged session per entry, in order, and renders the output modules.
    fn finalized(sessions: Vec<StagedSession>) -> Bundle {
        let spill = crate::test_support::TempDir::new("finalize-spill");
        let mut acc = Accumulator::create(&spill.0, crate::spilled::SEGMENT_BYTES).unwrap();
        for staged in sessions {
            acc.add(staged).unwrap();
        }
        finalize(acc, 1, "test").unwrap()
    }

    fn module<'b>(bundle: &'b Bundle, name: &str) -> &'b str {
        &bundle.modules.iter().find(|(file, _)| *file == name).expect("module written").1
    }

    /// The lines of entity `id`'s record, `None` without one.
    fn record(lua: &str, id: i64) -> Option<String> {
        let start = lua.find(&format!("        [{id}] = {{\n"))?;
        let end = start + lua[start..].find("\n        },")?;
        Some(lua[start..end].to_owned())
    }

    /// Sessions in which `quest` was started by `starter`, one per session.
    fn started(quest: i64, starter: StartedByStarter, sessions: usize) -> Vec<StagedSession> {
        (0..sessions)
            .map(|_| StagedSession {
                started_by: vec![obs(quest, starter)],
                ..StagedSession::default()
            })
            .collect()
    }

    /// A session of quest 96659 with one credited triggerEnd (medium confidence), and the
    /// objective count and matched objective slots given.
    fn credit_session(objective_count: f64, matched: Vec<ObjectiveSlot>) -> StagedSession {
        let credit = QuestTriggerEndValue {
            text: "Defias Thug".into(),
            locations: vec![(40.0, vec![(56.11, 61.64)])],
        };
        StagedSession {
            objective_count: SessionScalars::new(vec![obs(QUEST, Num(objective_count))]),
            objectives: if matched.is_empty() { vec![] } else { vec![obs(QUEST, matched)] },
            trigger_end: vec![Observation::new(QUEST, credit, Confidence::Medium, 12.0)],
            ..StagedSession::default()
        }
    }

    fn monster_slot(index: usize, id: f64) -> ObjectiveSlot {
        ObjectiveSlot {
            kind: ObjectiveKind::Monster,
            index,
            id: Num(id),
            value: None,
            name: format!("Npc {id}"),
            progress: None,
        }
    }

    #[test]
    fn drops_a_credit_trigger_end_of_a_quest_whose_every_objective_was_matched() {
        let quest = |sessions| record(module(&finalized(sessions), "foreverQuestTraces.lua"), QUEST).unwrap_or_default();
        // No session matched the objective to an NPC: the credit is exported.
        assert!(quest(vec![credit_session(1.0, vec![])]).contains("[questKeys.triggerEnd] = {\"Defias Thug\",{[40]={{56.11,61.64}}}},"));
        // Another session matched the only objective to an NPC: the credit was a kill nobody targeted.
        let matched = quest(vec![credit_session(1.0, vec![]), credit_session(1.0, vec![monster_slot(0, 299.0)])]);
        assert!(matched.contains("[questKeys.objectives] = {{{299}}},"), "{matched}");
        assert!(!matched.contains("questKeys.triggerEnd"), "{matched}");
        // Another objective is matched: with the credit they cover both, and both are exported.
        let covered = quest(vec![credit_session(2.0, vec![monster_slot(1, 299.0)])]);
        assert!(covered.contains("[questKeys.objectives] = {{{299}}},"), "{covered}");
        assert!(covered.contains("[questKeys.triggerEnd] = {\"Defias Thug\""), "{covered}");
        // Another objective stays unmatched: the quest cannot be told completely, so no credit.
        let uncovered = quest(vec![credit_session(2.0, vec![])]);
        assert!(!uncovered.contains("questKeys.triggerEnd"), "{uncovered}");
    }

    #[test]
    fn leaves_out_the_drops_of_world_drop_items_but_keeps_their_names() {
        let bundle = finalized(vec![StagedSession {
            item_name: SessionScalars::new(vec![obs(248682, "Waylaid Crate: Apprentice Herbs".to_owned())]),
            npc_drops: vec![obs(248682, NpcDrop { npc_id: 20000 }), obs(30000, NpcDrop { npc_id: 20000 })],
            object_drops: vec![obs(248682, ObjectDrop { object_id: 300200 }), obs(30000, ObjectDrop { object_id: 300200 })],
            ..StagedSession::default()
        }]);
        let items = module(&bundle, "foreverItemTraces.lua");
        let world_drop = record(items, 248682).expect("the world-drop item keeps its name");
        assert!(world_drop.contains("[itemKeys.name] = \"Waylaid Crate: Apprentice Herbs\""), "{world_drop}");
        assert!(!world_drop.contains("Drops"), "{world_drop}");
        let other = record(items, 30000).expect("an item with drops");
        assert!(other.contains("[itemKeys.npcDrops_add] = {20000}"), "{other}");
        assert!(other.contains("[itemKeys.objectDrops_add] = {300200}"), "{other}");
    }

    #[test]
    fn exports_only_quest_givers_seen_in_at_least_5_sessions() {
        let mut sessions = started(QUEST, StartedByStarter::Creature(20001), 5);
        sessions.extend(started(QUEST, StartedByStarter::Creature(20002), 4));
        sessions.extend((0..4).map(|_| StagedSession {
            finished_by: vec![obs(QUEST, FinishedByFinisher::Creature(20003))],
            ..StagedSession::default()
        }));
        let bundle = finalized(sessions);

        let quest = record(module(&bundle, "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(quest.contains("[questKeys.startedBy_add] = {{20001}"), "{quest}");
        assert!(!quest.contains("20002") && !quest.contains("finishedBy"), "{quest}");
        let npcs = module(&bundle, "foreverNpcTraces.lua");
        let starter = record(npcs, 20001).expect("the starter's record");
        assert!(starter.contains("[npcKeys.questStarts_add] = {96659}"), "{starter}");
        assert_eq!(record(npcs, 20002), None);
        assert_eq!(record(npcs, 20003), None);
    }

    #[test]
    fn should_set_start_quest_on_the_items_that_start_an_exported_quest() {
        // 5000 is an item Questie already knows: it keeps only the fields it lacks.
        let mut sessions = started(QUEST, StartedByStarter::Item(280459), 5);
        sessions.extend(started(QUEST + 1, StartedByStarter::Item(5000), 5));
        let bundle = finalized(sessions);

        let quest = record(module(&bundle, "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(quest.contains("[questKeys.startedBy_add] = {nil,nil,{280459}}"), "{quest}");
        let items = module(&bundle, "foreverItemTraces.lua");
        let starter = record(items, 280459).expect("the starter item's record");
        assert!(starter.contains(&format!("[itemKeys.startQuest] = {QUEST},")), "{starter}");
        let known = record(items, 5000).expect("the known starter item's record");
        assert!(known.contains(&format!("[itemKeys.startQuest] = {},", QUEST + 1)), "{known}");
    }

    #[test]
    fn should_set_start_quest_on_an_item_only_one_factions_sessions_accept() {
        let sessions = |faction: Faction, starter: StartedByStarter, count: usize| {
            (0..count)
                .map(move |_| StagedSession {
                    quest_factions: vec![obs(WRIT, faction)],
                    started_by: vec![obs(WRIT, starter)],
                    ..StagedSession::default()
                })
                .collect::<Vec<_>>()
        };
        // Too few of all sessions for the item to pass the giver share of both factions together.
        let mut all = sessions(Faction::Alliance, StartedByStarter::Creature(256390), 1100);
        all.extend(sessions(Faction::Horde, StartedByStarter::Item(280459), MIN_GIVER_SESSIONS));
        let items = module(&finalized(all), "foreverItemTraces.lua").to_owned();

        let starter = record(&items, 280459).expect("the starter item's record");
        assert!(starter.contains(&format!("[itemKeys.startQuest] = {WRIT},")), "{starter}");
    }

    #[test]
    fn a_turn_in_poi_joins_the_spawns_of_its_quests_single_finisher() {
        // Five sessions agree that NPC 20003 finishes QUEST. One also showed the quest's turn-in
        // POI, another saw 20003 from a distance (target). A questpoi overrules a target.
        let mut sessions: Vec<StagedSession> = (0..5)
            .map(|_| StagedSession {
                finished_by: vec![obs(QUEST, FinishedByFinisher::Creature(20003))],
                ..StagedSession::default()
            })
            .collect();
        sessions[1].turn_in_poi = vec![obs(
            QUEST,
            TurnInPoiValue {
                zone_id: 1519.0,
                x: 45.5,
                y: 60.25,
            },
        )];
        sessions[3].npc_spawns = vec![obs(
            20003,
            SpawnObservation {
                zone_id: 12.0,
                x: 10.0,
                y: 20.0,
                token: SpawnToken::Target,
            },
        )];
        let bundle = finalized(sessions);
        let finisher = record(module(&bundle, "foreverNpcTraces.lua"), 20003).expect("the finisher's record");
        let spawns = finisher.lines().find(|line| line.contains("[npcKeys.spawns]")).expect("spawns");
        assert!(spawns.contains("[zoneIDs.STORMWIND_CITY]={{45.5,60.25}}"), "{finisher}");
        assert!(!spawns.contains("[zoneIDs.ELWYNN_FOREST]="), "{finisher}");
    }

    #[test]
    fn exports_only_the_trigger_end_when_the_merge_rejects_the_npc_the_objective_progressed_with() {
        // "Tarantula Egg destroyed" while a Greater Tarantula was targeted: the egg is meant, not
        // the spider.
        let rejected = ObjectiveMatch {
            kind: ObjectiveKind::Monster,
            name: "Greater Tarantula".into(),
            text: "0/1 Tarantula Egg destroyed".into(),
            id: 505.0,
            value: None,
            index: 0,
            progress: true,
            tied: false,
            unshared: false,
        };
        let mut session = credit_session(1.0, vec![]);
        session.objectives = per_session(vec![obs(QUEST, vec![rejected])]);
        let quest = record(module(&finalized(vec![session]), "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(!quest.contains("questKeys.objectives"), "{quest}");
        assert!(quest.contains("[questKeys.triggerEnd] = {\"Defias Thug\""), "{quest}");
    }

    // describe("kill credit objectives")

    /// The bundle after 8 contributors' "Lost One slain" objective of quest 93429 progressed with
    /// NPC 759, 6 with 760 and one with 757, where another NPC scored as high.
    fn lost_ones_progressed() -> Bundle {
        lost_ones_progressed_by(|i| format!("h{i}"))
    }

    /// As [`lost_ones_progressed`], the sessions of NPC 759 by the contributors `hunter_key` names.
    fn lost_ones_progressed_by(hunter_key: impl Fn(usize) -> String) -> Bundle {
        let progressed = |key: String, id: f64, name: &str| {
            let tied = id == 757.0;
            let lost_one = ObjectiveMatch {
                kind: ObjectiveKind::Monster,
                name: name.into(),
                text: "0/10 Lost One slain".into(),
                id,
                value: None,
                index: 0,
                progress: true,
                tied,
                unshared: false,
            };
            StagedSession {
                contributor_id: Some(key),
                objective_count: SessionScalars::new(vec![obs(93429, Num(1.0))]),
                objectives: per_session(vec![obs(93429, vec![lost_one])]),
                ..StagedSession::default()
            }
        };
        let sessions = (0..8)
            .map(|i| progressed(hunter_key(i), 759.0, "Lost One Hunter"))
            .chain((0..6).map(|i| progressed(format!("m{i}"), 760.0, "Lost One Muckdweller")))
            .chain([progressed("f0".into(), 757.0, "Lost One Fisherman")])
            .collect();
        finalized(sessions)
    }

    #[test]
    fn exports_an_objective_that_progressed_with_several_npcs_as_a_kill_credit() {
        let quests = module(&lost_ones_progressed(), "foreverQuestTraces.lua").to_owned();
        assert!(
            quests.contains("[questKeys.objectives] = {nil,nil,nil,nil,{{{759,760},759,nil,Questie.ICON_TYPE_SLAY}}},"),
            "{quests}"
        );
    }

    #[test]
    fn counts_the_sessions_of_one_contributor_once_for_a_kill_credit() {
        // One contributor's 8 sessions with 759 are too few for a kill credit beside 760.
        let quests = module(&lost_ones_progressed_by(|_| "hunter".into()), "foreverQuestTraces.lua").to_owned();
        assert!(quests.contains("[questKeys.objectives] = {{{760}}},"), "{quests}");
    }

    #[test]
    fn lists_each_kill_credits_npcs_also_those_left_out_for_review() {
        let expected = r#"[
  {
    "questId": 93429,
    "index": 0,
    "text": "Lost One slain",
    "kept": [
      {
        "id": 759,
        "name": "Lost One Hunter",
        "contributors": 8
      },
      {
        "id": 760,
        "name": "Lost One Muckdweller",
        "contributors": 6
      }
    ],
    "dropped": [
      {
        "id": 757,
        "name": "Lost One Fisherman",
        "contributors": 1
      }
    ]
  }
]"#;
        assert_eq!(module(&lost_ones_progressed(), "killCredit-review.json"), expected);
        assert_eq!(module(&finalized(vec![]), "killCredit-review.json"), "[]");
    }

    #[test]
    fn exports_only_the_trigger_end_when_the_npc_the_objective_progressed_with_explains_too_few_completions() {
        // 6 of 40 characters that completed the objective had a Stromgarde Cavalryman targeted: more
        // than the 5 needed when the completions are unknown, fewer than a fifth of them.
        let text = "Pouch of Tomb Dust thrown into the sea behind Stromgarde";
        let sessions = (0..40)
            .map(|i| {
                let completion = QuestTriggerEndValue {
                    text: text.into(),
                    locations: vec![(40.0, vec![(56.11, 61.64)])],
                };
                let cavalryman = ObjectiveMatch {
                    kind: ObjectiveKind::Monster,
                    name: "Stromgarde Cavalryman".into(),
                    text: format!("0/1 {text}"),
                    id: 2738.0,
                    value: None,
                    index: 0,
                    progress: true,
                    tied: false,
                    unshared: false,
                };
                StagedSession {
                    objective_count: SessionScalars::new(vec![obs(QUEST, Num(1.0))]),
                    objectives: if i < 6 { per_session(vec![obs(QUEST, vec![cavalryman])]) } else { vec![] },
                    trigger_end: vec![Observation::new(QUEST, completion, Confidence::Medium, 12.0)],
                    ..StagedSession::default()
                }
            })
            .collect();
        let quest = record(module(&finalized(sessions), "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(!quest.contains("questKeys.objectives"), "{quest}");
        assert!(
            quest.contains(&format!("[questKeys.triggerEnd] = {{\"{text}\",{{[40]={{{{56.11,61.64}}}}}}}},")),
            "{quest}"
        );
    }

    // describe("requiredRaces and requiredClasses")

    const HUMAN: f64 = 1.0;
    const ORC: f64 = 2.0;
    const DWARF: f64 = 3.0;
    const UNDEAD: f64 = 5.0;
    const WARRIOR: f64 = 1.0;
    const PALADIN: f64 = 2.0;
    const MAGE: f64 = 8.0;

    /// A session of a level 10 character of `race_id` and `class_id`, which saw `quest` (of level
    /// 10) when given.
    fn character(race_id: f64, class_id: f64, quest: Option<i64>) -> StagedSession {
        let value = (Num(race_id), Num(class_id));
        let mut staged = StagedSession {
            character_levels: vec![obs(10, value)],
            ..StagedSession::default()
        };
        if let Some(quest) = quest {
            staged.quest_characters = vec![obs(quest, value)];
            staged.quest_level = SessionScalars::new(vec![obs(quest, Num(10.0))]);
        }
        staged
    }

    /// The quest module after 20 sessions of every race and class that never saw the quest,
    /// which make WARRIOR, PALADIN and MAGE every class played, and then `count` sessions that saw
    /// `quest`, cycling through the races and classes given.
    fn seen_by(count: usize, races: &[f64], classes: &[f64], quest: i64) -> String {
        let mut sessions: Vec<StagedSession> = [HUMAN, ORC, DWARF, UNDEAD]
            .into_iter()
            .flat_map(|race_id| {
                [WARRIOR, PALADIN, MAGE]
                    .into_iter()
                    .flat_map(move |class_id| (0..20).map(move |_| character(race_id, class_id, None)))
            })
            .collect();
        sessions.extend((0..count).map(|i| character(races[i % races.len()], classes[i % classes.len()], Some(quest))));
        module(&finalized(sessions), "foreverQuestTraces.lua").to_owned()
    }

    #[test]
    fn exports_the_classes_seen_and_every_race_when_both_factions_saw_the_quest() {
        let quests = seen_by(4, &[HUMAN, ORC, DWARF, UNDEAD], &[MAGE], QUEST);
        assert!(quests.contains("[questKeys.requiredClasses] = classIDs.MAGE,"), "{quests}");
        assert!(quests.contains("[questKeys.requiredRaces] = raceIDs.NONE,"), "{quests}");
    }

    #[test]
    fn exports_the_horde_and_paladins_for_a_quest_a_single_undead_paladin_saw() {
        let quests = seen_by(1, &[UNDEAD], &[PALADIN], QUEST);
        assert!(
            quests.contains("[questKeys.requiredRaces] = raceIDs.ALL_HORDE,\n            [questKeys.requiredClasses] = classIDs.PALADIN,"),
            "{quests}"
        );
    }

    #[test]
    fn requires_no_profession_for_a_quest_only_one_class_took_also_when_only_that_class_was_played() {
        let professions = |line: f64, skill: f64| {
            let skills = vec![(Num(line), Num(skill))];
            vec![obs(QUEST, ProfessionsValue { level: Num(10.0), skills })]
        };
        let sessions: Vec<StagedSession> = (0..40)
            .map(|i| StagedSession {
                contributor_id: Some(format!("c{i}")),
                quest_professions: if i < 20 {
                    professions(165.0, 226.0 + i as f64)
                } else {
                    vec![obs(
                        QUEST + 1,
                        ProfessionsValue {
                            level: Num(10.0),
                            skills: vec![],
                        },
                    )]
                },
                ..character(UNDEAD, WARRIOR, Some(QUEST))
            })
            .collect();
        let bundle = finalized(sessions);
        let quest = record(module(&bundle, "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        // Every class played took it, so the mask still reads every class.
        assert!(quest.contains("[questKeys.requiredClasses] = classIDs.NONE,"), "{quest}");
        assert!(!quest.contains("requiredSkill"), "{quest}");
        assert!(!module(&bundle, "requiredSkill-review.json").contains("\"skillLine\": 165"));
    }

    #[test]
    fn exports_the_class_and_no_profession_for_a_quest_only_one_class_took() {
        // 84124 Legacy of Valor: every warrior that took it mined, as many warriors do.
        let mining = vec![(Num(186.0), Num(155.0))];
        let mut sessions: Vec<StagedSession> = (0..40)
            .map(|i| StagedSession {
                contributor_id: Some(format!("w{i}")),
                quest_professions: vec![obs(
                    QUEST,
                    ProfessionsValue {
                        level: Num(10.0),
                        skills: mining.clone(),
                    },
                )],
                ..character(UNDEAD, WARRIOR, Some(QUEST))
            })
            .collect();
        sessions.extend((0..40).map(|i| StagedSession {
            contributor_id: Some(format!("o{i}")),
            quest_professions: vec![obs(
                QUEST + 1,
                ProfessionsValue {
                    level: Num(10.0),
                    skills: vec![],
                },
            )],
            ..character(UNDEAD, [PALADIN, MAGE][i % 2], Some(QUEST + 1))
        }));
        let bundle = finalized(sessions);
        let quest = record(module(&bundle, "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(quest.contains("[questKeys.requiredClasses] = classIDs.WARRIOR,"), "{quest}");
        assert!(!quest.contains("requiredSkill"), "{quest}");
        assert!(!module(&bundle, "requiredSkill-review.json").contains(&QUEST.to_string()));
    }

    #[test]
    fn keeps_the_profession_of_a_quest_several_classes_but_not_every_one_took() {
        // 90854 Leather for Inclement Weather: no paladin took up leatherworking.
        let leatherworking = vec![(Num(165.0), Num(226.0))];
        let mut sessions: Vec<StagedSession> = (0..40)
            .map(|i| StagedSession {
                contributor_id: Some(format!("l{i}")),
                quest_professions: vec![obs(
                    QUEST,
                    ProfessionsValue {
                        level: Num(10.0),
                        skills: leatherworking.clone(),
                    },
                )],
                ..character(UNDEAD, [WARRIOR, MAGE][i % 2], Some(QUEST))
            })
            .collect();
        sessions.extend((0..60).map(|i| StagedSession {
            contributor_id: Some(format!("o{i}")),
            quest_professions: vec![obs(
                QUEST + 1,
                ProfessionsValue {
                    level: Num(10.0),
                    skills: vec![],
                },
            )],
            ..character(UNDEAD, [WARRIOR, PALADIN, MAGE][i % 3], Some(QUEST + 1))
        }));
        let quest = record(module(&finalized(sessions), "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(quest.contains("[questKeys.requiredClasses] = classIDs.NONE,"), "{quest}");
        assert!(quest.contains("[questKeys.requiredSkill] = {165,225},"), "{quest}");
    }

    #[test]
    fn exports_the_newest_zone_of_a_quest_blizzard_moved() {
        // 414 moved from Dun Morogh (1) to Loch Modan (38) in November 2026; the old zone was seen
        // in more sessions.
        let zones = [(1.0, 1000.0), (1.0, 1001.0), (1.0, 1002.0), (38.0, 2000.0), (38.0, 2001.0)];
        let sessions = zones
            .iter()
            .map(|&(zone, server_time)| StagedSession {
                server_time: Some(server_time),
                zone_or_sort: SessionScalars::new(vec![obs(QUEST, Num(zone))]),
                ..StagedSession::default()
            })
            .collect();
        let quest = record(module(&finalized(sessions), "foreverQuestTraces.lua"), QUEST).expect("the quest's record");
        assert!(quest.contains("[questKeys.zoneOrSort] = zoneIDs.LOCH_MODAN,"), "{quest}");
    }

    #[test]
    fn exports_no_races_or_classes_for_quests_known_from_classic() {
        let quests = seen_by(40, &[UNDEAD], &[PALADIN], 1393);
        assert!(!quests.contains("requiredRaces") && !quests.contains("requiredClasses"), "{quests}");
    }

    #[test]
    fn never_exports_spawns_of_profession_npcs_and_objects_players_place() {
        let spawn = SpawnObservation {
            zone_id: 40.0,
            x: 30.01,
            y: 86.02,
            token: SpawnToken::Target,
        };
        // 30000 and 300300 stand where they spawn: the control.
        let npcs = [242498, 254695, 259224, 260105, 30000];
        let objects = [651953, 612073, 612350, 657380, 657468, 300300];
        let bundle = finalized(vec![StagedSession {
            npc_name: SessionScalars::new(npcs.iter().map(|&id| obs(id, "Profession Npc".to_owned())).collect()),
            npc_spawns: npcs.iter().map(|&id| obs(id, spawn)).collect(),
            object_name: SessionScalars::new(objects.iter().map(|&id| obs(id, "Peacebloom".to_owned())).collect()),
            object_spawns: objects.iter().map(|&id| obs(id, spawn)).collect(),
            ..StagedSession::default()
        }]);
        let has_spawns = |module_name: &str, id: i64| {
            let entity = record(module(&bundle, module_name), id).expect("the entity's record");
            assert!(entity.contains("Profession Npc") || entity.contains("Peacebloom"), "{entity}");
            entity.contains("spawns") || entity.contains("zoneID")
        };
        assert_eq!(npcs.map(|id| has_spawns("foreverNpcTraces.lua", id)), [false, false, false, false, true]);
        assert_eq!(
            objects.map(|id| has_spawns("foreverObjectTraces.lua", id)),
            [false, false, false, false, false, true]
        );
    }

    // The NPC and the object nothing is exported for (merge/ignored.rs).
    const IGNORED_NPC: i64 = 6110000;
    const IGNORED_OBJECT: i64 = 7983211;

    /// Fails when an output module names `id`.
    fn assert_exported_nowhere(bundle: &Bundle, id: i64) {
        for (file, text) in &bundle.modules {
            assert!(!text.contains(&id.to_string()), "{file} names {id}: {text}");
        }
    }

    #[test]
    fn leaves_ignored_npcs_and_objects_out_of_the_drops() {
        let bundle = finalized(vec![StagedSession {
            item_name: SessionScalars::new(vec![obs(280413, "Flintfire's Shipment".to_owned())]),
            npc_drops: vec![obs(280413, NpcDrop { npc_id: IGNORED_NPC })],
            object_drops: vec![
                obs(280413, ObjectDrop { object_id: 672508 }),
                obs(280413, ObjectDrop { object_id: IGNORED_OBJECT }),
            ],
            ..StagedSession::default()
        }]);
        let item = record(module(&bundle, "foreverItemTraces.lua"), 280413).expect("the item's record");
        let fields: Vec<&str> = item.lines().skip(1).map(str::trim).collect();
        assert_eq!(
            fields,
            ["[itemKeys.name] = \"Flintfire's Shipment\",", "[itemKeys.objectDrops_add] = {672508},"]
        );
    }

    #[test]
    fn exports_nothing_of_an_ignored_npc() {
        let spawn = SpawnObservation {
            zone_id: 12.0,
            x: 43.79,
            y: 65.9,
            token: SpawnToken::Target,
        };
        // Two sessions, as a level needs two to be exported.
        let seen = || StagedSession {
            npc_name: SessionScalars::new(vec![obs(IGNORED_NPC, "Ignored".to_owned())]),
            npc_level: vec![obs(IGNORED_NPC, 1.0)],
            npc_spawns: vec![obs(IGNORED_NPC, spawn)],
            ..StagedSession::default()
        };
        let bundle = finalized(vec![seen(), seen()]);
        assert_eq!(record(module(&bundle, "foreverNpcTraces.lua"), IGNORED_NPC), None);
    }

    #[test]
    fn exports_nothing_of_an_ignored_object() {
        let spawn = SpawnObservation {
            zone_id: 1.0,
            x: 41.6,
            y: 48.33,
            token: SpawnToken::Target,
        };
        let bundle = finalized(vec![StagedSession {
            object_name: SessionScalars::new(vec![obs(IGNORED_OBJECT, "Ignored".to_owned())]),
            object_spawns: vec![obs(IGNORED_OBJECT, spawn)],
            ..StagedSession::default()
        }]);
        assert_eq!(record(module(&bundle, "foreverObjectTraces.lua"), IGNORED_OBJECT), None);
    }

    #[test]
    fn exports_nothing_of_an_ignored_quest() {
        use crate::merge::ignored::IGNORED_QUEST_IDS;
        let ignored = IGNORED_QUEST_IDS[0];
        // As many sessions as a giver needs to be exported, so that the control quest's relation is.
        let seen = || StagedSession {
            quest_name: SessionScalars::new(vec![obs(ignored, "Ignored".to_owned()), obs(96659, "Kept".to_owned())]),
            quest_level: SessionScalars::new(vec![obs(ignored, Num(10.0)), obs(96659, Num(10.0))]),
            started_by: vec![obs(ignored, StartedByStarter::Creature(20001)), obs(96659, StartedByStarter::Creature(20001))],
            ..StagedSession::default()
        };
        let bundle = finalized((0..MIN_GIVER_SESSIONS).map(|_| seen()).collect());
        assert!(
            record(module(&bundle, "foreverQuestTraces.lua"), 96659).is_some(),
            "the control quest is exported"
        );
        assert_eq!(record(module(&bundle, "foreverQuestTraces.lua"), ignored), None);
        let starter = record(module(&bundle, "foreverNpcTraces.lua"), 20001).expect("the giver's record");
        assert!(starter.contains("[npcKeys.questStarts_add] = {96659}"), "{starter}");
    }

    #[test]
    fn leaves_ignored_quests_npcs_and_objects_out_of_the_lookups() {
        use crate::merge::ignored::IGNORED_QUEST_IDS;
        use crate::observe::StagedLookups;
        let ignored_quest = IGNORED_QUEST_IDS[0];
        let german = |value: &str| Localized {
            locale: "deDE".to_owned(),
            value: value.to_owned(),
        };
        let seen = || StagedSession {
            lookups: StagedLookups {
                quest_name: SessionScalars::new(vec![obs(ignored_quest, german("Ignoriert")), obs(96659, german("Behalten"))]),
                npc_name: SessionScalars::new(vec![obs(IGNORED_NPC, german("Ignoriert")), obs(823, german("Behalten"))]),
                object_name: SessionScalars::new(vec![obs(IGNORED_OBJECT, german("Ignoriert")), obs(2843, german("Behalten"))]),
                ..StagedLookups::default()
            },
            ..StagedSession::default()
        };
        let bundle = finalized(vec![seen(), seen()]);
        for table in ["lookupQuests", "lookupNpcs", "lookupObjects"] {
            let (_, modules) = bundle.lookups.iter().find(|(name, _)| *name == table).expect("lookup written");
            let (_, lua) = modules.iter().find(|(locale, _)| locale == "deDE").expect("the locale's module");
            assert!(lua.contains("Behalten"), "{table} keeps the control entry: {lua}");
            assert!(!lua.contains("Ignoriert"), "{table}: {lua}");
        }
    }

    const NPC: i64 = 30000;

    /// One session per (value, server time), each with one observation of `field`'s value.
    fn sightings(values: &[(&str, f64)], mut stage: impl FnMut(&mut StagedSession, &str)) -> Vec<StagedSession> {
        values
            .iter()
            .map(|&(value, server_time)| {
                let mut staged = StagedSession {
                    server_time: Some(server_time),
                    ..StagedSession::default()
                };
                stage(&mut staged, value);
                staged
            })
            .collect()
    }

    /// NPC 30000's record and its deDE lookup line after it was seen with these subnames.
    fn with_sub_names(values: &[(&str, f64)]) -> (Option<String>, String) {
        let bundle = finalized(sightings(values, |staged, sub_name| {
            let german = |text: &str| Localized {
                locale: "deDE".to_owned(),
                value: text.to_owned(),
            };
            staged.npc_sub_name = SessionScalars::new(vec![obs(NPC, sub_name.to_owned())]);
            staged.lookups.npc_name = SessionScalars::new(vec![obs(NPC, german("Grimm"))]);
            staged.lookups.npc_sub_name = SessionScalars::new(vec![obs(NPC, german(sub_name))]);
        }));
        let lookups = bundle.lookups.iter().find(|(name, _)| *name == "lookupNpcs").expect("npc lookups");
        let (_, lua) = lookups.1.iter().find(|(locale, _)| locale == "deDE").expect("deDE lookups");
        let line = lua.lines().find(|line| line.contains("[30000]")).expect("the npc's line");
        (record(module(&bundle, "foreverNpcTraces.lua"), NPC), line.trim().to_owned())
    }

    #[test]
    fn exports_the_npc_subname_most_sessions_agree_on_not_the_newest() {
        let (npc, lookup) = with_sub_names(&[("Tailor", 1000.0), ("Tailor", 2000.0), ("Leatherworker", 3000.0)]);
        assert!(npc.expect("the npc's record").contains("[npcKeys.subName] = \"Tailor\""));
        assert_eq!(lookup, "[30000] = {\"Grimm\",\"Tailor\"},");
    }

    #[test]
    fn exports_no_npc_subname_without_agreement() {
        let no_agreement: [&[(&str, f64)]; 4] = [
            &[("Tailor", 1000.0)],
            &[("Isaac Chan's Companion", 1000.0), ("", 2000.0)],
            &[
                ("Tailor", 1.0),
                ("Tailor", 2.0),
                ("Tailor", 3.0),
                ("Leatherworker", 4.0),
                ("Leatherworker", 5.0),
            ],
            &[("", 1000.0), ("", 2000.0)],
        ];
        for values in no_agreement {
            let (npc, lookup) = with_sub_names(values);
            assert!(!npc.unwrap_or_default().contains("subName"), "{values:?}");
            assert_eq!(lookup, "[30000] = {\"Grimm\",nil},", "{values:?}");
        }
    }

    const OBJECT: i64 = 300200;

    /// Object 300200's record and its deDE lookup line after it was seen with these names.
    fn with_object_names(values: &[(&str, f64)]) -> (Option<String>, Option<String>) {
        let bundle = finalized(sightings(values, |staged, name| {
            let german = Localized {
                locale: "deDE".to_owned(),
                value: name.to_owned(),
            };
            staged.object_name = SessionScalars::new(vec![obs(OBJECT, name.to_owned())]);
            staged.lookups.object_name = SessionScalars::new(vec![obs(OBJECT, german)]);
        }));
        let lookups = bundle.lookups.iter().find(|(name, _)| *name == "lookupObjects").expect("object lookups");
        let line = lookups
            .1
            .iter()
            .find(|(locale, _)| locale == "deDE")
            .and_then(|(_, lua)| lua.lines().find(|line| line.contains("[300200]")).map(|line| line.trim().to_owned()));
        (record(module(&bundle, "foreverObjectTraces.lua"), OBJECT), line)
    }

    #[test]
    fn exports_the_object_name_most_sessions_agree_on_not_the_newest() {
        let (object, lookup) = with_object_names(&[("Dalaran Digest", 1000.0), ("Dalaran Digest", 2000.0), ("Leyline Focus", 3000.0)]);
        assert!(object.expect("the object's record").contains("[objectKeys.name] = \"Dalaran Digest\""));
        assert_eq!(lookup.as_deref(), Some("[300200] = \"Dalaran Digest\","));
    }

    #[test]
    fn exports_an_object_name_seen_in_one_session_when_no_other_name_was_seen() {
        let (object, lookup) = with_object_names(&[("Suspicious Chest", 1000.0)]);
        assert!(object.expect("the object's record").contains("[objectKeys.name] = \"Suspicious Chest\""));
        assert_eq!(lookup.as_deref(), Some("[300200] = \"Suspicious Chest\","));
    }

    /// The locales of the object lookup modules after object 300200 was seen with these names.
    fn object_lookup_locales(values: &[(&str, f64)]) -> Vec<String> {
        let bundle = finalized(sightings(values, |staged, name| {
            let german = Localized {
                locale: "deDE".to_owned(),
                value: name.to_owned(),
            };
            staged.lookups.object_name = SessionScalars::new(vec![obs(OBJECT, german)]);
        }));
        let lookups = bundle.lookups.into_iter().find(|(name, _)| *name == "lookupObjects").expect("object lookups");
        lookups.1.into_iter().map(|(locale, _)| locale).collect()
    }

    #[test]
    fn writes_no_lookup_module_for_a_locale_without_names() {
        assert_eq!(
            object_lookup_locales(&[("Suspicious Chest", 1000.0), ("Wooden Chair", 2000.0)]),
            [] as [String; 0]
        );
        assert_eq!(object_lookup_locales(&[("Suspicious Chest", 1000.0)]), ["deDE"]);
    }

    #[test]
    fn exports_the_spawns_of_an_object_without_an_agreed_name() {
        let sessions = [("Suspicious Chest", 1000.0), ("Wooden Chair", 2000.0)];
        let bundle = finalized(sightings(&sessions, |staged, name| {
            staged.object_name = SessionScalars::new(vec![obs(OBJECT, name.to_owned())]);
            let spawn = SpawnObservation {
                zone_id: 40.0,
                x: 30.01,
                y: 86.02,
                token: SpawnToken::Target,
            };
            staged.object_spawns = vec![obs(OBJECT, spawn)];
        }));
        let object = record(module(&bundle, "foreverObjectTraces.lua"), OBJECT).expect("the object's record");
        assert!(
            object.contains("[objectKeys.spawns] = {[zoneIDs.WESTFALL]={{30.01,86.02}}}") && !object.contains("objectKeys.name"),
            "{object}"
        );
    }

    #[test]
    fn exports_no_object_name_without_agreement() {
        let no_agreement: [&[(&str, f64)]; 2] = [
            &[("Suspicious Chest", 1000.0), ("Wooden Chair", 2000.0)],
            &[
                ("Relic Coffer", 1.0),
                ("Relic Coffer", 2.0),
                ("Relic Coffer", 3.0),
                ("Relic Coffer Door", 4.0),
                ("Relic Coffer Door", 5.0),
            ],
        ];
        for values in no_agreement {
            assert_eq!(with_object_names(values), (None, None), "{values:?}");
        }
    }

    /// NPC 30000's deDE lookup line after it was seen under each name in six sessions, the last name's newest.
    fn npc_lookup(names: [&str; 2]) -> String {
        let seen: Vec<(&str, f64)> = names
            .iter()
            .enumerate()
            .flat_map(|(at, &name)| (0..6).map(move |n| (name, (at * 1000 + n) as f64)))
            .collect();
        let bundle = finalized(sightings(&seen, |staged, name| {
            let german = Localized {
                locale: "deDE".to_owned(),
                value: name.to_owned(),
            };
            staged.lookups.npc_name = SessionScalars::new(vec![obs(NPC, german)]);
        }));
        let lookups = bundle.lookups.iter().find(|(name, _)| *name == "lookupNpcs").expect("npc lookups");
        let (_, lua) = lookups.1.iter().find(|(locale, _)| locale == "deDE").expect("deDE lookups");
        lua.lines().find(|line| line.contains("[30000]")).expect("the npc's line").trim().to_owned()
    }

    #[test]
    fn writes_the_shorter_variant_of_an_npc_name_whichever_form_is_newest() {
        for names in [
            ["Nachtläufer der Defias", "Nachtläuferin der Defias"],
            ["Nachtläuferin der Defias", "Nachtläufer der Defias"],
        ] {
            assert_eq!(npc_lookup(names), "[30000] = {\"Nachtläufer der Defias\",nil},");
        }
    }

    #[test]
    fn writes_the_newest_name_of_a_renamed_npc() {
        assert_eq!(npc_lookup(["Axle Smoothslice", "Edine Sharphorn"]), "[30000] = {\"Edine Sharphorn\",nil},");
    }

    #[test]
    fn should_keep_the_name_of_an_npc_the_newest_sessions_saw_as_unknown() {
        for unknown in ["Unbekannt", "Entidad desconocida", "무엇인가", "未知"] {
            assert_eq!(npc_lookup(["Grimm", unknown]), "[30000] = {\"Grimm\",nil},");
        }
        let seen: Vec<(&str, f64)> = [("Grimm", 0), ("Unknown", 1000)]
            .into_iter()
            .flat_map(|(name, at)| (0..6).map(move |n| (name, f64::from(at + n))))
            .collect();
        let bundle = finalized(sightings(&seen, |staged, name| {
            staged.npc_name = SessionScalars::new(vec![obs(NPC, name.to_owned())]);
        }));
        let npc = record(module(&bundle, "foreverNpcTraces.lua"), NPC).expect("the npc's record");
        assert!(npc.contains("[npcKeys.name] = \"Grimm\""), "{npc}");
    }

    #[test]
    fn exports_the_newest_npc_name_in_the_corrections_though_the_lookups_pick_a_stable_variant() {
        let seen: Vec<(&str, f64)> = [("Kanonier", 0), ("Kanonierin", 1000)]
            .into_iter()
            .flat_map(|(name, at)| (0..6).map(move |n| (name, f64::from(at + n))))
            .collect();
        let bundle = finalized(sightings(&seen, |staged, name| {
            staged.npc_name = SessionScalars::new(vec![obs(NPC, name.to_owned())]);
        }));
        let npc = record(module(&bundle, "foreverNpcTraces.lua"), NPC).expect("the npc's record");
        assert!(npc.contains("[npcKeys.name] = \"Kanonierin\""), "{npc}");
    }

    #[test]
    fn exports_the_newest_item_name_in_the_lookups() {
        let seen: Vec<(&str, f64)> = [("Old Name", 0, 3), ("New Name", 1000, 2)]
            .into_iter()
            .flat_map(|(name, at, count)| (0..count).map(move |n| (name, f64::from(at + n))))
            .collect();
        let bundle = finalized(sightings(&seen, |staged, name| {
            let german = Localized {
                locale: "deDE".to_owned(),
                value: name.to_owned(),
            };
            staged.lookups.item_name = SessionScalars::new(vec![obs(30000, german)]);
        }));
        let lookups = bundle.lookups.iter().find(|(name, _)| *name == "lookupItems").expect("item lookups");
        assert!(lookups.1[0].1.contains("[30000] = \"New Name\""), "{:?}", lookups.1[0].1);
        // Item 30000 is in no ItemSparse CSV, so it keeps its trace name and is reported.
        assert_eq!(bundle.items_missing_from_csv, [missing(30000, &["deDE"])]);
    }

    fn missing(id: i64, locales: &[&str]) -> ItemMissingFromCsv {
        ItemMissingFromCsv {
            id,
            locales: locales.iter().map(|&locale| locale.to_owned()).collect(),
        }
    }

    #[test]
    fn lists_each_item_missing_from_the_csvs_once_with_the_locales_it_is_missing_from() {
        let missing_from = merge_items_missing_from_csv([
            (30000, "frFR".to_owned()),
            (25, "deDE".to_owned()),
            (30000, "deDE".to_owned()),
            (30000, "frFR".to_owned()),
        ]);
        assert_eq!(missing_from, [missing(25, &["deDE"]), missing(30000, &["deDE", "frFR"])]);
    }

    /// A session that looted each (item, name) with the client in `locale`: for enUS in the
    /// corrections, for other locales in the lookups (observe drops enUS lookups).
    fn looting(locale: &str, items: &[(i64, &str)]) -> StagedSession {
        let mut staged = StagedSession::default();
        if locale == "enUS" {
            staged.item_name = SessionScalars::new(items.iter().map(|&(id, name)| obs(id, name.to_owned())).collect());
        } else {
            let localized = |name: &str| Localized {
                locale: locale.to_owned(),
                value: name.to_owned(),
            };
            staged.lookups.item_name = SessionScalars::new(items.iter().map(|&(id, name)| obs(id, localized(name))).collect());
        }
        staged
    }

    fn looted(locale: &str, items: &[(i64, &str)]) -> Bundle {
        finalized(vec![looting(locale, items)])
    }

    fn item_lookup(bundle: &Bundle, locale: &str) -> String {
        let lookups = bundle.lookups.iter().find(|(name, _)| *name == "lookupItems").expect("item lookups");
        lookups.1.iter().find(|(l, _)| l == locale).expect("the locale's lookup").1.clone()
    }

    #[test]
    fn takes_item_names_from_the_item_sparse_csv_over_the_trace() {
        // Item links carry random suffixes such as "of the Bear".
        let bundle = looted("enUS", &[(247886, "Sack of \"Picture\" Books of the Bear")]);
        let item = record(module(&bundle, "foreverItemTraces.lua"), 247886).expect("the item's record");
        assert!(item.contains("[itemKeys.name] = \"Sack of \\\"Picture\\\" Books\","), "{item}");
        assert_eq!(bundle.items_missing_from_csv, []);

        let bundle = looted("deDE", &[(2589, "Leinenstoff des Bären")]);
        assert!(item_lookup(&bundle, "deDE").contains("[2589] = \"Leinenstoff\","));
        // Classic ids are in the lookups too: 25 in deDE's CSV.
        let bundle = looted("deDE", &[(25, "Kurzschwert")]);
        assert!(item_lookup(&bundle, "deDE").contains("[25] = \"Abgenutztes Kurzschwert\","));
    }

    #[test]
    fn falls_back_to_the_trace_name_and_reports_items_the_csv_does_not_have() {
        let bundle = finalized(vec![
            looting("enUS", &[(999999, "Brand New Item"), (247886, "Sack of \"Picture\" Books")]),
            looting("deDE", &[(999999, "Brandneuer Gegenstand")]),
        ]);
        let item = record(module(&bundle, "foreverItemTraces.lua"), 999999).expect("the item's record");
        assert!(item.contains("[itemKeys.name] = \"Brand New Item\","), "{item}");
        assert!(item_lookup(&bundle, "deDE").contains("[999999] = \"Brandneuer Gegenstand\","));
        // Once, with the locale of the corrections and of the lookup that miss it.
        assert_eq!(bundle.items_missing_from_csv, [missing(999999, &["deDE", "enUS"])]);
    }

    /// The Craftsman's Writ of the faction-dependent tests: Alliance and Horde turn it in at
    /// different NPCs and gain reputation with different factions.
    const WRIT: i64 = 94212;

    /// A session of a character of `faction` that turned in `quest` at `finisher` and gained 75
    /// reputation with `reputation`.
    fn turn_in(faction: Faction, finisher: i64, reputation: f64, quest: i64) -> StagedSession {
        let turn_in = ReputationTurnInValue {
            player_faction: faction,
            gains: [(reputation, 75.0)].into(),
            spillover: Default::default(),
            capped: vec![],
        };
        StagedSession {
            quest_factions: vec![obs(quest, faction)],
            finished_by: vec![obs(quest, FinishedByFinisher::Creature(finisher))],
            reputation_reward: vec![obs(quest, turn_in)],
            ..StagedSession::default()
        }
    }

    /// Enough turn-ins of one faction for its finisher to be exported.
    fn turn_ins(faction: Faction, finisher: i64, reputation: f64, quest: i64) -> Vec<StagedSession> {
        (0..MIN_GIVER_SESSIONS).map(|_| turn_in(faction, finisher, reputation, quest)).collect()
    }

    fn writ_turned_in(alliance: (i64, f64), horde: (i64, f64), quest: i64) -> Bundle {
        finalized(writ_turned_in_sessions(alliance, horde, quest))
    }

    fn writ_turned_in_sessions(alliance: (i64, f64), horde: (i64, f64), quest: i64) -> Vec<StagedSession> {
        let mut sessions = turn_ins(Faction::Alliance, alliance.0, alliance.1, quest);
        sessions.extend(turn_ins(Faction::Horde, horde.0, horde.1, quest));
        sessions
    }

    #[test]
    fn exports_values_that_differ_between_alliance_and_horde_as_dynamic_corrections_of_each_faction() {
        let bundle = writ_turned_in((256390, 2566.0), (256386, 2587.0), WRIT);
        let dynamic = module(&bundle, "foreverQuestDynamicTraces.lua");

        assert!(dynamic.contains("function ForeverQuestDynamicTraces:LoadDynamic()"), "{dynamic}");
        let horde = "    local questFixesHorde = {\n        [94212] = {\n            [questKeys.finishedBy] = {{256386}},\n            [questKeys.reputationReward] = {{2587,75}},\n";
        let alliance = "    local questFixesAlliance = {\n        [94212] = {\n            [questKeys.finishedBy] = {{256390}},\n            [questKeys.reputationReward] = {{2566,75}},\n";
        assert!(dynamic.contains(horde) && dynamic.contains(alliance), "{dynamic}");
        assert_eq!(record(module(&bundle, "foreverQuestTraces.lua"), WRIT), None);
        // The NPCs keep both finishers' quest relations.
        let npcs = module(&bundle, "foreverNpcTraces.lua");
        for npc in [256390, 256386] {
            assert!(
                npcs.contains(&format!("[{npc}] = {{\n            [npcKeys.questEnds_add] = {{{WRIT}}},")),
                "{npcs}"
            );
        }
    }

    #[test]
    fn exports_nothing_of_an_ignored_npc_that_ends_the_quest_for_one_faction() {
        let bundle = writ_turned_in((IGNORED_NPC, 2566.0), (256386, 2587.0), WRIT);

        assert_exported_nowhere(&bundle, IGNORED_NPC);
        assert!(module(&bundle, "foreverNpcTraces.lua").contains("[256386] = {"));
    }

    #[test]
    fn still_splits_the_finishers_by_faction_when_the_alliances_is_ignored() {
        let bundle = writ_turned_in((IGNORED_NPC, 2566.0), (256386, 2566.0), WRIT);

        assert_exported_nowhere(&bundle, IGNORED_NPC);
        assert!(!module(&bundle, "foreverQuestTraces.lua").contains("256386"));
        let dynamic = module(&bundle, "foreverQuestDynamicTraces.lua");
        let horde = "    local questFixesHorde = {\n        [94212] = {\n            [questKeys.finishedBy] = {{256386}},";
        assert!(dynamic.contains(horde), "{dynamic}");
        assert!(dynamic.contains("    local questFixesAlliance = {\n    }"), "{dynamic}");
    }

    #[test]
    fn splits_the_finishers_by_faction_when_only_those_exported_without_the_ignored_one_differ() {
        // The ignored NPC is each faction's strongest finisher: next to its 2,000 sessions, 5 are
        // below MIN_GIVER_SHARE.
        let many = |faction: Faction, finisher: i64, count: usize| (0..count).map(move |_| turn_in(faction, finisher, 2566.0, WRIT));
        let sessions = many(Faction::Alliance, IGNORED_NPC, 2000)
            .chain(many(Faction::Alliance, 256390, MIN_GIVER_SESSIONS))
            .chain(many(Faction::Horde, IGNORED_NPC, 2000))
            .chain(many(Faction::Horde, 256386, MIN_GIVER_SESSIONS));
        let bundle = finalized(sessions.collect());

        assert_exported_nowhere(&bundle, IGNORED_NPC);
        assert!(!module(&bundle, "foreverQuestTraces.lua").contains("finishedBy"));
        let dynamic = module(&bundle, "foreverQuestDynamicTraces.lua");
        let horde = "    local questFixesHorde = {\n        [94212] = {\n            [questKeys.finishedBy] = {{256386}},";
        let alliance = "    local questFixesAlliance = {\n        [94212] = {\n            [questKeys.finishedBy] = {{256390}},";
        assert!(dynamic.contains(horde) && dynamic.contains(alliance), "{dynamic}");
    }

    #[test]
    fn still_splits_the_starters_by_faction_when_the_alliances_is_ignored() {
        let starter_sessions = |faction: Faction, starter: i64| {
            (0..MIN_GIVER_SESSIONS).map(move |_| StagedSession {
                quest_factions: vec![obs(WRIT, faction)],
                started_by: vec![obs(WRIT, StartedByStarter::Creature(starter))],
                ..StagedSession::default()
            })
        };
        let sessions = starter_sessions(Faction::Alliance, IGNORED_NPC).chain(starter_sessions(Faction::Horde, 256386));
        let bundle = finalized(sessions.collect());

        assert_exported_nowhere(&bundle, IGNORED_NPC);
        assert!(!module(&bundle, "foreverQuestTraces.lua").contains("256386"));
        let dynamic = module(&bundle, "foreverQuestDynamicTraces.lua");
        let horde = "    local questFixesHorde = {\n        [94212] = {\n            [questKeys.startedBy] = {{256386}},";
        assert!(dynamic.contains(horde), "{dynamic}");
    }

    // describe("finishers that are ignored")

    /// `count` sessions that turned in the writ at `finisher` and showed its turn-in point.
    fn finisher_sessions(finisher: FinishedByFinisher, count: usize) -> Vec<StagedSession> {
        let turn_in_point = TurnInPoiValue {
            zone_id: 12.0,
            x: 43.79,
            y: 65.9,
        };
        (0..count)
            .map(|_| StagedSession {
                finished_by: vec![obs(WRIT, finisher)],
                turn_in_poi: vec![obs(WRIT, turn_in_point)],
                ..StagedSession::default()
            })
            .collect()
    }

    #[test]
    fn exports_nothing_for_a_quest_whose_only_finisher_is_an_ignored_npc() {
        let bundle = finalized(finisher_sessions(FinishedByFinisher::Creature(IGNORED_NPC), MIN_GIVER_SESSIONS));

        assert_exported_nowhere(&bundle, IGNORED_NPC);
    }

    #[test]
    fn exports_nothing_for_a_quest_whose_only_finisher_is_an_ignored_object() {
        let bundle = finalized(finisher_sessions(FinishedByFinisher::Object(IGNORED_OBJECT), MIN_GIVER_SESSIONS));

        assert_exported_nowhere(&bundle, IGNORED_OBJECT);
    }

    #[test]
    fn exports_a_finisher_the_ignored_ones_many_sessions_would_have_left_out() {
        // 5 of 2,000 sessions is below MIN_GIVER_SHARE of the strongest giver, which the ignored
        // one would be.
        let mut sessions = finisher_sessions(FinishedByFinisher::Creature(IGNORED_NPC), 2000);
        sessions.extend(finisher_sessions(FinishedByFinisher::Creature(256386), MIN_GIVER_SESSIONS));
        let quests = module(&finalized(sessions), "foreverQuestTraces.lua").to_owned();

        assert!(quests.contains("[questKeys.finishedBy_add] = {{256386}},"), "{quests}");
    }

    // describe("turn-in points of a quest with an ignored finisher")

    #[test]
    fn places_the_turn_in_point_at_the_single_finisher() {
        let bundle = finalized(finisher_sessions(FinishedByFinisher::Creature(256386), MIN_GIVER_SESSIONS));
        let npcs = module(&bundle, "foreverNpcTraces.lua");

        assert!(npcs.contains("[npcKeys.spawns] = {[zoneIDs.ELWYNN_FOREST]={{43.79,65.9}}}"), "{npcs}");
    }

    #[test]
    fn does_not_place_it_at_the_finisher_left_once_the_ignored_one_is_removed_as_there_were_two() {
        let mut sessions = finisher_sessions(FinishedByFinisher::Creature(IGNORED_NPC), MIN_GIVER_SESSIONS);
        sessions.extend(finisher_sessions(FinishedByFinisher::Creature(256386), MIN_GIVER_SESSIONS));
        let bundle = finalized(sessions);
        let npcs = module(&bundle, "foreverNpcTraces.lua");

        assert!(!npcs.contains("npcKeys.spawns"), "{npcs}");
        assert!(npcs.contains("[256386] = {"), "{npcs}");
    }

    #[test]
    fn keeps_the_quest_relation_of_a_finisher_only_its_own_factions_turn_ins_accept() {
        // Too few of all turn-ins for the Horde finisher to pass the giver share of both factions
        // together.
        let mut sessions: Vec<StagedSession> = (0..1100).map(|_| turn_in(Faction::Alliance, 256390, 2566.0, WRIT)).collect();
        sessions.extend(turn_ins(Faction::Horde, 256386, 2587.0, WRIT));
        let npcs = module(&finalized(sessions), "foreverNpcTraces.lua").to_owned();
        assert!(
            npcs.contains(&format!("[256386] = {{\n            [npcKeys.questEnds_add] = {{{WRIT}}},")),
            "{npcs}"
        );
    }

    #[test]
    fn names_the_quests_of_the_dynamic_corrections_in_a_comment() {
        let mut sessions = turn_ins(Faction::Alliance, 256390, 2566.0, WRIT);
        sessions.extend(turn_ins(Faction::Horde, 256386, 2587.0, WRIT));
        sessions.push(StagedSession {
            quest_name: SessionScalars::new(vec![obs(WRIT, "Craftsman's Writ".to_owned())]),
            ..StagedSession::default()
        });
        let dynamic = module(&finalized(sessions), "foreverQuestDynamicTraces.lua").to_owned();
        assert!(dynamic.contains(&format!("[{WRIT}] = {{ -- Craftsman's Writ\n")), "{dynamic}");
    }

    #[test]
    fn keeps_values_both_factions_agree_on_in_the_static_corrections() {
        let agreed = writ_turned_in((256390, 2566.0), (256390, 2566.0), WRIT);
        let quest = record(module(&agreed, "foreverQuestTraces.lua"), WRIT).expect("the writ's record");
        assert!(quest.contains("[questKeys.finishedBy_add] = {{256390}},"), "{quest}");
        assert!(quest.contains("[questKeys.reputationReward] = {{2566,75}},"), "{quest}");
        assert_eq!(record(module(&agreed, "foreverQuestDynamicTraces.lua"), WRIT), None);

        // Of a split quest, only the fields that differ move.
        let split = writ_turned_in((256390, 2566.0), (256390, 2587.0), WRIT);
        let quest = record(module(&split, "foreverQuestTraces.lua"), WRIT).expect("the writ's record");
        assert!(quest.contains("[questKeys.finishedBy_add] = {{256390}},"), "{quest}");
        assert!(!quest.contains("reputationReward"), "{quest}");
        let dynamic = module(&split, "foreverQuestDynamicTraces.lua");
        assert!(dynamic.contains("[questKeys.reputationReward] = {{2587,75}},"), "{dynamic}");
        assert!(!dynamic.contains("questKeys.finishedBy"), "{dynamic}");
    }

    #[test]
    fn exports_no_dynamic_corrections_of_quests_known_from_classic() {
        let bundle = writ_turned_in((256390, 2566.0), (256386, 2587.0), 1393);
        assert!(!module(&bundle, "foreverQuestDynamicTraces.lua").contains("[1393] = {"));
    }

    #[test]
    fn exports_names_objectives_texts_and_reputation_rewards_of_entities_known_from_classic() {
        let spawn = SpawnObservation {
            zone_id: 40.0,
            x: 30.01,
            y: 86.02,
            token: SpawnToken::Target,
        };
        let mut sessions = writ_turned_in_sessions((256390, 2566.0), (256390, 2566.0), 1393);
        sessions.push(StagedSession {
            quest_name: SessionScalars::new(vec![obs(1393, "Renamed Quest".to_owned())]),
            quest_level: SessionScalars::new(vec![obs(1393, Num(30.0))]),
            objectives_text: SessionScalars::new(vec![obs(1393, vec!["Reworded.".to_owned()])]),
            npc_name: SessionScalars::new(vec![obs(299, "Renamed Npc".to_owned())]),
            npc_level: vec![obs(299, 5.0)],
            npc_spawns: vec![obs(299, spawn)],
            item_name: SessionScalars::new(vec![obs(25000, "Renamed Item".to_owned())]),
            npc_drops: vec![obs(25000, NpcDrop { npc_id: 20000 })],
            object_name: SessionScalars::new(vec![obs(1000, "Renamed Object".to_owned())]),
            object_spawns: vec![obs(1000, spawn)],
            ..StagedSession::default()
        });
        let bundle = finalized(sessions);

        let quest = record(module(&bundle, "foreverQuestTraces.lua"), 1393).expect("the quest's record");
        assert!(quest.contains("[questKeys.name] = \"Renamed Quest\","), "{quest}");
        assert!(quest.contains("[questKeys.objectivesText] = {\"Reworded.\"},"), "{quest}");
        assert!(quest.contains("[questKeys.reputationReward] = {{2566,75}},"), "{quest}");
        assert!(quest.contains("[questKeys.finishedBy_add] = {{256390}},"), "{quest}");
        assert!(!quest.contains("questLevel"), "{quest}");
        let npc = record(module(&bundle, "foreverNpcTraces.lua"), 299).expect("the npc's record");
        assert!(npc.contains("[npcKeys.name] = \"Renamed Npc\""), "{npc}");
        assert!(!npc.contains("Level") && !npc.contains("spawns"), "{npc}");
        let item = record(module(&bundle, "foreverItemTraces.lua"), 25000).expect("the item's record");
        assert!(item.contains("[itemKeys.name] ="), "{item}");
        assert!(!item.contains("Drops"), "{item}");
        let object = record(module(&bundle, "foreverObjectTraces.lua"), 1000).expect("the object's record");
        assert!(object.contains("[objectKeys.name] = \"Renamed Object\""), "{object}");
        assert!(!object.contains("spawns"), "{object}");
    }
}
