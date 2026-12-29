//! What the fold collects from observed sessions, in fold order: per-value summaries of the
//! scalar and translation fields in memory, and every observation of the fields with a custom
//! merge in a log on disk ([`crate::spilled`]).
//! (Which session copies are folded at all is decided in run.rs.)

use crate::aggregate::{Num, SessionScalars};
use crate::memory::FieldMemory;
use crate::merge::ignored::without_ignored;
use crate::merge::quest::characters::CharacterTally;
use crate::merge::quest::required_skill::ProfessionTally;
use crate::merge::scalars::ScalarSummary;
use crate::merge::sessions::{ContributorId, Sessions};
use crate::observation::{Localized, Observation, SessionId};
use crate::observe::{StagedLookups, StagedSession};
use crate::observers::item::{npc_drops::NpcDrop, object_drops::ObjectDrop};
use crate::observers::npc::friendly_to_faction::FactionReactionValue;
use crate::observers::quest::finished_by::FinishedByFinisher;
use crate::observers::quest::objectives::ObjectiveSlot;
use crate::observers::quest::objectives_text::QuestObjectivesTextValue;
use crate::observers::quest::quest_xp::QuestXpValue;
use crate::observers::quest::reputation_reward::ReputationTurnInValue;
use crate::observers::quest::started_by::StartedByStarter;
use crate::observers::quest::trigger_end::QuestTriggerEndValue;
use crate::observers::quest::turn_in_poi::TurnInPoiValue;
use crate::observers::spawn::SpawnObservation;
use crate::probes::Faction;
use crate::spilled::ObservationLog;
use indexmap::IndexMap;
use rustc_hash::FxHashMap;
use spill::Result;
use std::hash::Hash;
use std::path::Path;

pub struct Accumulator {
    pub sessions: Sessions,

    pub zone_or_sort: ScalarSummary<Num>,
    pub quest_name: ScalarSummary<String>,
    pub quest_level: ScalarSummary<Num>,
    pub objectives_text: ScalarSummary<QuestObjectivesTextValue>,
    pub objective_count: ScalarSummary<Num>,
    pub npc_name: ScalarSummary<String>,
    pub npc_sub_name: ScalarSummary<String>,
    pub item_name: ScalarSummary<String>,
    pub object_name: ScalarSummary<String>,
    pub quest_characters: CharacterTally,
    pub character_levels: CharacterTally,
    pub quest_professions: ProfessionTally,
    /// Contributors by their pseudonymous id, and the number of contributors so far, sessions
    /// without one included.
    contributors: FxHashMap<String, ContributorId>,
    contributor_count: u32,

    pub required_level: ObservationLog<f64>,
    pub objectives: ObservationLog<Vec<ObjectiveSlot>>,
    pub trigger_end: ObservationLog<QuestTriggerEndValue>,
    pub started_by: ObservationLog<StartedByStarter>,
    pub finished_by: ObservationLog<FinishedByFinisher>,
    pub reputation_reward: ObservationLog<ReputationTurnInValue>,
    pub quest_xp: ObservationLog<QuestXpValue>,
    pub quest_factions: ObservationLog<Faction>,
    /// In fold order across quests: turn-in spawns join their finisher's spawns in this order.
    pub turn_in_poi: ObservationLog<TurnInPoiValue>,
    pub npc_spawns: ObservationLog<SpawnObservation>,
    pub npc_level: ObservationLog<f64>,
    pub npc_friendly_to_faction: ObservationLog<FactionReactionValue>,
    pub npc_rank: ObservationLog<i64>,
    pub npc_drops: ObservationLog<NpcDrop>,
    pub object_drops: ObservationLog<ObjectDrop>,
    pub object_spawns: ObservationLog<SpawnObservation>,

    pub lookups: LookupAccumulator,
}

/// Translations: per field, a scalar summary per locale.
#[derive(Default)]
pub struct LookupAccumulator {
    pub npc_name: IndexMap<String, ScalarSummary<String>>,
    pub npc_sub_name: IndexMap<String, ScalarSummary<String>>,
    pub quest_name: IndexMap<String, ScalarSummary<String>>,
    pub objectives_text: IndexMap<String, ScalarSummary<QuestObjectivesTextValue>>,
    pub item_name: IndexMap<String, ScalarSummary<String>>,
    pub object_name: IndexMap<String, ScalarSummary<String>>,
}

fn assign<T>(observations: Vec<Observation<T>>, session: SessionId) -> impl Iterator<Item = Observation<T>> {
    observations.into_iter().map(move |mut obs| {
        obs.session = session;
        obs
    })
}

fn add_localized<T: Clone + Eq + Hash>(
    by_locale: &mut IndexMap<String, ScalarSummary<T>>,
    scalars: SessionScalars<Localized<T>>,
    session: SessionId,
    sessions: &Sessions,
) {
    for (locale, scalars) in scalars.by_locale() {
        by_locale.entry(locale).or_default().add_session(scalars, session, sessions);
    }
}

