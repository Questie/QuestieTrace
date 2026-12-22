# Relations: copies, ties and audiences the recordings cannot tell apart

Written 2026-12-03, after reviewing the full-archive relations run (606k submissions, 3.1M episodes) against
QuestieDB's authored Forever fixes (`src/corrections/Forever/foreverQuestFixes.lua`). The run reported 36 accepted
relations that conflict with the authored data. Checked one by one, only 2 of them are real: 96322 needs 95379 as well
as 96255, confirmed in replayed sessions. The other 34 come from four flaws, all fixable:

| Problem | Conflicts it made |
|---|---:|
| 1. Copies of one quest treated as different quests | 32 |
| 2. Prerequisites the recordings cannot separate, ranked anyway | 1 (94490) |
| 3. "Never both completed" trusting race masks that are too wide | 1 (94493) |
| 4. A signal's silence counted where it could not have seen the relation | (raised 94493 from 0.1 to 0.937) |

They make the output look less trustworthy than it is, and the same flaws are likely among the 837 relations of quests
without authored data, where nothing flags them.

**Outcome (December 3, branch `feat/relations-rs`).** Problems 1, 2 and 4 are fixed, each in its own commit, each
section below saying what was done and what it changed on the archive of December 1. Conflicts with the authored data:
36 → 4 (copies) → 3 (silence) → 2 (ties): only 96322's two remain, the real ones. Problem 3 was misdiagnosed: 94493 is
done by every race, and the exclusion test already does what the fix asked; the false exclusion came from problem 4
alone. Two parts of this plan were dropped on the data (no "redundant" outcome for cross-faction copies, offer-set left
alone), and ties needed one more rule in combine than planned (6c). Each section says why.

Code references are to `tools/corrections-extractor-rs/crates/relations/src` at `126613c`.

## Problem 1: copies of one quest are treated as different quests

**The fact.** Many Forever quests exist in several copies (faction or race versions). When a character turns in any
copy, the server marks every copy completed in the same completed-set change. The recordings show it plainly: each
pair is seen completed at the same moment thousands of times, and each copy is turned in by different characters.

**Who knows it.** Only cooccurrence (`signals/cooccurrence/coflag.rs`). It finds these pairs ("co-flagged copies"),
treats a group of them as one prerequisite step ("any of them will do", `prerequisites.rs`), and emits them as
`exclusiveTo` candidates (`note: kind=coflag`). The rest of the pipeline recognises copies **only by name**:

- offer-set: `co_completed` (`signals/offer_set/infer.rs`) needs the same name;
- combine: `choose_group_kind` (`combine/resolve.rs`) counts "same-name copies as one" through `family_of`, which is
  the quest name.

**What goes wrong.**

1. **"All of" over copies.** To Thunder Bluff (98362) and To Darnassus (98397) were given
   `preQuestGroup {98739, 98738}` and `{98731, 98738}` at score 0.996. Those blessings (98731, 98738, 98739) are
   copies with different names ("Blessings of the Great Cat Spirit" / "…Great Windborne Cat Spirit"), completed
   together, and exclusive in QuestieDB: "needs both" is impossible. offer-set saw both completed at every sighting
   (as everyone does), emitted `preQuestGroup` for each, and combine, which trusts offer-set for AND, saw two
   "distinct" families each with AND evidence. Its own rule ("AND over a family with several copies is kept as OR")
   would have caught it, had the copies been one family.
2. **Copies reported as conflicts.** `status_of` (`combine/views.rs`) compares bare quest IDs: a target that is a copy
   of the authored target is a `conflict`. That made 28 of the 36:
   - another copy's ID: 94369 → 92646 vs authored 93835, 92446 → 95027 vs 92609, 94050 → 6063 vs 94013,
     98731 → 98342 vs 98396, 98739 → 98396 vs 98342, 92467 → 94373 vs {1516, 1519, 92466} (6);
   - extra copies added to an authored list: Call of Earth 94374 and 92466 (4);
   - `exclusiveTo` between Alliance and Horde copies of The Battle for Darkspear Islands! (98903–98908) that no
     character can both take (18).

   None of these changes anything in game: listing either copy is satisfied the same way. But they bury the real
   findings, and they invited a wrong reading.

