// Backtests requiredRaces / requiredClasses against Questie's Classic quest data, for a grid of
// thresholds (merge/quest/characterRequirements.ts). Uses the observations of a store written by a
// run (its views.sql) and the Classic quests Forever players also do, whose masks Classic knows.
//
//   npm run backtest:requirements -- <store dir> [classicQuestDB.lua]
//
// Reads the Classic quest data with lua5.1. Prints, per rule and threshold combination, how many quests got a
// decision and how many of them excluded a race or class Classic allows (wrong exclusions hide a
// quest from characters who can take it), next to the restrictions they missed. Characters are
// counted as distinct contributors, as the merge does. Profession quests (Classic requiredSkill) are
// left out: Forever ties them to the classes that can wear what they make, which Classic does not.

import { DuckDBInstance } from "@duckdb/node-api";
import { execFileSync } from "child_process";
import { readFileSync } from "fs";
import { dirname, resolve } from "path";
import { fileURLToPath } from "url";
import { MAX_IDS } from "./extract";
import {
  CharacterPopulation,
  DEFAULT_THRESHOLDS,
  mergeCharacterRequirements,
  type CharacterCounts,
  type CharacterRequirements,
  type RequirementRule,
  type RequirementThresholds,
} from "./extract/merge/quest/characterRequirements";
import { scoreRequirements, type RequirementTruth } from "./backtest/requirements";

const toolDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const storeDir = resolve(process.argv[2] ?? resolve(toolDir, "../../../trace-session-store"));
const classicQuestDb = resolve(process.argv[3] ?? resolve(toolDir, "../classic-data/classicQuestDB.lua"));

const GRID = {
  minSightings: [10, 20, 50, 100],
  expectedMin: [3, 5, 8, 12, 20],
  levelBand: [3, 5, 10],
};

async function readStore(): Promise<{ sightings: Map<number, CharacterCounts>; population: CharacterPopulation; questLevels: Map<number, number> }> {
  const connection = await (await DuckDBInstance.create(":memory:")).connect();
  process.chdir(storeDir);
  await connection.run(readFileSync("views.sql", "utf8"));
  const rows = async (field: string) =>
    (
      await connection.runAndReadAll(
        `SELECT entity, value, count(*) AS n, count(DISTINCT coalesce(contributor, 'session:' || session_key)) AS characters FROM observations WHERE field = '${field}' GROUP BY ALL`,
      )
    ).getRowObjectsJS();

  const byEntity = (list: Record<string, unknown>[]) => {
    const map = new Map<number, CharacterCounts>();
    for (const row of list) {
      const [raceId, classId] = JSON.parse(row.value as string) as [number, number];
      const counts = map.get(Number(row.entity)) ?? new Map<string, number>();
      counts.set(`${raceId}:${classId}`, (counts.get(`${raceId}:${classId}`) ?? 0) + Number(row.characters));
      map.set(Number(row.entity), counts);
    }
    return map;
  };
  const questLevels = new Map<number, number>();
  for (const row of await rows("questLevel")) {
    // The level most observations agree on.
    const entity = Number(row.entity);
    const level = Number(JSON.parse(row.value as string));
    const best = questLevels.get(-entity) ?? 0;
    if (Number(row.n) > best) {
      questLevels.set(entity, level);
      questLevels.set(-entity, Number(row.n));
    }
  }
  return {
    sightings: byEntity(await rows("questCharacters")),
    population: new CharacterPopulation(byEntity(await rows("characterLevels"))),
    questLevels,
  };
}

function readClassicTruth(): Map<number, RequirementTruth> {
  const lua = `
    local f = assert(io.open(${JSON.stringify(classicQuestDb)})):read("*a")
    local data = loadstring(f:match("QuestieDB.questData = %[%[(return {.-)%]%]"))()
    for id, q in pairs(data) do
      if not q[18] then io.write(id, ",", tostring(q[6] or 0), ",", tostring(q[7] or 0), "\\n") end
    end`;
  const truth = new Map<number, RequirementTruth>();
  for (const line of execFileSync("lua5.1", ["-e", lua], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }).split("\n")) {
    const [id, races, classes] = line.split(",").map(Number);
    if (Number.isInteger(id)) truth.set(id, { races, classes });
  }
  return truth;
}

const { sightings, population, questLevels } = await readStore();
const truth = readClassicTruth();
const classicQuests = [...sightings].filter(([questId]) => questId <= MAX_IDS.quest && truth.has(questId));
console.log(`${classicQuests.length} Classic quests with sightings (profession quests left out), ${population.levels.size} character levels`);
console.log("rule minSightings expectedMin levelBand | decided | races: ok faction wrong missed | classes: ok wrong missed | wrong exclusions");

function report(rule: RequirementRule, thresholds: RequirementThresholds): void {
  const results = new Map<number, CharacterRequirements>(
    classicQuests.map(([questId, counts]) => [questId, mergeCharacterRequirements(counts, population, questLevels.get(questId), { ...thresholds, rule })]),
  );
  const score = scoreRequirements(results, truth);
  const { races, classes } = score;
  console.log(
    `${rule} ${thresholds.minSightings} ${thresholds.expectedMin} ${thresholds.levelBand} | ${score.decided} | ${races.correct} ${races.factionNarrowed} ${races.wrongExclusion} ${races.missed}` +
      ` | ${classes.correct} ${classes.wrongExclusion} ${classes.missed} | ${score.wrongExclusionIds.slice(0, 8).join(" ")}`,
  );
}

for (const rule of ["expected", "allowedRaces"] as const) {
  for (const minSightings of GRID.minSightings) {
    for (const expectedMin of GRID.expectedMin) {
      for (const levelBand of GRID.levelBand) report(rule, { minSightings, expectedMin, levelBand });
    }
  }
}
// Only minSightings matters for what was seen.
for (const minSightings of [...GRID.minSightings, 200, 500]) report("seen", { ...DEFAULT_THRESHOLDS, minSightings });
