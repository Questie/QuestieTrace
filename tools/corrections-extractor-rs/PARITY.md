# Catching up with the TypeScript extractor

The Rust extractor replaces `tools/corrections-extractor` (TypeScript), which is deprecated. It
was ported from it, and writes the same output files as the TypeScript tool does at the parity
point below, byte for byte, generation timestamps aside. Changes made to the TypeScript tool
after that point are still to be ported. This file is the procedure for that, "bring the Rust
extractor up to parity with the TypeScript one": port every TypeScript change since the parity
point, then prove the outputs are identical.

Once the last of them is ported, the rules change in the Rust extractor, the TypeScript tool is
no longer what it is compared with, and this file has done its work.

## Parity point

Master `7f427da` (2026-12-05). The next catch-up starts after this commit.

At this point the two also agree on the whole archive. The TypeScript tool's output of
2026-12-05, from 667,271 submissions and 3,552,010 sessions, is in QuestieDB as pull request
#316 (`3c17bb0`): the five correction modules, `xpDB-traces.lua` and the 36 lookup files. The
Rust extractor reads the same submissions from the packs and writes all 42 byte for byte,
timestamps aside. `killCredit-review.json` and `meta.json` are not pushed there; they are
compared on the sample.

## 1. Scope the catch-up

List the TypeScript commits since the parity point, then classify each by what it touches:

```sh
git fetch origin
git log --reverse --format='%h %cs %s' <parity point>..origin/master -- tools/corrections-extractor
git show --stat --format= <sha> -- tools/corrections-extractor
```

- **Port** everything that can change the output:
  - observers (`src/extract/observers/`) and merges (`src/extract/merge/`);
  - record emitters (`src/extract/emit/`), lookups (`src/extract/lookups.ts`,
    `observe-lookups.ts`) and finalize (`src/extract/index.ts`);
  - session filtering (`src/extract/observe.ts`);
  - the run's own messages (`src/cli.ts`);
  - the tests of all of the above.
- **Skip** TypeScript-only infrastructure; the Rust extractor has its own, built differently:
  - the observation store (`src/store/`): Parquet/DuckDB, the observer-version hash, store
    backups, and the unit-token column of ADR 0005 (until audits are decided, PLAN.md
    decision 2). Rust's is `crates/corrections/src/store.rs`;
  - the bucket source (rclone, batches, prefetch) and offline mode. Rust's are
    `trace_pack::remote` and `--offline`;
  - timing logs;
  - nothing else of the layout: Rust has the same split, a field's observer and value type in
    `crates/corrections-observe/src/observers/` and its merge in `crates/corrections/src/merge/`.
- **Watch for addon schema changes** (`chore: bump schema version`) whose new streams the
  TypeScript side starts reading. `trace-data` decodes everything generically, but each new read
  needs its Rust counterpart.

The report at the end lists both groups, the ported and the skipped commits.

## 2. Bring master in

- Work on the Rust conversion branch: `feat/relations-rs` (PR #137) until it is merged, then a new
  branch from master.
- The owner works in this checkout. Ask before rebasing or merging, and never push or force-push
  without being asked.
- Rebase in a scratch worktree, check the trees, and only then move the branch.
  `--rebase-merges` keeps the branch's merge commits. Commits master already holds (squash-merged
  PRs) are skipped as "previously applied".

```sh
git worktree add --detach <scratch>/rebase-try HEAD
git -C <scratch>/rebase-try rebase --rebase-merges origin/master
new=$(git -C <scratch>/rebase-try rev-parse HEAD)
# Both diffs must be empty. <own paths> are the paths only the branch changes
# (tools/corrections-extractor-rs, PLAN.md, RELATIONS.md on PR #137).
git diff --stat origin/master "$new" -- . ':!tools/corrections-extractor-rs' ':!PLAN.md' ':!RELATIONS.md'
git diff --stat HEAD "$new" -- tools/corrections-extractor-rs PLAN.md RELATIONS.md
git reset --keep "$new"      # refuses if it would lose local changes
git worktree remove <scratch>/rebase-try
```

## 3. Build the TypeScript output to compare with

The Rust output is compared with master's TypeScript output on a sample. Build that from
`origin/master`, not from `HEAD`. Start it first: on the 1% sample (6,697 submissions, Dec 2026) it runs about 10 min and
peaks at about 18 GB, so run it in the background, on its own, and port in the meantime.

The archive is kept in packs (`/mnt/wsl/data/trace-packs`), which the TypeScript extractor cannot
read. Unpack the sample into files first: a pack gives each submission back byte for byte, `tp`
rounded as the pack rounded it, so both extractors read the same submissions. Then run both on
all of the unpacked sample (`EXTRACT_SAMPLE=100`, `--sample 100`).

```sh
sample=/mnt/wsl/data/trace-samples/sample-1
target/release/trace-pack unpack --trace-data /mnt/wsl/data/trace-packs --out "$sample" --sample 1
ts=<scratch>/ts-master
mkdir -p "$ts"
git archive origin/master tools/corrections-extractor | tar -x -C "$ts"
ln -s "$PWD/tools/corrections-extractor/node_modules" "$ts/tools/corrections-extractor/node_modules"
git rev-parse origin/master >"$ts/COMMIT"
(cd "$ts/tools/corrections-extractor" &&
  TRACE_DATA_DIR="$sample" EXTRACT_SAMPLE=100 TRACE_STORE_DIR=<scratch>/ts-store \
    NODE_OPTIONS=--max-old-space-size=18432 EXTRACT_WORKERS=12 npm run -s extract)
# The output lands in $ts/tools/corrections-extractor/output/sample-100/
```

- **Always set `TRACE_STORE_DIR` to a scratch folder.** Its default, `../trace-session-store`
  next to the checkout, is the real store.