**The fix** (done).

1. **One definition of a copy.** Cooccurrence's co-flag set is the authority: completed in the same change, each
   turned in by different characters. Cooccurrence lists the co-flagged pairs turned in from both sides as `copies` in
   its candidates file (a typed list, not the `kind=coflag` note text; 1,252 of 2,308 co-flags on December 2: a pair
   only ever flagged one way can be a breadcrumb its target's turn-in flags), and combine builds one `Copies` index
   from them (`combine/copies.rs`; copies of a copy are copies). Combine refuses a cooccurrence file without the list:
   one left from an older run would quietly bring the old readings back.
2. **Families for AND and OR.** Resolution's `family_of` (`choose_group_kind`, and the breadcrumb rule's copies) is a
   `Families` group: copies, plus quests of the same name, as before. Copies alone are one prerequisite, an OR list:
   98362 and 98397 become `preQuestSingle` with the blessings as alternatives, which is what QuestieDB has. Next to
   another prerequisite, an AND list may name every copy, since completing one completes them all (only same-name
   copies that complete separately keep a list OR). Cross-validation groups keep starting from same-name families: co-flagged copies are exclusive
   pairs, which already join their groups, so the folds stay as they were.
3. **Compare modulo copies, where copies work the same in game.** In `status_of`, a target that is a copy of the
   reference's target is `agree`, shown as "agree, copy of X" in the review (`copyOf` in relations.json), not
   `conflict`, and the reference's target does not count as missing. Prerequisites only ask whether a quest is
   completed, so a copy always does; Questie also hides a quest while an exclusiveTo target is in the log, so there a
   copy only does when no one who can take the quest can take the copy (the faction and race copies; the audience
   check moved from offer-set's `VariantIndex` to `race_masks::Audiences`, so both use one). Other fields are
   compared exactly. Only co-flags make copies here, not names: Call of
   Earth's three steps share one name (1516, 1517 and 1518 are steps 1, 2 and 3), and co-flags keep them apart
   ({1516, 1519, 92466, 94373} are step 1's copies, {1517, 1520, 92467, 94374} step 2's).

What changed from the first version of this plan, and why:

- **No "redundant" outcome for exclusiveTo between copies with disjoint audiences.** The plan wanted such pairs
  neither counted nor written. On the run of December 2, 502 of the 1,364 written exclusive pairs are co-flagged
  copies with disjoint race or class masks, 435 of them on quests with reference data, and QuestieDB lists 339 of
  those itself: its authors do write cross-faction copies into `exclusiveTo`. Dropping them would contradict that
  and cost recall. Comparing modulo copies already makes Darkspear's 18 agree.
- **offer-set is unchanged.** Signals are independent of each other by design (`signals/mod.rs`), so offer-set
  cannot take its copies from cooccurrence's. Its `co_completed` stays a stricter rule of its own (same name and
  identical observations), and combine reconciles the two: 98362's AND claims from offer-set now fall into one family.

**Result on the archive of December 1** (signals and combine re-run on the stored episodes): conflicts with the
authored data 36 → 4 (94490, 94493, 96322 twice). 32 relations went from conflict to agree as copies: the 28 above and
4 on Classic quests (1462, 1516, 1519, 7670). The only relations written differently are 98362's and 98397's, now
OR lists. Held-out metrics: authored preQuestSingle TP 1114 → 1118, authored preQuestGroup FP 6 → 2, nothing else
moved. Every other signal's file is unchanged. A replayed session shows a tauren druid turn in 98739 and the completed
set gain all three blessings in one change, 98362 offered a moment later.

**Tests.** Each failed before the fix and passes after it:

- Two co-flagged copies with *different* names, each with a trusted `preQuestGroup` claim: `preQuestSingle {both}`;
  with a third prerequisite, `preQuestGroup` of all three (`reads_co_flagged_copies_with_different_names_as_one_prerequisite`).
