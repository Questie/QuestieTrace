// Backtests requiredRaces / requiredClasses (merge/quest/characterRequirements.ts) against Questie's
// Classic quest data. Uses the observations of a store written by a run (its views.sql) and the
// Classic quests Forever players also do, whose masks Classic knows.
//
//   npm run backtest:requirements -- <store dir> [classicQuestDB.lua] [QuestieDB Forever corrections dir]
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
import { parseForeverRaceFixes, scoreForeverRaceFixes } from "./backtest/forever-fixes";

const toolDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const storeDir = resolve(process.argv[2] ?? resolve(toolDir, "../../../trace-session-store"));
const classicQuestDb = resolve(process.argv[3] ?? resolve(toolDir, "../classic-data/classicQuestDB.lua"));
const foreverCorrectionsDir = resolve(process.argv[4] ?? resolve(toolDir, "../../../QuestieDB/src/corrections/Forever"));

async function readStore(): Promise<{ sightings: Map<number, CharacterCounts>; contributors: Map<number, number>; played: CharacterCounts }> {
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
  // As in extract/index.ts: the most contributors a combination had at any one level.
  const played: CharacterCounts = new Map();
  for (const counts of byEntity(await rows("characterLevels")).values()) for (const [key, count] of counts) played.set(key, Math.max(played.get(key) ?? 0, count));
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
    played,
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
const playedCombinations = [...played.keys()].map((key) => key.split(":").map(Number) as [number, number]);
const classQuests = classicQuests.filter(([questId]) => truth.get(questId)!.classes !== 0).length;
console.log(`${classicQuests.length} Classic quests with sightings (profession quests left out), ${classQuests} of them class quests`);

// The manual race corrections of Forever's quest fixes (the legacy Classic ones too), whose masks name single races.
const fixes = new Map<number, number>();
for (const file of ["foreverQuestFixes.lua", "legacy/classicQuestFixes.lua"]) {
  for (const [questId, mask] of parseForeverRaceFixes(readFileSync(resolve(foreverCorrectionsDir, file), "utf8"))) fixes.set(questId, mask);
}
const fixQuests = [...sightings].filter(([questId]) => fixes.has(questId));
console.log(`${fixQuests.length} quests with sightings and a manual requiredRaces fix`);

const BUCKETS = [
  ["all", 1, Infinity],
  ["1-9", 1, 9],
  ["10-19", 10, 19],
  ["20-49", 20, 49],
  ["50-99", 50, 99],
  ["100+", 100, Infinity],
] as const;
const inBucket = (questId: number, min: number, max: number) => (contributors.get(questId) ?? 0) >= min && (contributors.get(questId) ?? 0) <= max;

// Race quests (and faction-wide counter-examples) checked by hand: quest ID and the expected race mask.
const [HUMAN, ORC, DWARF, NIGHT_ELF, UNDEAD, TAUREN, GNOME, TROLL] = [1, 2, 4, 8, 16, 32, 64, 128];
const [SKYBORNE_ALLIANCE, SKYBORNE_HORDE] = [4294967296, 8589934592];
const ALL_ALLIANCE = HUMAN + DWARF + NIGHT_ELF + GNOME + SKYBORNE_ALLIANCE;
const ALL_HORDE = ORC + UNDEAD + TAUREN + TROLL + SKYBORNE_HORDE;
const VALIDATION: Array<[questId: number, races: number]> = [
  // Learning to Ride
  [97018, DWARF],
  [97074, NIGHT_ELF],
  [97170, HUMAN],
  [97188, GNOME],
  [97194, ORC],
  [97200, TROLL],
  [97203, UNDEAD],
  [97204, TAUREN],
  [97205, SKYBORNE_ALLIANCE + SKYBORNE_HORDE],
  // Stalk With The Earthmother
  [76156, TAUREN],
  [76160, TAUREN],
  [76240, TAUREN],
  // The Great Cat Spirit chains
  [98340, TAUREN + SKYBORNE_HORDE],
  [98341, SKYBORNE_ALLIANCE + SKYBORNE_HORDE],
  [98342, TAUREN],
  [98362, TAUREN + SKYBORNE_HORDE],
  [98393, NIGHT_ELF + SKYBORNE_ALLIANCE],
  [98394, NIGHT_ELF],
  [98396, NIGHT_ELF],
  [98397, NIGHT_ELF + SKYBORNE_ALLIANCE],
  [98405, TAUREN],
  [98731, NIGHT_ELF],
  [98738, SKYBORNE_ALLIANCE + SKYBORNE_HORDE],
  [98739, TAUREN],
  // Faction-wide counter-examples
  [98389, ALL_HORDE],
  [99050, ALL_ALLIANCE],
  [99073, ALL_ALLIANCE],
];

for (const k of [5, 8, 10, 12]) {
  const merge = (counts: CharacterCounts) => mergeCharacterRequirements(counts, played, k);
  console.log(`\n=== ${k} expected sightings to leave a race out ===`);

  console.log("Classic: contributors | decided | hiding: quests byRace byClass | too wide | class quests restricted exactly | hiding examples");
  for (const [label, min, max] of BUCKETS) {
    const quests = classicQuests.filter(([questId]) => inBucket(questId, min, max));
    const results = new Map<number, CharacterRequirements>(quests.map(([questId, counts]) => [questId, merge(counts)]));
    const score = scoreRequirements(results, truth, playedCombinations);
    console.log(
      `${label} | ${score.decided} | ${score.hiding} ${score.hidingByRace} ${score.hidingByClass} | ${score.tooWide} | ${score.classRestricted} | ${score.hidingIds.slice(0, 10).join(" ")}`,
    );
  }

  console.log("Forever fixes: contributors | decided | exact | hiding | too wide | hiding examples");
  for (const [label, min, max] of BUCKETS) {
    const quests = fixQuests.filter(([questId]) => inBucket(questId, min, max));
    const results = new Map<number, CharacterRequirements>(quests.map(([questId, counts]) => [questId, merge(counts)]));
    const score = scoreForeverRaceFixes(results, fixes, playedCombinations);
    console.log(`${label} | ${score.decided} | ${score.exact} | ${score.hiding} | ${score.tooWide} | ${score.hidingIds.slice(0, 10).join(" ")}`);
  }

  const wrong = VALIDATION.filter(([questId, races]) => {
    const counts = sightings.get(questId);
    return !counts || merge(counts).requiredRaces !== races;
  });
  console.log(`Validation quests: ${VALIDATION.length - wrong.length} of ${VALIDATION.length} as expected${wrong.length ? `, wrong: ${wrong.map(([questId]) => questId).join(" ")}` : ""}`);
}
