---@param env table<string, any>
---@return QuestieTraceCore, table
local function LoadQuestLogTracker(env)
  setmetatable(env, { __index = _G })
  env._G = env
  env.QuestieTraceCore = {}
  env.pendingSamples = {}
  env.C_Timer = {
    After = function(delay, callback)
      if delay == 0 then env.pendingSamples[#env.pendingSamples + 1] = callback end
    end,
  }
  env.GetTime = function() return 0 end
  env.GetTimePreciseSec = function() return 0 end

  local chunkGlobals = assert(loadfile("Modules/globals.lua"))
  setfenv(chunkGlobals, env)
  chunkGlobals()

  local Core = env.QuestieTraceCore
  Core.SanitizeText = function(s) return s end

  -- Minimal C_QuestLog mock: quest-log rows are supplied per-test via
  -- env.questLogRows, a plain array of { title, isHeader, questID } indexed
  -- like the real quest log. Each raw API below is probed independently by
  -- the tracker, mirroring how the real client exposes them.
  env.C_QuestLog = {
    GetInfo = function(questLogIndex)
      local row = env.questLogRows[questLogIndex]
      if not row then return nil end
      return {
        title = row.title,
        isHeader = row.isHeader or false,
        questID = row.questID,
        headerSortKey = row.headerSortKey,
      }
    end,
    GetLogIndexForQuestID = function(questID)
      for index, row in ipairs(env.questLogRows) do
        if row.questID == questID then return index end
      end
      return nil
    end,
  }

  ---@type table[]
  local trackers = {}
  local realRegisterTracker = Core.RegisterTracker
  Core.RegisterTracker = function(tracker)
    trackers[#trackers + 1] = tracker
    return realRegisterTracker(tracker)
  end

  local chunk = assert(loadfile("Modules/Trackers/QuestLog.lua"))
  setfenv(chunk, env)
  chunk()

  return Core, trackers[1]
end

---@return table
local function NewCapture()
  return {
    active = true,
    token = 1,
    startedAt = 0,
    startedAtPrecise = 0,
    session = { functions = {} },
  }
end

---Init the tracker, then run the initial sample it defers to the next frame.
---@param tracker table
---@param capture table
local function InitAndSample(tracker, capture, env)
  tracker.Init(capture)
  for _, callback in ipairs(env.pendingSamples) do callback() end
  env.pendingSamples = {}
end

--- Mock issecurevariable: the functions in `addonFunctions` were defined by another addon.
---@param env table<string, any>
---@param addonFunctions table<string, boolean>
local function MockSecureVariables(env, addonFunctions)
  env.issecurevariable = function(tbl, name)
    assert(tbl == env or tbl == env.C_QuestLog or tbl == env.C_Reputation, "only the client's tables are looked up")
    if addonFunctions[name] then return false, "OtherAddon" end
    return true, nil
  end
end

describe("QuestLog tracker", function()
  ---@type table<string, any>
  local env
  ---@type table
  local tracker

  before_each(function()
    env = { questLogRows = {} }
    tracker = select(2, LoadQuestLogTracker(env))
  end)

  it("should record the preceding header title as QuestLogZone for each quest under it", function()
    env.questLogRows = {
      { title = "Westfall", isHeader = true },
      { title = "A Quest", questID = 100 },
      { title = "Another Quest", questID = 101 },
      { title = "Loch Modan", isHeader = true },
      { title = "Third Quest", questID = 200 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local zone = capture.session.functions["QuestLogZone"]
    assert.are.equal("Westfall", zone[100][1].v)
    assert.are.equal("Westfall", zone[101][1].v)
    assert.are.equal("Loch Modan", zone[200][1].v)
  end)

  it("should record the header sort key as QuestLogZoneKey for each quest under it", function()
    env.questLogRows = {
      { title = "Ashenvale", isHeader = true, headerSortKey = 0x40000000 + 16169 },
      { title = "A Quest", questID = 100 },
      { title = "Cooking", isHeader = true, headerSortKey = 0x20000000 + 304 },
      { title = "Third Quest", questID = 200 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local key = capture.session.functions["QuestLogZoneKey"]
    assert.are.equal(0x40000000 + 16169, key[100][1].v)
    assert.are.equal(0x20000000 + 304, key[200][1].v)
  end)

  it("should not record QuestLogZoneKey when the headers have no sort key", function()
    env.questLogRows = {
      { title = "Westfall", isHeader = true },
      { title = "A Quest", questID = 100 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    assert.is_nil(capture.session.functions["QuestLogZoneKey"])
  end)

  it("should not include header rows themselves in the QuestLog quest-ID stream", function()
    env.questLogRows = {
      { title = "Westfall", isHeader = true },
      { title = "A Quest", questID = 100 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local questLogStream = capture.session.functions["QuestLog"]
    assert.are.same({ 100 }, questLogStream[1].v)
  end)

  it("should not append a duplicate QuestLogZone entry when the header hasn't changed between samples", function()
    env.questLogRows = {
      { title = "Westfall", isHeader = true },
      { title = "A Quest", questID = 100 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)
    tracker.OnEvent(capture, "QUEST_LOG_UPDATE")

    local zone = capture.session.functions["QuestLogZone"]
    assert.are.equal(1, #zone[100])
  end)

  it("should record C_QuestLog.GetInfo as its own raw stream keyed by questID", function()
    env.questLogRows = {
      { title = "A Quest", questID = 100 },
    }

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local infoStream = capture.session.functions["C_QuestLog.GetInfo"]
    assert.is_not_nil(infoStream[100], "C_QuestLog.GetInfo stream should exist for quest 100")
    assert.are.equal("A Quest", infoStream[100][1].v.title)
  end)

  it("should record C_QuestLog.IsComplete and C_QuestLog.IsFailed as independent raw streams", function()
    env.questLogRows = {
      { title = "Failed Quest", questID = 100 },
    }
    env.C_QuestLog.IsComplete = function(questID) return questID == 100 and false end
    env.C_QuestLog.IsFailed = function(questID) return questID == 100 and true end

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local isCompleteStream = capture.session.functions["C_QuestLog.IsComplete"]
    local isFailedStream = capture.session.functions["C_QuestLog.IsFailed"]
    assert.is_false(isCompleteStream[100][1].v)
    assert.is_true(isFailedStream[100][1].v)
  end)

  it("should record C_QuestLog.GetQuestTagInfo as its own raw stream", function()
    env.questLogRows = {
      { title = "Group Quest", questID = 100 },
    }
    env.C_QuestLog.GetQuestTagInfo = function(questID)
      if questID ~= 100 then return nil end
      return { tagName = "Group" }
    end

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local tagStream = capture.session.functions["C_QuestLog.GetQuestTagInfo"]
    assert.are.equal("Group", tagStream[100][1].v.tagName)
  end)

  it("should not probe quest-specific APIs for header rows", function()
    env.questLogRows = {
      { title = "Zone Header", isHeader = true, questID = 0 },
    }
    env.C_QuestLog.IsComplete = function() error("should not be called for header rows") end
    env.C_QuestLog.IsFailed = function() error("should not be called for header rows") end

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    -- Headers should not appear in the QuestLog stream (only valid quests with questID > 0)
    local questLogStream = capture.session.functions["QuestLog"]
    assert.are.same({}, questLogStream[1].v, "QuestLog array should be empty since header has questID = 0")
    assert.is_nil(capture.session.functions["C_QuestLog.IsComplete"])
  end)

  it("should record the legacy GetQuestLogTitle global as a raw tuple only when it exists", function()
    env.questLogRows = {
      { title = "Legacy Quest", questID = 100 },
    }
    env.GetQuestLogTitle = function(questLogIndex)
      local row = env.questLogRows[questLogIndex]
      if not row then return nil end
      return row.title, 3, nil, false, false, nil, 1, row.questID
    end
    MockSecureVariables(env, {})

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local titleStream = capture.session.functions["GetQuestLogTitle"]
    assert.is_not_nil(titleStream[100], "legacy GetQuestLogTitle stream should exist for quest 100")
    local titleTuple = titleStream[100][1].v
    assert.are.equal("Legacy Quest", titleTuple[1])
    assert.are.equal(100, titleTuple[8])
  end)

  it("should not record quest log globals that another addon brought back", function()
    env.questLogRows = { { title = "Quest", questID = 100 } }
    env.GetQuestLogTitle = function() return "Quest" end
    env.GetQuestLogIndexByID = function() return 1 end
    MockSecureVariables(env, { GetQuestLogTitle = true, GetQuestLogIndexByID = true })

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local functions = capture.session.functions
    assert.is_nil(functions["GetQuestLogTitle"])
    assert.is_nil(functions["GetQuestLogIndexByID"])
    assert.are.equal("Quest", functions["C_QuestLog.GetInfo"][100][1].v.title)
    assert.are.equal(1, functions["C_QuestLog.GetLogIndexForQuestID"][100][1].v)
  end)

  it("should decide for each quest log global on its own", function()
    env.questLogRows = { { title = "Quest", questID = 100 } }
    env.GetQuestLogTitle = function() return "Quest" end
    env.GetQuestLogIndexByID = function() return 1 end

    MockSecureVariables(env, { GetQuestLogTitle = true })
    local capture = NewCapture()
    InitAndSample(tracker, capture, env)
    assert.is_nil(capture.session.functions["GetQuestLogTitle"])
    assert.are.equal(1, capture.session.functions["GetQuestLogIndexByID"][100][1].v)

    MockSecureVariables(env, { GetQuestLogIndexByID = true })
    capture = NewCapture()
    InitAndSample(tracker, capture, env)
    assert.are.equal("Quest", capture.session.functions["GetQuestLogTitle"][100][1].v[1])
    assert.is_nil(capture.session.functions["GetQuestLogIndexByID"])
  end)

  it("should keep recording quest log globals where the client has no replacement, even if another addon wrapped them", function()
    -- Classic Era, TBC and Mists have neither C_QuestLog.GetInfo nor C_QuestLog.GetLogIndexForQuestID.
    env.C_QuestLog = { IsOnQuest = function() return true end }
    env.GetQuestLogTitle = function(index)
      if index == 1 then return "Quest", 3, nil, false, false, nil, 1, 100 end
    end
    env.GetQuestLogIndexByID = function(questID) if questID == 100 then return 1 end end
    MockSecureVariables(env, { GetQuestLogTitle = true, GetQuestLogIndexByID = true })

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    assert.are.equal("Quest", capture.session.functions["GetQuestLogTitle"][100][1].v[1])
    assert.are.equal(1, capture.session.functions["GetQuestLogIndexByID"][100][1].v)
  end)

  --- A client with its own old quest log globals, on which another addon added the newer functions.
  local function OldClientWithAddonShims()
    env.questLogRows = { { title = "Shim Quest", questID = 999 } }
    env.GetQuestLogTitle = function(index)
      if index == 1 then return "Quest", 3, nil, false, false, nil, 1, 100 end
    end
    env.GetQuestLogIndexByID = function(questID) if questID == 100 then return 1 end end
    MockSecureVariables(env, { GetInfo = true, GetLogIndexForQuestID = true })
  end

  it("should not record the newer quest log functions another addon added to a client with the old globals", function()
    OldClientWithAddonShims()

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local functions = capture.session.functions
    assert.is_nil(functions["C_QuestLog.GetInfo"])
    assert.is_nil(functions["C_QuestLog.GetLogIndexForQuestID"])
    assert.are.equal("Quest", functions["GetQuestLogTitle"][100][1].v[1])
    assert.are.equal(1, functions["GetQuestLogIndexByID"][100][1].v)
  end)

  it("should read the quest list from the client's own function, not from an addon's", function()
    OldClientWithAddonShims()

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    assert.are.same({ 100 }, capture.session.functions["QuestLog"][1].v)
  end)

  it("should record every quest log function where none can be told to be the client's own", function()
    env.questLogRows = { { title = "Quest", questID = 100 } }
    env.GetQuestLogTitle = function(index)
      if index == 1 then return "Wrapped", 3, nil, false, false, nil, 1, 100 end
    end
    env.GetQuestLogIndexByID = function(questID) if questID == 100 then return 1 end end
    MockSecureVariables(env, { GetInfo = true, GetLogIndexForQuestID = true, GetQuestLogTitle = true, GetQuestLogIndexByID = true })

    local capture = NewCapture()
    InitAndSample(tracker, capture, env)

    local functions = capture.session.functions
    assert.are.equal("Quest", functions["C_QuestLog.GetInfo"][100][1].v.title)
    assert.are.equal("Wrapped", functions["GetQuestLogTitle"][100][1].v[1])
    assert.are.equal(1, functions["C_QuestLog.GetLogIndexForQuestID"][100][1].v)
    assert.are.equal(1, functions["GetQuestLogIndexByID"][100][1].v)
  end)
end)