- The authored data names copy A; the traces name copy B: agree for prerequisites and for an exclusiveTo across
  audiences, conflict for an exclusiveTo within one audience, in the other prerequisite list, or for nextQuestInChain
  (`a_target_agrees_with_the_reference_target_it_is_a_copy_of_where_copies_work_the_same_in_game`).
- `Copies` and `Families`: copies of copies; two steps of one name are no copies but one family; cooccurrence lists only
  pairs turned in from both sides; combine reads `copies` and refuses a cooccurrence file without them.

## Problem 2: prerequisites the recordings cannot separate are ranked anyway

**The case.** 94490 Ripped Missive is started from an item (265476). QuestieDB says it needs all of 94485 Tears of the
Lady, 94486 Feathers for Binding and 94487 Unwanted and Unworthy (three side quests from the same NPC). In the
recordings, every character who got the Missive had all three completed: 6,531 of 6,531 at every sighting
(offer-set), 19,914 of 19,914 before taking it (cooccurrence), no exception for any of the three. The recordings
cannot tell "all three" from "any one". The run still wrote `preQuestSingle {94486}` (0.905), with 94487 (0.811) and
94485 (0.572) as near misses: a conflict with QuestieDB that the data does not support.

**Where it comes from.** Cooccurrence (`signals/cooccurrence/prerequisites.rs`) prunes the steps that every taker
completed down to the nearest ones, then `rank_steps` orders them by hand-offs per taker, and the first becomes
`preQuestSingle` (high score) while the others become `preQuestGroup` (score 0.5). That is right when one step clearly
leads into X. Here the three rates were 0.42, 0.39 and 0.33: nothing to choose between. Because the quest starts from an
item, there is no giver list that could show it missing while some but not all three are done, so offer-set could not
confirm AND either (`allOfConfirmed=false`). Combine then accepted the single.

**The fix.**

1. **Decide only on a clear lead.** In cooccurrence, the first-ranked step becomes `preQuestSingle` only when it leads
   the next clearly: for example, its hand-off rate at least twice the next one's. Calibrate the margin on the
   held-out ground truth, as the other thresholds are. Without a clear lead, the tied steps are emitted as one
   undecided set (a note on the candidates, `tied=n`), not as a single prerequisite.
2. **Undecided is an outcome.** In combine, a tied set with AND evidence for every member becomes `preQuestGroup`, as
   today. Without it, nothing is written to the Lua, and the review lists it as "undecided: all of, or any one of
   {94485, 94486, 94487}".
3. **Status.** An undecided set that contains the authored prerequisites (an authored `preQuestGroup` within it, or an
   authored `preQuestSingle` meeting it) is `consistent`: neither agree nor conflict.
4. **Later.** What would separate "all of" from "any one" for an item-started quest: using the item while some but not
   all three are done, and whether its quest detail opens. That is not modelled today.

**Tests.** The first fails today; the second guards current behaviour:

- Three sibling prerequisites completed by every taker, with near-equal hand-off rates: no `preQuestSingle`; the
  review says undecided; authored `preQuestGroup {all three}` gives status consistent.
- The same, but one step with a clearly higher hand-off rate: it stays `preQuestSingle`.

**What was done.**

- **The margin, calibrated:** on the archive of December 1, 219 quests with reference data had two or more ranked
  steps. Below a lead of twice the next step's hand-off rate, rank 1 alone was right for 2 of 93 quests and the
  reference was "all of them" for 83; the 7 written as `preQuestSingle` were right 2.5 times. From twice the rate on,
  all 9 written singles were right. So `min_lead` is 2 (`prerequisites::tied_steps`); a first step with no hand-offs
  at all keeps today's ranking (it scores 0.3 or less anyway). No minimum count of hand-offs: the 3 ties whose first
  step had fewer than five were right neither as one prerequisite nor as all.
