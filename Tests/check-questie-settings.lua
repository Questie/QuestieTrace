-- Run from QuestieTrace with lua5.1 Tests/check-questie-settings.lua ../Questie
-- Audit a trusted source checkout. Never read a player's SavedVariables.
local root = assert(arg[1], "pass the path to Questie")
local defaults = {}
local loader = {
  CreateModule = function() return defaults end,
  ImportModule = function() return { Current = 1, Tbc = 2 } end,
}
local loadDefaults = assert(loadfile(root .. "/Modules/Options/QuestieOptionsDefaults.lua"))
setfenv(loadDefaults, { QuestieLoader = loader })()
local db = defaults:Load()

-- Every default must round-trip or have an explicit reason for exclusion.
-- Runtime-only data (e.g. char.guid and AceDB profile names) is tested in run.lua.
local excluded = {
  profile = { migrationVersion = true, globalMigrationSteps = true },
  char = {
    complete = true, hiddenDailies = true, journey = true, journeyWindow = true,
    collapsedZones = true, minAllQuestsInZone = true, -- free-form zone keys
  },
  global = {
    journeyHintsSeen = true, unavailableQuestsDeterminedByTalking = true,
    unavailableDailyQuestsByNpc = true, lastKnownDailyReset = true, -- realm keys
  },
}

local tracker
local core = {
  RegisterTracker = function(def) tracker = def end,
  RecordChange = function(capture, _, snapshot) capture.result = snapshot end,
}
local env = {
  QuestieTraceCore = core,
  Questie = { db = db },
  IsAddOnLoaded = function() return true end,
  CreateFrame = function()
    local function noop() end
    return { SetScript = noop, RegisterEvent = noop, UnregisterEvent = noop }
  end,
}
env._G = env
setmetatable(env, { __index = _G })
setfenv(assert(loadfile("Modules/Trackers/QuestieSettings.lua")), env)()
local capture = { active = true }
tracker.Init(capture)
local function Check(path, expected, actual)
  if type(expected) == "table" then
    assert(type(actual) == "table", "review " .. path)
    for k, v in pairs(expected) do Check(path .. "." .. k, v, actual[k]) end
  else
    assert(actual == expected, "review " .. path)
  end
end
for section, fields in pairs(db) do
  local kept, total = 0, 0
  for key, value in pairs(fields) do
    local actual = capture.result[section][key]
    total = total + 1
    if excluded[section][key] then
      assert(actual == nil, "unexpectedly included " .. section .. "." .. key)
    else
      Check(section .. "." .. key, value, actual)
      kept = kept + 1
    end
  end
  print(section, kept, "of", total, "defaults checked, all exclusions verified")
end