- **Node's default heap (4 GB) runs out** on the 1% sample: `NODE_OPTIONS` raises it, and 12
  workers keep the run within the machine's memory.
- If master changed `package-lock.json`, run `npm ci` in `tools/corrections-extractor` first.
- **The unpacked sample is fixed** once written (`unpack` never replaces or removes a file), while
  the packs keep growing. Unpack into a new folder to refresh it, and build the TypeScript output
  again with it: a run into the same folder only adds the submissions that are new to the sample.

## 4. Port

Port in master's order, one Rust commit per TypeScript commit:

- Subject: `<type>(corrections-extractor-rs): <the TypeScript subject>`.
- Body: "Ports `<sha>`.", then what changes in the output.
- Give no reason the TypeScript commit or README does not give.

Read `DESIGN.md` ("Behaviour kept from the TypeScript tool") first. These
TypeScript idioms keep coming back:

| TypeScript | Rust |
|---|---|
| `obs.provenance.sessionKey ?? obs.provenance.session` | `obs.session` (`SessionId`, one per folded session key); merge tests set it themselves |
| `Number(text)`, `String(n)` | `js::number`, `js::format_number` |
| `Number.isInteger(v) && v > 0` | `v.fract() == 0.0 && v > 0.0` |
| `if (!id) continue` | skip id 0 (ids are `i64` by then) |
| `Map`/`Set` iteration that reaches the output | `IndexMap`/`IndexSet` in the same insertion order |
| ids filtered, then `.sort((a, b) => a - b)` | a `BTreeMap`/`BTreeSet` or a sort |
| `Set<number>` of quest ids | `HashSet<u64>` of `f64::to_bits` (ids are never NaN or -0) |
| a threshold like `size >= strongest * 0.005` | the same `f64` expression: IEEE gives the same result |
| `session.buildInfo?.["4"]` | `session.field("buildInfo")?.get("4")` (`get` takes JS keys) |
| a merge returning `undefined`, then `onlyDefinedFacts` | a merge returning `Option`, then `only_defined` |
| an id table (world drops, spawn-anywhere NPCs) | copy it under `#[rustfmt::skip]` (keeps the group comments), then diff its ids against the TypeScript file with `grep -oE` |

- **Where code goes.** A field's observer and value type are one module under
  `crates/corrections-observe/src/observers/<entity>/`; its merge is the module of the same name
  under `crates/corrections/src/merge/<entity>/`, as in TypeScript's `observers/` and `merge/`. A
  merge helper shared by several fields gets its own module: `merge/quest/givers.rs` holds
  TypeScript's `merge/quest/relations.ts`.
- **Which side a change is on matters.** Nothing in `corrections` can change what is observed:
  the compiler holds that line, because `corrections-observe` does not depend on it. Put code
  that only a merge uses in `corrections`, or it sits on the observing side for no reason. A
  helper both sides use stays in `corrections-observe`, public. A change to `corrections-observe`
  or `trace-data` gives the observation store another version, and the next run observes every
  submission again; a change to `corrections` does not.
- **Files a new field touches.** A new staged field also touches `observe.rs` (`StagedSession`,
  `StagedLookups`), `accumulator.rs`, `memory.rs` (`--stats`) and `finalize.rs`.
- **Tests.** Port each commit's `.test.ts` changes and keep their expectations, rewritten
  fixtures included. In this run, many finishedBy tests moved from `QUEST_TURNED_IN` to
  `QUEST_COMPLETE`.
- **Mutation check.** Check that each new test fails without the change. Revert only the code
  line: `git stash` removes the test along with it.
- **Privacy** (CLAUDE.md). An observer that reads units, tooltips or free text filters them
  exactly as the TypeScript one does. Player names, guilds, realms and player GUIDs never reach
  an output.

## 5. Gate

- **After each commit:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo
  test -p corrections`. Run the whole workspace before finishing.
- **Output:** `TRACE_DATA_DIR="$sample" scripts/parity.sh 100
  <ts>/tools/corrections-extractor/output/sample-100`. It runs the Rust extractor (about 45 s,
  6 GB on the 1% sample) and diffs every file. The job is done when it prints "Identical".
- **While commits remain unported:** tie each remaining difference to one of them. To see which
  fields differ, run the diff through
  `grep '^[<>]' | sed -E 's/[0-9.]+/N/g' | sort | uniq -c | sort -rn`.
- **A difference left once everything is ported** is a bug in the port. Otherwise it is a
  TypeScript behaviour Rust cannot reproduce; that gets a line under "Known differences" in
  `DESIGN.md`, with the reason.

## 6. Splitting the work

- **Groups.** Group the commits by area: quest givers, NPCs and objects, lookups/items/the rest.
- **Subagents.** Independent groups can go to subagents in worktrees. Each brief carries:
  - its commit list;
  - the other groups' commits, whose differences are not its to fix;
  - the path of the TypeScript output;
  - this file.
- **Integration.** The shared files (`observe.rs`, `finalize.rs`, `accumulator.rs`, `memory.rs`)
  conflict only lightly. Cherry-pick each group in order and gate again.
- **Memory.** This machine has memory errors and 31 GB (RELATIONS.md). Run one TypeScript run at
  a time, never a full-archive run next to anything else, and at most a couple of Rust 5% runs at
  once.

## 7. Finish

- Update the parity point above, and "Where we start" in `PLAN.md`.
- Have a fresh reviewer subagent compare the ported commits with the TypeScript diffs, for edge
  cases the sample does not exercise.
- Report:
  - the ported commits;
  - the skipped commits, and why;
  - the gate result;
  - Rust and TypeScript times on the sample (this run, the 1% sample: 52 s and 5.7 GB against
    10 min 59 s and 17.7 GB).
- Do not push.