- **cooccurrence:** steps without a clear lead are all emitted as `preQuestGroup`, scored like the steps that do not
  lead (calibration.rs), with `tied=n` in the note, and listed as a typed `Tie` in its candidates file (`ties`).
- **combine, rule 6c:** a tie none of whose members was accepted is still written as an AND list when each member has
  its own trusted AND claim and a probability of at least 0.5, on 6b's terms (outcome `tie-group`, with its own wording
  in the review and the Lua comment). It runs before the rest of 6b, so 6b can add a further prerequisite with AND
  evidence of its own to the list a tie made (a reviewer's catch: run after, the list stayed incomplete). This turned out to be needed, not
  optional: without it, the experiment lost 6585's and 7630's AND lists (correct, inherited), which had formed only
  because rank 1's strong single claim got one member accepted. Otherwise, a quest left without any prerequisite marks
  its tie members `undecided` (an outcome, not written), with a note in relations.json and the review; undecided
  edges are shown with their evidence whatever their probability. A quest whose
  prerequisite was found elsewhere (92693: its tie is two steps with hand-offs from 0.3% of takers) is not undecided.
- **Status:** an undecided tie is not written, so it is neither agree nor conflict; no "consistent" status was needed.
  Every undecided tie with reference data contains the reference's prerequisites (207, 94490, 99199: exactly its AND
  list; 97404: its single), except 92727's, whose reference names another quest (nothing written before or after).

**Result on the archive of December 1** (cooccurrence and combine re-run): conflicts with the authored data 3 → 2
(96322 twice, the real ones). 94490 is undecided; so are 207, 8121, 92727, 97404, 99199 and four quests without
reference data. Held-out metrics, against the run before: authored preQuestSingle TP 1118 → 1121 and FP 17 → 16,
authored preQuestGroup recall 0.781 → 0.800, inherited preQuestGroup recall 0.897 → 0.910, inherited preQuestSingle
TP 1654 → 1656; inherited "any prerequisite" one more FP (precision 0.9824 → 0.9819). Written relations 7713 → 7724:
four no longer (207's and 94490's conflicting singles, 961's correct single at 0.898 now, 98223's single, no
reference), fifteen new (7631's AND list through 6c; 93422's and 93444's, whose first member now crosses the threshold
and 6b completes; and singles crossing it with the refit: 934, 8316, 8379, 8381, 90865, 98287). A replay of 94490's takers: each had all three done before accepting it,
and which one came last varies by character.

## Problem 3: "never both completed" trusts race masks that are too wide

**The case.** The run wrote 94493 A Sacrifice in Vain (a level-11 Skyelf starting quest) `exclusiveTo` 1171 The Brood
of Onyxia (a level-43 Horde quest in Dustwallow Marsh). QuestieDB gives 94493 no race restriction (`raceIDs.NONE`,
`foreverQuestFixes.lua` line 3994), so the pipeline counted every Horde character who did The Brood of Onyxia as one who
could have taken 94493: 3,389 of them, against 41 who did 94493. If the quests were unrelated, about 7 characters would
have done both (`expected=7.2`); none had, so the pair looked exclusive. The evidence says it outright: "race 6, level
52: completed 1171, never took 94493". They never took it because it is not their race's quest.

**Where it comes from.** Cooccurrence's exclusion test (`signals/cooccurrence/exclusion.rs`) already stratifies the
expectation by race/class cell, precisely because "two starting-zone quests of different races are never done
together, but not because the server forbids it". But whether a cell can take a quest (`Population::allows`,
`population.rs`) comes from the catalog's race/class masks, widened by what the cell's characters actually completed and
never narrowed. A mask that is too wide (`raceIDs.NONE` on a race-specific quest) lets every cell in. In QuestieDB, 8 of
the 9 quests the two NPCs of that Skyelf area give (252359, 257944) have no race restriction.