impl LookupAccumulator {
    fn add(&mut self, staged: StagedLookups, session: SessionId, sessions: &Sessions) {
        add_localized(&mut self.npc_name, staged.npc_name, session, sessions);
        add_localized(&mut self.npc_sub_name, staged.npc_sub_name, session, sessions);
        add_localized(&mut self.quest_name, staged.quest_name, session, sessions);
        add_localized(&mut self.objectives_text, staged.objectives_text, session, sessions);
        add_localized(&mut self.item_name, staged.item_name, session, sessions);
        add_localized(&mut self.object_name, staged.object_name, session, sessions);
    }
}

impl Accumulator {
    /// An empty accumulator whose logs are files in `dir`, read back `segment_bytes` at a time.
    pub fn create(dir: &Path, segment_bytes: u64) -> Result<Accumulator> {
        Ok(Accumulator {
            sessions: Sessions::default(),
            zone_or_sort: ScalarSummary::default(),
            quest_name: ScalarSummary::default(),
            quest_level: ScalarSummary::default(),
            objectives_text: ScalarSummary::default(),
            objective_count: ScalarSummary::default(),
            npc_name: ScalarSummary::default(),
            npc_sub_name: ScalarSummary::default(),
            item_name: ScalarSummary::default(),
            object_name: ScalarSummary::default(),
            quest_characters: CharacterTally::default(),
            character_levels: CharacterTally::default(),
            quest_professions: ProfessionTally::default(),
            contributors: FxHashMap::default(),
            contributor_count: 0,
            required_level: ObservationLog::create(dir, "requiredLevel", segment_bytes)?,
            objectives: ObservationLog::create(dir, "objectives", segment_bytes)?,
            trigger_end: ObservationLog::create(dir, "triggerEnd", segment_bytes)?,
            started_by: ObservationLog::create(dir, "startedBy", segment_bytes)?,
            finished_by: ObservationLog::create(dir, "finishedBy", segment_bytes)?,
            reputation_reward: ObservationLog::create(dir, "reputationReward", segment_bytes)?,
            quest_xp: ObservationLog::create(dir, "questXp", segment_bytes)?,
            quest_factions: ObservationLog::create(dir, "questFactions", segment_bytes)?,
            turn_in_poi: ObservationLog::create(dir, "turnInPoi", segment_bytes)?,
            npc_spawns: ObservationLog::create(dir, "npcSpawns", segment_bytes)?,
            npc_level: ObservationLog::create(dir, "npcLevel", segment_bytes)?,
            npc_friendly_to_faction: ObservationLog::create(dir, "npcFriendlyToFaction", segment_bytes)?,
            npc_rank: ObservationLog::create(dir, "npcRank", segment_bytes)?,
            npc_drops: ObservationLog::create(dir, "npcDrops", segment_bytes)?,
            object_drops: ObservationLog::create(dir, "objectDrops", segment_bytes)?,
            object_spawns: ObservationLog::create(dir, "objectSpawns", segment_bytes)?,
            lookups: LookupAccumulator::default(),
        })
    }

    /// The id of a session's contributor: its submission's, or one of its own without one.
    fn contributor(&mut self, contributor_id: Option<String>) -> ContributorId {
        if let Some(&known) = contributor_id.as_ref().and_then(|id| self.contributors.get(id)) {
            return known;
        }
        let new = ContributorId(self.contributor_count);
        self.contributor_count += 1;
        if let Some(id) = contributor_id {
            self.contributors.insert(id, new);
        }
        new
    }

