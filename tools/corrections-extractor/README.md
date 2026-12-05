# corrections-extractor

Extracts Questie DB corrections and translations from every submission in the OVH archive bucket (or a local [trace-data](https://github.com/Questie/trace-data) checkout) and writes them as paste-ready `forever*Traces.lua` and lookup modules.

The output is a set of CORRECTIONS modules (only fields we actually observed), meant to be layered on top of Questie's base DB, not a full DB dump. Only sessions from WoW Forever builds (interfaceVersion `16xxx`) are used, and only IDs above the known Classic maximum per entity are exported (except quest XP, which is exported for every quest, and the translations, which cover every observed ID).

## Requirements

- Node.js 24
- npm
- For `npm run backtest:requirements` only: a Lua 5.1 executable named `lua5.1` on the `PATH` (macOS: `brew install lua@5.1`; Debian/Ubuntu: `apt install lua5.1`)

## Installation

```sh
cd tools/corrections-extractor
npm ci
```

## Usage

```sh
npm run extract
```

Submissions come from one of two sources:

- By default the archive bucket, through [rclone](https://rclone.org) and the team's remote `ovhcloud-de:trace-intake-ovh`. Set `TRACE_REMOTE` to use another remote. Only the submissions not observed yet are downloaded, 1000 at a time, into a temporary directory that is removed after each batch. The next batch downloads while the current one is observed.
- A local `trace-data` checkout when `TRACE_DATA_DIR` is set, e.g. `TRACE_DATA_DIR=../../../trace-data npm run extract`.

Every new `submissions/<yyyy-mm>/*.json` file is decoded natively (print encoding, raw deflate, CBOR) and observed in worker threads (one per CPU core but one). Set `EXTRACT_WORKERS` to use fewer threads, e.g. `EXTRACT_WORKERS=4 npm run extract` (`0` observes on the main thread). Submissions that fail to load are reported and skipped; the rest still runs.

### Observation store

The observations are kept between runs in `TRACE_STORE_DIR`, by default `trace-session-store` next to the QuestieTrace checkout (`../../../trace-session-store`):

| File | Content |
|---|---|
| `manifest.json` | Observer version and, per observed submission, its batch, load errors and counts |
| `batches/<n>.sessions.parquet` | One row per observed session copy (submission, session key, contributor, server time) |
| `batches/<n>.observations.parquet` | One row per observation (field, entity, value as JSON, confidence, time) |

A run therefore only observes submissions added since the last one. Submissions no longer in the source (rejected ones are deleted from the bucket) are dropped, and older submissions that may hold copies of their sessions are observed again. When the observer code changes (a hash of the sources listed in `src/store/observer-version.ts`), the store is dropped and every submission is observed again. The dropped store is moved to `backup/` in the store directory and only removed once a run finishes; if that run fails or is stopped, the backup is kept, also across further observer changes. To restore it, move its contents back into the store directory. Delete the directory to force a full re-observation.

Each run also writes `sessions.parquet` (the sessions in use) and `views.sql` into the store, so it can be queried with the DuckDB CLI, see [the data flow](../../docs/data-flow.md#querying-observations).

To only re-run the merge, e.g. after changing code in `src/extract/merge/`, run `npm run extract:offline`. It extracts from the stored submissions without listing or downloading anything from the source, so new submissions are not added and removed ones not dropped. When the observer code changed, it fails and leaves the store untouched.

### Developing observers on a sample

Changing observer code empties the store, so the next run observes every submission again. While working on an observer, use a fixed sample instead:

```sh
EXTRACT_SAMPLE=5 npm run extract   # 5 % of submissions, the same ones every run
```

The sample has its own store (`trace-session-store/sample-5/`) and output (`output/sample-5/`). See [the data flow](../../docs/data-flow.md) and [the ADRs](../../docs/adr/) for the overall picture.

Exports are cumulative, so one session shows up in many submissions. Submissions are folded newest first and only the newest copy of each session is used. All stored observations are folded in on every run; raw observations of fields with a custom merge are written to `output/.observations/` (removed after the run) and read back one part at a time, so memory use stays about flat.

The results are written to `output/`:

| File | Content |
|---|---|
| `foreverNpcTraces.lua` | NPC corrections |
| `foreverQuestTraces.lua` | Quest corrections |
| `foreverQuestDynamicTraces.lua` | Quest values that differ between Alliance and Horde (starters, finishers, reputation rewards, e.g. the Craftsman's Writs), as Dynamic Corrections: `:LoadDynamic()` returns the corrections of the player's faction. Only for quests above the Classic maximum. These fields are left out of `foreverQuestTraces.lua` for such quests; QuestieDB needs a manifest entry for the module |
| `foreverItemTraces.lua` | Item corrections. Names come from the enUS `ItemSparse` DB2 export (see below), the trace's only for items it lacks |
| `foreverObjectTraces.lua` | Object corrections |
| `killCredit-review.json` | Per exported kill credit objective (an objective that progressed with several NPCs, Questie's `killCreditObjective`), the NPCs it names and those left out, with their contributor counts. An NPC is left out when its name shares fewer words with the objective than another NPC's (Rog'mar Scouts among the Farholde Scouts to rescue), or when fewer than a quarter as many contributors progressed the objective with it as with the most common one. The word filter runs first, so a left-out NPC can have more contributors than a kept one. For review: the quarter threshold is a stopgap, as an NPC targeted right after the one that made the objective progress is sometimes taken for it |
| `xpDB-traces.lua` | Quest XP rows (`QuestXP.db[questId] = {level, xp}`) for every quest seen in Forever, Classic ones included (unlike the other exports, not limited to IDs above the Classic maximum), from `GetRewardXP`. Only samples where the quest is at most five levels below the player are used, as the client scales the reward down beyond that. The shown XP is rounded, so it is matched with the Forever `QuestXP` DBC table (`src/extract/merge/resources/QuestXP.*.csv`) and the table's raw value is written; samples that match no value of the quest level are dropped. Place it in QuestieDB `support/Forever/QuestXP/` |
| `lookup{Npcs,Quests,Items,Objects}/<locale>.lua` | Translations, see below |
| `meta.json` | `sessionCount`, `submissionCount`, `exportCount`, `skippedFiles`, `partialFiles` (submissions of which only some exports could be decoded), `duplicateSessionsSkipped`, `itemsMissingFromCsv` (exported items, `{id, locales}`, with the locales whose `ItemSparse` CSV has no name for them, see below) and `generatedAt` of the run |

The trace-analyzer's Extract tab shows these files for copy/download.

### Translations

The same run writes Questie l10n lookup modules for every non-enUS locale found in the Forever traces, one directory per entity (`output/lookupNpcs/`, `output/lookupQuests/`, `output/lookupItems/`, `output/lookupObjects/`) with one file per locale (e.g. `output/lookupItems/deDE.lua`). Unlike the corrections, every observed ID is exported, Classic ones included. NPC subnames come from the mouseover tooltip (`UnitSubName`); NPCs without an observed subname get `nil`. Traces recorded with schema 21 or later carry the NPC's GUID with each subname (`UnitSubNameGUID`). For older traces the NPC is inferred: it is the one targeted within a second after the subname was shown, outside of combat (see `observers/npc/subName.ts`). Because subnames are sometimes attached to a neighbouring NPC, a subname is only exported when at least two sessions with a server time saw it and it has twice the sessions of any other value for that NPC (`aggregateAgreedScalarSummary`).

Item names, in the corrections and in the lookups, come from the `ItemSparse` DB2 exports in `src/extract/merge/resources/`, one per locale (`ItemSparse.<build>.<locale>.csv`): item links carry random suffixes ("of the Bear"), the CSV names do not. Items a CSV lacks keep their trace name, and the run ends with a warning listing them, as the CSVs may then need an update. These CSVs are only read by the merge, so replacing them never rebuilds the observation store. CSVs the observers need stay in `src/extract/resources/`.

## How it works

1. `src/store/source.ts` lists the submissions and fetches new ones, `src/core/trace-data/` decodes them.
2. `foldSessions` (`src/extract/index.ts`) runs every observer in `src/extract/observers/` over the submission's sessions and collects their observations. Fields with the default scalar merge only keep a per-value summary; fields with a custom merge (spawns, drops, ...) keep every observation.
3. The observations of new submissions are added to the store (`src/store/observed-store.ts`), then every stored session is replayed in fold order.
4. After the last session, `finalize` aggregates the observations into one fact per entity and field (custom merges live in `src/extract/merge/`), builds the per-entity records (`src/extract/emit/`) and writes the Lua modules (`src/extract/schema/corrections-writer.ts`).

### Quest-giver correlation

`startedBy` and `finishedBy` take the giver from `questnpc`, using `npc` only as a fallback for gossip quest lists. A giver is only exported once at least 5 sessions saw it (`MIN_GIVER_SESSIONS` in `src/extract/merge/quest/relations.ts`), since a wrong giver does more harm than a missing one. NPC/object `questStarts` and `questEnds` are derived from those exported quest records so both sides agree.

Quest and `GOSSIP_SHOW` lookups include synchronous API samples recorded after the raw event, but stop before the next raw event in the same frame. Ambiguous clock ties are skipped rather than resolved to an arbitrary giver. Recorded nil transitions clear earlier GUIDs; unchanged GUIDs remain usable during long dialogs.

Gossip lists remain change-only. The extractor replays every `GOSSIP_SHOW` using the last observed available/active quest lists and the giver at that event. This recovers identical lists offered by different NPCs without changing recordings, including existing traces. An observed empty or nil list clears previous quests. No gossip relation is inferred without a `GOSSIP_SHOW` event.

As with GUID replay, missing samples retain the last observed state. The format cannot distinguish an unchanged successful read from a failed probe. A failed list read at a different NPC can therefore reuse an earlier list incorrectly; this is an explicit limitation of last-observed-state inference, not proof of a successful read at every event.

### Required races

`requiredRaces` and `requiredClasses` are whitelists of what was seen: a quest is only offered to, accepted, carried or turned in by characters that may take it. Every class seen with a quest is allowed, `0` when every class played was. Every race seen is allowed too, however rarely. Of the races not seen, those of the faction seen are left out when no character of them played an allowed class, or when at least 10 sightings of them were expected (`MIN_EXPECTED_SIGHTINGS`): the sightings of the quest times the race's share of the faction's characters of an allowed class. The sightings are the distinct contributors of each race/class combination that saw the quest, added up, so a contributor with characters of several combinations counts once per combination, not once per quest. The combinations and the shares come from the characters played (`characterLevels`), not a fixed list: a combination weighs as many distinct contributors as it had at the level where it had the most (`playedCounts` in `src/extract/index.ts`), not as all characters ever played or summed over levels. Only the ratio between the races matters for the shares, but the threshold is compared against those added-up sightings, so a combination with many contributors dropping out after the first levels counts for fewer than its characters. So a quest many Tauren and no other race saw gets `raceIDs.TAUREN`, a rarely done one keeps its faction (`ALL_HORDE` / `ALL_ALLIANCE`). When races were only left out for playing no allowed class, the faction is written too: the class mask hides the quest from them anyway. Both factions seen means `0`, unless only Skyborne races saw it: the same test then runs over the races of both factions, and `SKYBORNE_ALLIANCE + SKYBORNE_HORDE` (or one of them) is written only when every other race is left out. If the expected-sightings rule keeps another race, the result stays `0`. Race masks use QuestieDB's `raceMaskById` (Skyborne: bits 32 and 33), class masks bit `classId - 1`; both are written with QuestieDB's names, as manual corrections do (`raceIDs.TAUREN + raceIDs.SKYBORNE_HORDE`, `classIDs.WARRIOR + classIDs.MAGE`, `classIDs.NONE`). Only quests above the Classic maximum are exported.

`npm run backtest:requirements -- <store dir>` checks the rule against Questie's Classic masks of the Classic quests Forever players do (profession quests left out, as Forever ties them to the classes that can wear what they make), by race/class combination and by how many contributors saw a quest: quests hiding a combination Classic allows, quests allowing one it excludes, and class quests restricted exactly. It also scores the race masks against the manual `requiredRaces` fixes of QuestieDB's Forever corrections (`foreverQuestFixes.lua`, `legacy/classicQuestFixes.lua`; third argument: that directory, default `../../../QuestieDB/src/corrections/Forever`), checks a list of race quests checked by hand, and repeats all of it for several `MIN_EXPECTED_SIGHTINGS`. It builds the played counts from the store the same way as `playedCounts`, so its numbers follow the same per-level maximum.

## Development

```sh
npm test
npm run typecheck
```