**The fix.** Count a cell towards a pair's expectation only when characters of that cell have been seen completing
**each** quest of the pair (the audiences actually observed), on top of the masks. 94493's completers and 1171's share
no cell, so the expectation is 0 and there is no test. This needs no correct masks at all, and it costs nothing that the
recordings could have shown: an exclusion between quests no single race or class ever does both of cannot be seen in
recordings anyway. Apply the same rule wherever masks decide who "could take" a quest without observations backing them
(absence's eligibility, offer-set's audiences): see "Related" below.

**Tests.**

- Two quests completed only by disjoint sets of races, one of them with no race mask: no `exclusiveTo`. This fails today.
- A true choose-one pair completed by the same races, never both: still `exclusiveTo`. This guards today's behaviour.

**What the recordings showed instead (December 3): not a mask problem, nothing changed here.**

- 94493 is not a Skyelf quest. It was accepted and turned in by characters of every race (1-8, 95, 96: 369 characters
  completed it), so `raceIDs.NONE` is right. The undead and tauren completers of 94493 and of 1171 share race/class
  cells.
- The exclusion test already counts a cell only when its characters completed **each** quest of the pair
  (`PairCounter::pair` skips a cell where either count is 0), with masks widened by completions. The fix above is what
  the code does; the first test above passes today (`races_that_each_did_their_own_quest_are_expected_to_have_nothing_in_common`).
