// Backtests requiredRaces / requiredClasses (merge/quest/characterRequirements.ts) against Questie's
// Classic quest data. Uses the observations of a store written by a run (its views.sql) and the
// Classic quests Forever players also do, whose masks Classic knows.
//
//   npm run backtest:requirements -- <store dir> [classicQuestDB.lua]
//
// Reads the Classic quest data with lua5.1. Prints, overall and by how many distinct contributors saw
// a quest, how many quests hide a race/class combination Classic allows (characters cannot see a
// quest they can take), how many allow one it excludes, and how many class quests get exactly
// Classic's classes. Profession quests (Classic requiredSkill) are left out: Forever ties them to the
// classes that can wear what they make, which Classic does not.

import { DuckDBInstance } from "@duckdb/node-api";
import { execFileSync } from "child_process";
import { readFileSync } from "fs";
import { dirname, resolve } from "path";
import { fileURLToPath } from "url";
import { MAX_IDS } from "./extract";
import { mergeCharacterRequirements, type CharacterCounts, type CharacterRequirements } from "./extract/merge/quest/characterRequirements";
import { scoreRequirements, type RequirementTruth } from "./backtest/requirements";

const toolDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const storeDir = resolve(process.argv[2] ?? resolve(toolDir, "../../../trace-session-store"));
const classicQuestDb = resolve(process.argv[3] ?? resolve(toolDir, "../classic-data/classicQuestDB.lua"));

async function readStore(): Promise<{ sightings: Map<number, CharacterCounts>; contributors: Map<number, number>; played: Array<[number, number]> }> {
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
  const played = new Set<string>();
  for (const counts of byEntity(await rows("characterLevels")).values()) for (const [key, count] of counts) if (count > 0) played.add(key);
  return {
    sightings: byEntity(await rows("questCharacters")),
    // Per quest, not per race/class pair: a contributor with characters of several pairs counts once.
    contributors: new Map(
      (
        await connection.runAndReadAll(
          "SELECT entity, count(DISTINCT coalesce(contributor, 'session:' || session_key)) AS n FROM observations WHERE field = 'questCharacters' GROUP BY entity",
        )
      )
        .getRowObjectsJS()
        .map((row) => [Number(row.entity), Number(row.n)]),
    ),
    played: [...played].map((key) => key.split(":").map(Number) as [number, number]),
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

const { sightings, contributors, played } = await readStore();
const truth = readClassicTruth();
const classicQuests = [...sightings].filter(([questId]) => questId <= MAX_IDS.quest && truth.has(questId));
const playedClasses = new Set(played.map(([, classId]) => classId));
const classQuests = classicQuests.filter(([questId]) => truth.get(questId)!.classes !== 0).length;
console.log(`${classicQuests.length} Classic quests with sightings (profession quests left out), ${classQuests} of them class quests`);
console.log("contributors | decided | hiding: quests byRace byClass | too wide | class quests restricted exactly | hiding examples");

for (const [label, min, max] of [
  ["all", 1, Infinity],
  ["1-9", 1, 9],
  ["10-19", 10, 19],
  ["20-49", 20, 49],
  ["50-99", 50, 99],
  ["100+", 100, Infinity],
] as const) {
  const quests = classicQuests.filter(([questId]) => (contributors.get(questId) ?? 0) >= min && (contributors.get(questId) ?? 0) <= max);
  const results = new Map<number, CharacterRequirements>(quests.map(([questId, counts]) => [questId, mergeCharacterRequirements(counts, playedClasses)]));
  const score = scoreRequirements(results, truth, played);
  console.log(
    `${label} | ${score.decided} | ${score.hiding} ${score.hidingByRace} ${score.hidingByClass} | ${score.tooWide} | ${score.classRestricted} | ${score.hidingIds.slice(0, 10).join(" ")}`,
  );
}
