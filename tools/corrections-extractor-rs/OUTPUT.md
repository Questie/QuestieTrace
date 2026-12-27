# What the extractor writes

The [corrections extractor](README.md) turns every submission of the trace archive into paste-ready `forever*Traces.lua` and lookup modules. This page says what each file holds and the rules behind it.

Questie loads the corrections over its base database. The extractor reads Forever sessions
(interface version `16xxx`) and includes sessions without version information to cover early traces.
For IDs at or below the [Classic maximum for each entity](crates/corrections-observe/src/observe.rs),
[only three correction fields](crates/corrections/src/finalize.rs) can override the base data —
`name`, `objectivesText` and `reputationReward`. Quest XP and translations also include Classic IDs.

## Output

The results are written to `output/`:

| File | Content |
|---|---|
| `foreverNpcTraces.lua` | NPC corrections |
| `foreverQuestTraces.lua` | Quest corrections |
| `foreverQuestDynamicTraces.lua` | Quest values that differ between Alliance and Horde (starters, finishers, reputation rewards, e.g. the Craftsman's Writs), as Dynamic Corrections: `:LoadDynamic()` returns the corrections of the player's faction. Only for quests above the Classic maximum. These fields are left out of `foreverQuestTraces.lua` for such quests; QuestieDB needs a manifest entry for the module |
| `foreverItemTraces.lua` | Item corrections. Names come from the enUS `ItemSparse` DB2 export (see below), the trace's only for items it lacks |
| `foreverObjectTraces.lua` | Object corrections |
| `killCredit-review.json` | Each exported kill credit objective, the NPCs kept and dropped, and the total contributor count for each. The [merge](crates/corrections/src/merge/quest/objectives.rs) also checks unambiguous matches. Each NPC in a multi-NPC credit needs at least two unambiguous contributors and at least 10% as many as the strongest candidate. |
| `requiredSkill-review.json` | Each exported profession requirement, its skill line and rank, acceptances, distinct contributors, and the level breakdown used to estimate how many would have lacked the profession. |
| `xpDB-traces.lua` | Quest XP rows (`QuestXP.db[questId] = {level, xp}`) for every quest seen in Forever, Classic ones included, from `GetRewardXP`. Only samples where the quest is at most five levels below the player are used, as the client scales the reward down beyond that. The shown XP is rounded, so it is matched with the Forever `QuestXP` DBC table (`crates/corrections/resources/QuestXP.*.csv`) and the table's raw value is written; samples that match no value of the quest level are dropped. The quest level is the one observed in the quest log. When none was recorded there, the level its giver listed in the gossip window or the quest greeting is used, whether or not the quest was ever accepted; a quest with no observed level has no row. Place it in QuestieDB `support/Forever/QuestXP/` |
| `lookup{Npcs,Quests,Items,Objects}/<locale>.lua` | Translations, see below |
| `meta.json` | `sessionCount`, `submissionCount`, `exportCount`, `skippedFiles`, `partialFiles` (submissions of which only some exports could be decoded), `duplicateSessionsSkipped`, `itemsMissingFromCsv` (exported items, `{id, locales}`, with the locales whose `ItemSparse` CSV has no name for them, see below) and `generatedAt` of the run |

The trace analyzer's Extract tab offers the five `forever*Traces.lua` modules for copying or downloading.

### Parquet

With `--parquet` a run also writes what was observed in every session it replayed, to the output directory or `--parquet-dir`, for queries with DuckDB:

```sh
cd output && duckdb -init views.sql -c "SELECT * FROM observations WHERE field = 'npc_spawns' AND entity = 20001"
```

| File | Content |
|---|---|
| `sessions-<generation>.parquet` | One row per session of every replayed submission that could be read: `submission`, its `rank` (0 is the newest), the session's `idx` in it, `session_key` (`startedAt:startedAtPrecise`), `status`, `contributor`, `server_time`, the client it was recorded with (`interface_version`, `build`, `client_locale`: the first `GetLocale()`) and whether it was `observed` (a Forever session; the client is only known of those). `status` is `used` when the session went into the output, `duplicate` when a newer submission's copy held its key (even one that was left out) or the submission repeated it, `unofficial` or `blocked` when its submission was left out. `used` means the replay took the session as the newest copy, not that it had observations: see `observed` |
| `observations-<generation>.parquet` | One row per observation: `submission`, `idx`, `kind`, `field` (the Rust field name, such as `quest_name` or `npc_spawns`), `entity`, `locale`, `confidence`, `value` (JSON), `t` (seconds into the session), `count`, `max_t`, `latest_t`. Fields with a custom merge (`kind` `custom`) have a row per observation. Scalar fields (`scalar`) and translations (`lookup`, with their `locale`) are summarized per session and value as they are observed, so their row stands for `count` observations, `t` being the first one's |
| `views.sql` | The views `sessions`, `observations` (of the used sessions, with their session's columns) and `all_observations` (whatever the status) |

Each run writes the two Parquet files anew under a new `<generation>` (a timestamp), to a staging directory first, puts `views.sql` in place last (it names the files of its generation) and then removes the files of older generations, so only `<prefix>-<digits>.parquet` files are ever removed. A run that fails before its output is written leaves the last run's. Load `views.sql` again after each export: a query still running on the old generation can fail when a later export removes its files. Two exports to one directory cannot run at once; the second stops with an error.

### Translations

The same run writes Questie l10n lookup modules for every non-enUS locale found in the Forever traces, one directory per entity (`output/lookupNpcs/`, `output/lookupQuests/`, `output/lookupItems/`, `output/lookupObjects/`) with one file per locale (e.g. `output/lookupItems/deDE.lua`). Lookups cover all observed IDs, including Classic IDs. NPC subnames come from the mouseover tooltip (`UnitSubName`); NPCs without an observed subname get `nil`. Traces recorded with schema 21 or later carry the NPC's GUID with each subname (`UnitSubNameGUID`). For older traces the NPC is inferred: it is the one targeted within a second after the subname was shown, outside of combat (see `crates/corrections-observe/src/observers/npc/sub_name.rs`). Because subnames are sometimes attached to a neighbouring NPC, a subname is only exported when at least two sessions with a server time saw it and it has twice the sessions of any other value for that NPC (`aggregate_agreed` in `crates/corrections/src/merge/scalars.rs`).

Item names, in the corrections and in the lookups, come from the `ItemSparse` DB2 exports in `crates/corrections/resources/`, one per locale (`ItemSparse.<build>.<locale>.csv`): item links carry random suffixes ("of the Bear"), the CSV names do not. Items a CSV lacks keep their trace name, and the run ends with a warning listing them, as the CSVs may then need an update. These CSVs are only read by the merge, so replacing them never rebuilds the observation store. CSVs the observers need are in `crates/corrections-observe/resources/`.

## How it works

1. The archive is listed, and the submissions that were not observed before are read and decoded (print encoding, raw deflate, CBOR).
2. Every observer runs over each session of a submission and collects its observations. Fields with the default scalar merge only keep a per-value summary; fields with a custom merge (spawns, drops, ...) keep every observation.
3. The observations are added to the observation store, and then every stored session is replayed. Exports are cumulative, so one session shows up in many submissions: they are folded newest first, and only the newest copy of each session is used.
4. After the last session, `finalize` aggregates the observations into one fact per entity and field, builds the per-entity records and writes the Lua modules.

[DESIGN.md](DESIGN.md) says where each step is in the code.

### Quest-giver correlation

`startedBy` and `finishedBy` take the giver from `questnpc`, using `npc` only as a fallback for gossip quest lists. A [giver](crates/corrections/src/merge/quest/givers.rs) needs at least five sessions and at least 0.5% as many sessions as the quest's most frequently seen giver. NPC/object `questStarts` and `questEnds` are derived from those exported quest records so both sides agree.

Quest and `GOSSIP_SHOW` lookups include synchronous API samples recorded after the raw event, but stop before the next raw event in the same frame. Ambiguous clock ties are skipped rather than resolved to an arbitrary giver. Recorded nil transitions clear earlier GUIDs; unchanged GUIDs remain usable during long dialogs.

Gossip lists remain change-only. The extractor replays every `GOSSIP_SHOW` using the last observed available/active quest lists and the giver at that event. This recovers identical lists offered by different NPCs without changing recordings, including existing traces. An observed empty or nil list clears previous quests. No gossip relation is inferred without a `GOSSIP_SHOW` event.

As with GUID replay, missing samples retain the last observed state. The format cannot distinguish an unchanged successful read from a failed probe. A failed list read at a different NPC can therefore reuse an earlier list incorrectly; this is an explicit limitation of last-observed-state inference, not proof of a successful read at every event.

### Professions, classes and races

The [profession merge](crates/corrections/src/merge/quest/required_skill.rs) considers professions
present at every observed acceptance. It uses profession frequencies at the same character levels
to estimate how many contributors would normally lack each profession. The highest estimate wins
if it reaches ten. The required skill is the lowest observed rank rounded down to a multiple of
five, with a minimum of one.

If only one class saw the quest, the extractor drops the profession requirement. Otherwise a
quest with a profession requirement allows every class and every race of the factions seen.

For other quests, the [class and race masks](crates/corrections/src/merge/quest/character_requirements.rs)
allow every class and race seen with the quest, whether offered, accepted, carried or turned in.
When every class played saw the quest, the class mask is `0`.

For an unseen race of an observed faction, the extractor estimates how many sightings to expect
from its share of characters playing an allowed class. It excludes the race if at least ten
sightings were expected or no one played an allowed class on that race. The threshold was
chosen against Classic race masks and QuestieDB's manual Forever corrections. Lower thresholds
excluded races from rarely seen quests too readily.

- Sightings count distinct contributors per race and class combination. A contributor can count
  once for each combination. The population for each combination is the largest distinct
  contributor count at any one level (see `played_counts` in [finalize.rs](crates/corrections/src/finalize.rs)).
- If class restrictions alone explain the missing races, the faction mask suffices. With both
  factions seen, the race mask is `0` unless only Skyborne races remain after the same test across
  both factions.
- QuestieDB's `raceMaskById` assigns Skyborne bits 32 and 33. Class bits are `classId - 1`.
  Lua uses names such as `raceIDs.TAUREN`, `raceIDs.SKYBORNE_ALLIANCE + raceIDs.SKYBORNE_HORDE`
  and `classIDs.WARRIOR + classIDs.MAGE`. These masks only apply above the Classic quest maximum.