- The pair is a chance "never together": 41 Horde completers of 94493 who reached 1171's level, 7.2 expected to have
  done 1171, none had. The signal tested 2,379,157 pairs and emitted 25; at that many tests, a few such pairs are
  expected by chance, which is why it scores every one of them 0.1. Combine accepted only this one of the 25, and only
  because absence's silence added +1.6 (problem 4). With problem 4 fixed it is at 0.878, below the threshold of 0.9
  (with the silence weight refitted, cooccurrence's own claim now adds a little more than it did).
- In the recordings, no character who had completed 94493 was ever offered 1171 (two sessions offered 1171 at all,
  both to characters without 94493): the pair never met where absence could have seen it.
- So there is no code change for problem 3. "Related" below still holds for the masks in general.

## Problem 4: a signal's silence counted where it could not have seen the relation

**The case.** Cooccurrence itself scored the 94493–1171 exclusion **0.1**. It reached 0.937 because combine added
"absence silent" at +1.6 log-odds.

**Where it comes from.** Combine (`combine/features.rs`) marks a signal silent on an edge when the signal made no claim
for it and **every quest of the edge** is in the signal's coverage. Coverage is per quest: absence covers 94493 and
1171 each on its own (each has blocked moments somewhere). But absence can only see an exclusion between quests that
meet in one observation: a giver's list that lacks one while the other is in the log or completed. These two never meet,
so absence could not have said anything, and its silence is no evidence.

**The fix** (done). Coverage per signal and pair, not per quest: a signal is silent on an exclusive pair or a breadcrumb
only when it could have claimed that pair. A signal that can say which pairs it could claim lists them
(`coveredPairs` in its candidates file, `Signal::lists_covered_pairs`); without the list, any two covered quests count,
as before. absence lists the pairs of covered quests it ties strongly (`classify::strongly_tied_pairs`: the same name
or an observed hand-off, either way round and through completion bundles, exactly as its scoring ties them). Its
scores make those the only pairs it can claim between: an exclusiveTo between weakly tied quests (a shared giver or
list) scores at most 0.03, below its minimum of 0.05, one between unrelated quests at most 0.1, and a breadcrumb takes
an observed lead-in; on the archive of December 1 every two-sided candidate it emitted (210 exclusiveTo, 231
breadcrumbs) was strongly tied. That is narrower than "met in one gated observation", which would have meant shipping
tens of millions of pairs. A first version listed every related pair, weak ties included; a reviewer pointed out that
absence can never claim an exclusiveTo there, so its silence on them was as empty as on 94493 and 1171. The weights
are fitted on every run, so "absence silent" is refitted on the pairs it could see. One-sided edges (prerequisites,
chains) keep per-quest coverage.

**Result on the archive of December 1** (absence and combine re-run): 94493's exclusiveTo 1171 is gone (0.937 → 0.878),
conflicts with the authored data 4 → 3. absence's candidates are unchanged; it lists 7,869 covered pairs. The refitted
weights: "absence silent" 1.58 → 1.48 for exclusive pairs, 0.36 → 1.14 for breadcrumbs (it now only counts where absence
could claim a breadcrumb). Every other change is on a Classic quest with inherited data, an edge between 0.80 and 0.90
crossing the threshold of 0.9 one way or the other with the refit: 25 relations no longer written, 33 newly written
(exclusive groups such as Desperate Prayer's and More Components of Importance's, and 11 breadcrumbs with their implied
chains). Held-out metrics: inherited exclusiveTo precision 0.683 → 0.692 and recall 0.781 → 0.799, authored exclusiveTo
FP 23 → 22; inherited breadcrumbForQuestId TP 87 → 88, but breadcrumbs FP 7 → 8 and nextQuestInChain TP 1196 → 1194
(chains implied by two breadcrumbs that fell just below the threshold): two rows slightly worse.

**Tests.** The first failed before the fix:

- An `exclusiveTo` claim from cooccurrence on two quests absence never relates: absence is not marked silent; on a pair
  it relates, its silence still counts; a signal without a list covers any two of its quests; prerequisites stay per
  quest (`counts_silence_on_a_pair_only_where_the_signal_could_have_claimed_that_pair`).
- absence lists two same-name quests as a covered pair, not a quest only listed next to them, nor one from another
  giver (`covers_only_the_pairs_of_covered_quests_it_ties_strongly`); a breadcrumb keyed from the higher id matches its
  pair; the pairs are the same read one character or one segment at a time.
- combine refuses an absence file without its covered pairs, as for cooccurrence's copies.

## How to check the fixes

- **Fast loop:** re-run the signals and combine on an existing episode store, without ingest: about 15 minutes on the
  archive of December 1, e.g. into a copy of `trace-night-2026-11-30/relations` with `relations signal:<name>`
  and `relations combine`. `scripts/relations-compare.sh` against the run of 2026-12-02 lists every changed value.
- **Expected:** conflicts 36 → 2 (96322 twice). 98362 and 98397 change from AND to OR, 94490's single becomes
  undecided, and 94493's exclusion with 1171 is gone. Every other changed relation must be explained by one of the
  four problems; review each one, especially among the quests without authored data.
- **Held-out metrics** (review section 4) must not get worse.
- **Spot checks:** replay a few sessions from the episode store for the changed relations, as was done for 96322 (find
  the episode by its key in `episodes.jsonl`, then follow the completed set, quest events and the giver's lists around
  the moment).

## Order of work

1. The `Copies` index, `family_of` as copy groups, and status modulo copies. This removes 32 of the 36 conflicts, all of them false,
   and the impossible AND groups. Mostly a reclassification, so low risk.
2. Observed audiences in the exclusion test (problem 3) and coverage per pair for silence (problem 4). Small, local
   changes; they remove wrong exclusions, and the silence weight is refitted.
3. Ties in cooccurrence and combine's undecided outcome. This changes accepted relations, so it needs the margin
   calibrated and the diff reviewed.

## Related: the catalog's race and class masks

Problem 3 is one place where wrong masks become wrong relations; the masks themselves are the wider issue. QuestieDB's
race data is incomplete (8 of 9 quests in that Skyelf area have no restriction), which also shows those quests to every
race in game. And the catalog takes `requiredRaces` and `requiredClasses` from every QuestieDB layer, trace modules included
(`catalog/build.rs`). Trace-derived masks then gate who counts as able to take a quest in absence, offer-set and
cooccurrence: the pipeline partly builds on its own kind of output, like the relation fields `scripts/relations.sh`
already warns about. The run of 2026-12-02 used QuestieDB `3d6ad7a`, with 371 trace-derived `requiredRaces` (since
removed from master). Measure it first: signals and combine with and without trace race/class fields in the catalog,
then compare.