    /// Folded sessions so far.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Adds one observed session; sessions must come in fold order. Every staged field is named
    /// here, so a field added to StagedSession and not collected is a compile error.
    pub fn add(&mut self, staged: StagedSession) -> Result<()> {
        let staged = without_ignored(staged);
        let StagedSession {
            server_time,
            contributor_id,
            // Only exported, with --parquet: the output does not depend on the client.
            client: _,
            zone_or_sort,
            quest_name,
            quest_level,
            objectives_text,
            objective_count,
            npc_name,
            npc_sub_name,
            item_name,
            object_name,
            quest_characters,
            character_levels,
            quest_professions,
            required_level,
            objectives,
            trigger_end,
            started_by,
            finished_by,
            reputation_reward,
            quest_xp,
            quest_factions,
            turn_in_poi,
            npc_spawns,
            npc_level,
            npc_friendly_to_faction,
            npc_rank,
            npc_drops,
            object_drops,
            object_spawns,
            // Read only to leave a submission out; nothing is collected from it.
            object_loot_ids: _,
            lookups,
        } = staged;
        let contributor = self.contributor(contributor_id);
        let s = self.sessions.add(server_time, contributor);
        let sessions = &self.sessions;
        self.zone_or_sort.add_session(zone_or_sort, s, sessions);
        self.quest_name.add_session(quest_name, s, sessions);
        self.quest_level.add_session(quest_level, s, sessions);
        self.objectives_text.add_session(objectives_text, s, sessions);
        self.objective_count.add_session(objective_count, s, sessions);
        self.npc_name.add_session(npc_name, s, sessions);
        self.npc_sub_name.add_session(npc_sub_name, s, sessions);
        self.item_name.add_session(item_name, s, sessions);
        self.object_name.add_session(object_name, s, sessions);
        self.quest_characters.add(quest_characters, contributor);
        self.character_levels.add(character_levels, contributor);
        self.quest_professions.add(quest_professions, contributor);

        self.lookups.add(lookups, s, sessions);

        self.required_level.add(assign(required_level, s))?;
        self.objectives.add(assign(objectives, s))?;
        self.trigger_end.add(assign(trigger_end, s))?;
        self.started_by.add(assign(started_by, s))?;
        self.finished_by.add(assign(finished_by, s))?;
        self.reputation_reward.add(assign(reputation_reward, s))?;
        self.quest_xp.add(assign(quest_xp, s))?;
        self.quest_factions.add(assign(quest_factions, s))?;
        self.turn_in_poi.add(assign(turn_in_poi, s))?;
        self.npc_spawns.add(assign(npc_spawns, s))?;
        self.npc_level.add(assign(npc_level, s))?;
        self.npc_friendly_to_faction.add(assign(npc_friendly_to_faction, s))?;
        self.npc_rank.add(assign(npc_rank, s))?;
        self.npc_drops.add(assign(npc_drops, s))?;
        self.object_drops.add(assign(object_drops, s))?;
        self.object_spawns.add(assign(object_spawns, s))?;
        Ok(())
    }
}

impl Accumulator {
    /// Approximate memory per in-memory field, largest first (`--stats`).
    pub fn memory_report(&self) -> Vec<FieldMemory> {
        let mut report = Vec::new();
        let mut add = |field: &'static str, (rows, bytes): (usize, usize)| report.push(FieldMemory { field, rows, bytes });
        add("zoneOrSort (scalar)", self.zone_or_sort.memory());
        add("questName (scalar)", self.quest_name.memory());
        add("questLevel (scalar)", self.quest_level.memory());
        add("objectivesText (scalar)", self.objectives_text.memory());
        add("objectiveCount (scalar)", self.objective_count.memory());
        add("npcName (scalar)", self.npc_name.memory());
        add("npcSubName (scalar)", self.npc_sub_name.memory());
        add("itemName (scalar)", self.item_name.memory());
        add("objectName (scalar)", self.object_name.memory());
        add("questCharacters (scalar)", self.quest_characters.memory());
        add("characterLevels (scalar)", self.character_levels.memory());
        add("questProfessions", self.quest_professions.memory());
        let lookups = [
            ("lookup npcName", sum_locales(&self.lookups.npc_name)),
            ("lookup npcSubName", sum_locales(&self.lookups.npc_sub_name)),
            ("lookup questName", sum_locales(&self.lookups.quest_name)),
            ("lookup objectivesText", sum_locales(&self.lookups.objectives_text)),
            ("lookup itemName", sum_locales(&self.lookups.item_name)),
            ("lookup objectName", sum_locales(&self.lookups.object_name)),
        ];
        for (field, memory) in lookups {
            add(field, memory);
        }
        report.sort_by_key(|line| std::cmp::Reverse(line.bytes));
        report
    }

    /// Observations and bytes per log on disk, largest first (`--stats`).
    pub fn disk_report(&self) -> Vec<FieldMemory> {
        let mut report = Vec::new();
        let mut add = |field: &'static str, (rows, bytes): (u64, u64)| {
            report.push(FieldMemory {
                field,
                rows: rows as usize,
                bytes: bytes as usize,
            })
        };
        add("requiredLevel", self.required_level.size());
        add("objectives", self.objectives.size());
        add("triggerEnd", self.trigger_end.size());
        add("startedBy", self.started_by.size());
        add("finishedBy", self.finished_by.size());
        add("reputationReward", self.reputation_reward.size());
        add("questXp", self.quest_xp.size());
        add("questFactions", self.quest_factions.size());
        add("turnInPoi", self.turn_in_poi.size());
        add("npcSpawns", self.npc_spawns.size());
        add("npcLevel", self.npc_level.size());
        add("npcFriendlyToFaction", self.npc_friendly_to_faction.size());
        add("npcRank", self.npc_rank.size());
        add("npcDrops", self.npc_drops.size());
        add("objectDrops", self.object_drops.size());
        add("objectSpawns", self.object_spawns.size());
        report.sort_by_key(|line| std::cmp::Reverse(line.bytes));
        report
    }
}

fn sum_locales<T: Eq + Hash + crate::memory::HeapSize>(by_locale: &IndexMap<String, ScalarSummary<T>>) -> (usize, usize) {
    by_locale
        .values()
        .map(ScalarSummary::memory)
        .fold((0, 0), |(r, b), (rows, bytes)| (r + rows, b + bytes))
}
