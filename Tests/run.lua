-- Run from the addon root with: lua5.1 Tests/run.lua
-- Real addon code runs in isolated globals; no game or SavedVariables files are used.

---@class TestTimer
---@field at number
---@field callback fun()

---@class TestRuntime
---@field env table<string, any>
---@field core QuestieTraceCore
---@field now number
---@field timers TestTimer[]
---@field frame table<string, any> The main addon event frame (QuestieTrace.lua)
---@field frames table<string, any>[] Every frame the addon created, in creation order

---@param runtime TestRuntime
---@param path string
local function LoadAddonFile(runtime, path)
  local chunk = assert(loadfile(path))
  setfenv(chunk, runtime.env)
  chunk("QuestieTrace", runtime.env.QuestLog)
end

--- Mocks the codec APIs with a lossless round trip: the "CBOR" is a handle to
--- a deep copy of the serialized table, so decoding yields fresh tables.
---@param runtime TestRuntime
local function LoadRoundTripEncoding(runtime)
  local env = runtime.env
  local stored = {}
  local function Copy(value)
    if type(value) ~= "table" then return value end
    local out = {}
    for k, v in pairs(value) do out[k] = Copy(v) end
    return out
  end
  env.C_EncodingUtil = {
    SerializeCBOR = function(value)
      stored[#stored + 1] = Copy(value)
      return "CBOR" .. #stored
    end,
    DeserializeCBOR = function(source) return Copy(stored[tonumber(source:sub(5))]) end,
    CompressString = function(source) return "Z" .. source end,
    DecompressString = function(source) return source:sub(2) end,
  }
  env.Enum = { CompressionMethod = { Deflate = 1 }, CompressionLevel = { Default = 1 } }
  local libDeflate = {
    EncodeForPrint = function(_, source) return "P" .. source end,
    DecodeForPrint = function(_, source) return source:sub(2) end,
  }
  env.LibStub = function(name) return name == "LibDeflate" and libDeflate or nil end
  LoadAddonFile(runtime, "Modules/Export/Encoding.lua")
end


-- WoW creates these controls from Widgets/Dialog.xml and Modules/Consent.xml. Tests exercise
-- the Lua bindings; XML loading and taint still need in-client validation.
local function NewConsentFrame()
  local function SetText(self, text) self.text = text end
  local function SetScript(self, name, callback) self[name] = callback end
  local function FontString(height)
    return {
      stringHeight = height,
      SetText = SetText,
      SetFontObject = function(self, font) self.font = font end,
      GetStringHeight = function(self) return self.stringHeight end,
    }
  end
  local function Button()
    return {
      textWidth = 24,
      Text = FontString(12),
      SetText = SetText,
      SetScript = SetScript,
      SetNormalFontObject = function(self, font) self.normalFont = font end,
      SetHighlightFontObject = function(self, font) self.highlightFont = font end,
      SetDisabledFontObject = function(self, font) self.disabledFont = font end,
      GetTextWidth = function(self) return self.textWidth end,
      GetFontString = function(self) return self.Text end,
      SetSize = function(self, width, height) self.width, self.height = width, height end,
    }
  end
  local function Texture()
    return {
      SetAtlas = function(self, atlas) self.atlas = atlas end,
      Show = function(self) self.shown = true end,
      Hide = function(self) self.shown = false end,
    }
  end
  return {
    shown = false,
    Background = Texture(),
    Border = Texture(),
    Text = FontString(100),
    AcceptButton = Button(),
    DeclineButton = Button(),
    SetBackdrop = function(self, backdrop) self.backdrop = backdrop end,
    SetWidth = function(self, width) self.width = width end,
    SetHeight = function(self, height) self.height = height end,
    GetWidth = function(self) return self.width end,
    GetHeight = function(self) return self.height end,
    GetEffectiveScale = function() return 1 end,
    ClearAllPoints = function() end,
    SetPoint = function(self, ...) self.point = { ... } end,
    Hide = function(self) self.shown = false end,
    Show = function(self)
      self.shown = true
      self.OnShow(self)
    end,
  }
end

---@param trackerFiles string[]
---@return TestRuntime
local function NewRuntime(trackerFiles)
  ---@type TestRuntime
  local runtime = { env = {}, core = {}, now = 0, timers = {}, frame = {} }
  local env = runtime.env
  setmetatable(env, { __index = _G })
  env._G = env
  env.QuestLog = {}
  env.SlashCmdList = {}
  env.QuestieTrace = { schemaVersion = 24, settings = { dataCollectionConsent = true } }
  env.QuestieTraceCharacter = { sessions = {} }
  runtime.printedMessages = {}
  env.print = function(...)
    local parts = { ... }
    for i, v in ipairs(parts) do parts[i] = tostring(v) end
    runtime.printedMessages[#runtime.printedMessages + 1] = table.concat(parts, " ")
  end
  env.GetLocale = function() return "enUS" end
  env.GetTime = function() return runtime.now end
  env.GetTimePreciseSec = env.GetTime
  env.date = function() return "2024-01-01_12-00-00" end
  env.C_Timer = {
    ---@param delay number
    ---@param callback fun()
    After = function(delay, callback)
      runtime.timers[#runtime.timers + 1] = { at = runtime.now + delay, callback = callback }
    end,
  }
  -- Each CreateFrame call gets its own frame, so trackers' private event frames
  -- (Position movement, ItemCount bags, Display CVars) can be driven separately.
  runtime.frames = {}
  env.CreateFrame = function()
    local frame = { registered = {}, shown = true }
    ---@param self table<string, any>
    ---@param event string
    frame.RegisterEvent = function(self, event) self.registered[event] = true end
    frame.UnregisterEvent = function(self, event) self.registered[event] = nil end
    ---@param self table<string, any>
    ---@param name string
    ---@param callback function
    frame.SetScript = function(self, name, callback) self[name] = callback end
    frame.Show = function(self) self.shown = true end
    frame.Hide = function(self) self.shown = false end
    runtime.frames[#runtime.frames + 1] = frame
    return frame
  end
  -- Post-hooks like WoW's: the original runs, then the hook with the same arguments.
  ---@param tableOrName table|string A table, or the name of a global function
  ---@param keyOrHook string|function
  ---@param hookForTable function?
  env.hooksecurefunc = function(tableOrName, keyOrHook, hookForTable)
    ---@type table<string, any>, string, function
    local tbl, key, hook
    if type(tableOrName) == "string" then
      tbl, key, hook = env, tableOrName, keyOrHook --[[@as function]]
    else
      tbl, key, hook = tableOrName, keyOrHook --[[@as string]], hookForTable --[[@as function]]
    end
    local original = tbl[key]
    local function Pack(...) return { n = select("#", ...), ... } end
    tbl[key] = function(...)
      local results = Pack(original(...))
      hook(...)
      return unpack(results, 1, results.n)
    end
  end

  env.YES = "Yes"
  env.NO = "No"
  env.GameFontHighlight = {}
  env.GameFontNormal = {}
  env.GameFontDisable = {}
  env.BACKDROP_DIALOG_32_32 = {}
  env.UIParent = {
    GetRect = function() return 0, 0, 1920, 1080 end,
    GetEffectiveScale = function() return 1 end,
  }
  runtime.consentFrame = NewConsentFrame()

  LoadAddonFile(runtime, "Modules/globals.lua")
  LoadAddonFile(runtime, "Modules/Privacy.lua")
  LoadAddonFile(runtime, "Modules/Localization/l10n.lua")
  LoadAddonFile(runtime, "Modules/Localization/Translations/Consent.lua")
  LoadAddonFile(runtime, "Widgets/Dialog.lua")
  for key, value in pairs(env.QuestieTraceDialogMixin) do runtime.consentFrame[key] = value end
  runtime.consentFrame:OnLoad()
  LoadAddonFile(runtime, "Modules/Consent.lua")
  env.QuestieTraceCore.OnConsentFrameLoad(runtime.consentFrame)
  for _, path in ipairs(trackerFiles) do LoadAddonFile(runtime, path) end
  LoadRoundTripEncoding(runtime)
  LoadAddonFile(runtime, "Modules/API.lua")
  LoadAddonFile(runtime, "QuestieTrace.lua")
  -- QuestieTrace.lua creates the main event frame last.
  runtime.frame = runtime.frames[#runtime.frames]
  runtime.core = env.QuestieTraceCore
  return runtime
end

---Fire an event like WoW does: on every frame that registered it, in creation
---order. The main frame records and dispatches tracked events; private frames
---(e.g. BAG_UPDATE_DELAYED, CVAR_UPDATE) get theirs without any recording.
---@param runtime TestRuntime
---@param event string
---@param ... any Event arguments
local function SendEvent(runtime, event, ...)
  for _, frame in ipairs(runtime.frames) do
    if frame.registered[event] and frame.OnEvent then
      frame.OnEvent(frame, event, ...)
    end
  end
end

---@param runtime TestRuntime
---@param target number
local function AdvanceTo(runtime, target)
  while true do
    local nextIndex
    for index, timer in ipairs(runtime.timers) do
      if timer.at <= target and (not nextIndex or timer.at < runtime.timers[nextIndex].at) then
        nextIndex = index
      end
    end
    if not nextIndex then break end
    local timer = table.remove(runtime.timers, nextIndex)
    runtime.now = timer.at
    timer.callback()
  end
  runtime.now = target
end

---@param runtime TestRuntime
---@return SessionRecord
local function Session(runtime)
  return assert(runtime.core.GetDiagnosticSession())
end

--- Record `count` events in the running capture.
---@param runtime TestRuntime
---@param count number
local function RecordEvents(runtime, count)
  for _ = 1, count do SendEvent(runtime, "PLAYER_REGEN_DISABLED") end
end

--- Mock IsResting() for reminder tests
---@param runtime TestRuntime
---@param value boolean
local function MockIsResting(runtime, value)
  runtime.env.IsResting = function() return value end
end

---@class GreetingFixture
---@field count number
---@field phase "live"|"stale"|"error"|"settled"
---@field staleCalls number
---@field totalCalls number

---@param runtime TestRuntime
---@return GreetingFixture
local function GreetingApis(runtime)
  ---@type GreetingFixture
  local state = { count = 2, phase = "live", staleCalls = 0, totalCalls = 0 }
  local env = runtime.env
  env.GetNumActiveQuests = function() return state.count end
  env.GetNumAvailableQuests = env.GetNumActiveQuests
  ---@param index number
  ---@return string? title
  local function Title(index)
    state.totalCalls = state.totalCalls + 1
    if index == 1 then return "First quest" end
    state.staleCalls = state.staleCalls + 1
    if state.phase == "error" then error("Greeting data unavailable") end
    if state.phase == "settled" then return nil end
    return "Second quest"
  end
  env.GetAvailableTitle = Title
  ---@param index number
  ---@return string? title
  ---@return boolean complete
  env.GetActiveTitle = function(index) return Title(index), false end
  return state
end

---@param phase "stale"|"error"
local function TestGreetingRetry(phase)
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local state = GreetingApis(runtime)
  runtime.core.StartCapture("greeting retry")
  AdvanceTo(runtime, 1)

  state.count, state.phase = 1, phase
  SendEvent(runtime, "QUEST_GREETING")
  local functions = Session(runtime).functions
  local active = functions.GetActiveTitle[2]
  local available = functions.GetAvailableTitle[2]
  assert(#active == 1 and #available == 1, "Shrink must not fabricate an inactive value")

  state.phase = "settled"
  AdvanceTo(runtime, 2)
  assert(#active == 2 and active[2].v.n == 2 and active[2].v[1] == nil and active[2].v[2] == false,
    "Delayed samples must observe the removed active title, preserving nil and false")
  assert(#available == 2 and available[2].v == nil,
    "Delayed samples must observe the removed available title")
end

local function TestGreetingClose()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local state = GreetingApis(runtime)
  runtime.core.StartCapture("close cancellation")
  state.count, state.phase = 0, "stale"
  SendEvent(runtime, "GOSSIP_CLOSED")
  local callsAtClose = state.totalCalls
  state.phase = "settled"
  AdvanceTo(runtime, 2)
  assert(state.totalCalls == callsAtClose, "Close must cancel pending open samples")
  local available = Session(runtime).functions.GetAvailableTitle[2]
  assert(#available == 1 and available[1].v == "Second quest", "Close must not synthesize nil")

  state.count = 1
  SendEvent(runtime, "QUEST_GREETING")
  assert(#available == 2 and available[2].v == nil, "Reopening must still probe known stale indices")
end

local function TestGreetingRestart()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local state = GreetingApis(runtime)
  runtime.core.StartCapture("old capture")
  local oldSession = Session(runtime)
  AdvanceTo(runtime, 0.05)
  runtime.core.StopCapture()
  state.count = 1
  local oldCalls = state.staleCalls
  runtime.core.StartCapture("new capture")
  local callsAtRestart = state.totalCalls
  -- Old capture timers start at 0.10; new capture timers start at 0.15.
  AdvanceTo(runtime, 0.11)
  assert(state.totalCalls == callsAtRestart, "Old timers must not sample the new capture's valid indices")
  AdvanceTo(runtime, 0.16)
  assert(state.totalCalls == callsAtRestart + 2, "The new capture's own timer must still sample both APIs")
  AdvanceTo(runtime, 2)
  assert(state.staleCalls == oldCalls, "New capture must reset known indices")
  assert(Session(runtime).functions.GetAvailableTitle[2] == nil, "Old indices must not leak into new capture")
  assert(#oldSession.functions.GetAvailableTitle[2] == 1, "Stopped capture must not receive delayed writes")
end

local function TestGreetingLevels()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  runtime.env.GetActiveQuestID = function(index) return 100 + index end
  runtime.env.GetAvailableQuestInfo = function(index) return true, 1, false, false, 300 + index, false end
  runtime.env.GetActiveLevel = function(index) return 10 + index end
  runtime.env.GetAvailableLevel = function(index) return 20 + index end
  runtime.core.StartCapture("greeting levels")
  SendEvent(runtime, "QUEST_GREETING")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions
  local active = functions.GetActiveLevel[2]
  assert(#active == 1 and active[1].v.questID == 102 and active[1].v.level == 12,
    "Active greeting levels are recorded with their quest ID per index, change-only")
  local available = functions.GetAvailableLevel[2]
  assert(#available == 1 and available[1].v.questID == 302 and available[1].v.level == 22,
    "Available greeting levels are recorded with their quest ID per index, change-only")
end

local function TestGreetingLevelOfAnotherQuestAtTheSameIndex()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  local questID = 100
  runtime.env.GetActiveQuestID = function() return questID end
  runtime.env.GetActiveLevel = function() return 10 end
  runtime.core.StartCapture("same level")
  SendEvent(runtime, "QUEST_GREETING")
  questID = 200
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "QUEST_GREETING")

  local levels = Session(runtime).functions.GetActiveLevel[1]
  assert(#levels == 2 and levels[1].v.questID == 100 and levels[2].v.questID == 200 and levels[2].v.level == 10,
    "A quest of the same level at the same index is recorded again")
end

local function TestGreetingLevelWaitsForTheQuestID()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  local questID = 0
  runtime.env.GetActiveQuestID = function() return questID end
  runtime.env.GetActiveLevel = function() return 10 end
  runtime.core.StartCapture("late quest id")
  SendEvent(runtime, "QUEST_GREETING")
  assert(Session(runtime).functions.GetActiveLevel == nil, "A level without a quest ID is not recorded")

  questID = 100
  AdvanceTo(runtime, 2)
  local levels = Session(runtime).functions.GetActiveLevel[1]
  assert(#levels == 1 and levels[1].v.questID == 100 and levels[1].v.level == 10,
    "The level is recorded once the quest ID is read, though it did not change")
end

local function TestGreetingLevelsWithoutApis()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  runtime.core.StartCapture("no level apis")
  SendEvent(runtime, "QUEST_GREETING")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions
  assert(functions.GetActiveLevel == nil and functions.GetAvailableLevel == nil,
    "Absent greeting level APIs create no streams")
end

local function TestGreetingQuestIDs()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  runtime.env.GetActiveQuestID = function(index) return 100 + index end
  ---@param index number
  runtime.env.GetAvailableQuestInfo = function(index) return true, 1, false, false, 300 + index, false, false, nil end
  runtime.core.StartCapture("greeting ids")
  SendEvent(runtime, "QUEST_GREETING")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions
  assert(#functions.GetActiveQuestID[2] == 1 and functions.GetActiveQuestID[2][1].v == 102,
    "Active greeting quest IDs are recorded per index, change-only")
  local info = functions.GetAvailableQuestInfo[2]
  assert(#info == 1 and info[1].v.n == 8 and info[1].v[1] == true and info[1].v[5] == 302,
    "Available greeting info keeps the raw tuple per index, change-only")
end

---@class QuestFlagFixture
---@field runtime TestRuntime
---@field dialogQuestID number Returned by GetQuestID
---@field classification number
---@field questLineHidden boolean

---Runtime with the Forever-only quest-flag APIs mocked. Quest 300 has no quest
---line, and GetQuestLineInfo errors for quest 500. It returns a fresh table on
---every call.
---@return QuestFlagFixture
local function QuestFlagRuntime()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  ---@type QuestFlagFixture
  local state = { runtime = runtime, dialogQuestID = 0, classification = 7, questLineHidden = false }
  local env = runtime.env
  env.GetQuestID = function() return state.dialogQuestID end
  env.C_QuestLine = {
    ---@param questID number
    GetQuestLineInfo = function(questID)
      if questID == 300 then return nil end
      if questID == 500 then error("Quest line data unavailable") end
      return { questLineID = 7, questLineName = "Quest line", questID = questID, isHidden = state.questLineHidden }
    end,
  }
  env.C_QuestInfoSystem = { GetQuestClassification = function() return state.classification end }
  return state
end

local function TestQuestFlagsSampledForDialogQuests()
  local flags = QuestFlagRuntime()
  local runtime, env = flags.runtime, flags.runtime.env
  local gossipQuests, greetingCount = {}, 0
  env.C_GossipInfo = { GetAvailableQuests = function() return gossipQuests end }
  env.GetNumAvailableQuests = function() return greetingCount end
  env.GetAvailableQuestInfo = function() return false, 1, false, false, 400, false end
  runtime.core.StartCapture("quest flag sources")
  local functions = Session(runtime).functions
  assert(functions["C_QuestInfoSystem.GetQuestClassification"] == nil, "Quest ID 0 (no dialog quest) is not sampled")

  flags.dialogQuestID = 100
  SendEvent(runtime, "QUEST_DETAIL")
  flags.dialogQuestID, gossipQuests = 0, { { questID = 200 } }
  SendEvent(runtime, "GOSSIP_SHOW")
  gossipQuests, greetingCount = {}, 1
  SendEvent(runtime, "QUEST_GREETING")

  for _, key in ipairs({ "C_QuestLine.GetQuestLineInfo", "C_QuestInfoSystem.GetQuestClassification" }) do
    for _, questID in ipairs({ 100, 200, 400 }) do
      assert(#functions[key][questID] == 1, key .. " must be sampled for quest " .. questID)
    end
  end
  assert(functions["C_QuestLine.GetQuestLineInfo"][200][1].v.questID == 200, "Flags are recorded under the quest's own ID")
end

local function TestQuestFlagsNilAndFailedCalls()
  local flags = QuestFlagRuntime()
  flags.dialogQuestID = 300
  flags.runtime.core.StartCapture("quest flag nil")
  AdvanceTo(flags.runtime, 2)

  local functions = Session(flags.runtime).functions
  local questLine = functions["C_QuestLine.GetQuestLineInfo"][300]
  assert(#questLine == 1 and questLine[1].v == nil, "A real nil return is recorded once")

  flags.dialogQuestID = 500
  SendEvent(flags.runtime, "QUEST_DETAIL")
  assert(functions["C_QuestLine.GetQuestLineInfo"][500] == nil, "A failed call records nothing")
  assert(functions["C_QuestInfoSystem.GetQuestClassification"][500][1].v == 7,
    "A failing flag API does not block the others")
end

local function TestQuestFlagsChangeOnly()
  local flags = QuestFlagRuntime()
  flags.dialogQuestID = 100
  flags.runtime.core.StartCapture("quest flag changes")
  AdvanceTo(flags.runtime, 2)

  local functions = Session(flags.runtime).functions
  local classification = functions["C_QuestInfoSystem.GetQuestClassification"][100]
  local questLine = functions["C_QuestLine.GetQuestLineInfo"][100]
  assert(#classification == 1, "An unchanged scalar flag is not re-appended")
  assert(#questLine == 1, "An identical (fresh) quest-line table is not re-appended")

  flags.classification, flags.questLineHidden = 2, true
  SendEvent(flags.runtime, "QUEST_DETAIL")
  assert(#classification == 2 and classification[2].v == 2, "A changed scalar flag is appended")
  assert(#questLine == 2 and questLine[2].v.isHidden == true, "A changed quest-line field is appended")
end

local function TestQuestFlagsAbsentWithoutApis()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  GreetingApis(runtime)
  local env = runtime.env
  local gossipReads = 0
  env.GetQuestID = function() return 100 end
  env.C_GossipInfo = {
    GetAvailableQuests = function()
      gossipReads = gossipReads + 1
      return { { questID = 200 } }
    end,
  }
  -- Older clients return no questID from GetAvailableQuestInfo.
  env.GetAvailableQuestInfo = function() return false, 1, false, false end
  runtime.core.StartCapture("no flag apis")
  SendEvent(runtime, "QUEST_GREETING")
  SendEvent(runtime, "GOSSIP_SHOW")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions
  assert(functions.GetAvailableQuestInfo[1][1].v.n == 4, "Short greeting info tuples are still recorded raw")
  assert(functions.GetActiveQuestID == nil, "An absent GetActiveQuestID creates no stream")
  for _, key in ipairs({ "C_QuestLine.GetQuestLineInfo", "C_QuestInfoSystem.GetQuestClassification" }) do
    assert(functions[key] == nil, key .. " must not be recorded when its API is absent")
  end
  assert(gossipReads == 0, "Without flag APIs the gossip list is not read for quest IDs")
end

local function TestSessionContract()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  ---@type SessionRecord
  local legacy = {
    schemaVersion = 10, name = "legacy", startedAt = 0, startedAtPrecise = 0,
    events = {}, functions = { GetNumLootItems = { { t = 0, tp = 0, v = 0 } } }, functionsDelta = {},
  }
  local env = runtime.env
  local settings = env.QuestieTrace.settings
  env.QuestieTraceCharacter.sessions[1] = legacy
  env.GetBuildInfo = function() return "1.15.9", "70003", "Sep 29 2026", 11509, "", " " end
  SendEvent(runtime, "PLAYER_LOGIN")
  assert(env.QuestieTrace.settings == settings,
    "Recording contract must not reset existing settings")

  runtime.core.StartCapture("new capture")
  local current = Session(runtime)
  assert(current.schemaVersion == 24 and current.recordingContractVersion == 1,
    "New captures need contract provenance without a storage schema bump")
  assert(current.buildInfo.n == 6 and current.buildInfo[1] == "1.15.9" and current.buildInfo[2] == "70003"
    and current.buildInfo[4] == 11509, "New captures record the client build they were made on")
  runtime.core.SaveCapture()
  local sessions = env.QuestieTraceCharacter.sessions
  local saved = runtime.core.DecodeExportPayload(sessions[2].encoded)
  local savedLegacy = runtime.core.DecodeExportPayload(sessions[1].encoded)
  assert(saved.name == current.name and saved.recordingContractVersion == 1,
    "Saving must retain the recording contract")
  assert(savedLegacy.name == "legacy" and savedLegacy.recordingContractVersion == nil,
    "Legacy sessions must survive unmarked")
end

local function TestSpellBookArity()
  local runtime = NewRuntime({ "Modules/Trackers/SpellBook.lua" })
  local arity = 2
  ---@param slot number
  ---@param bookType string
  ---@return any ...
  runtime.env.GetSpellBookItemName = function(slot, bookType)
    assert(bookType == "spell")
    if slot > 1 then return nil end
    if arity == 2 then return "Fireball", nil end
    if arity == 3 then return "Fireball", nil, 133 end
    return "Fireball", nil, 133, nil
  end
  runtime.core.StartCapture("spell arity")
  local session = Session(runtime)
  local names = session.functions.GetSpellBookItemName[1]
  assert(names[1].v.n == 2 and names[1].v[2] == nil, "Do not pad a two-value return to three")
  arity = 3
  SendEvent(runtime, "SPELLS_CHANGED")
  assert(names[2].v.n == 3 and names[2].v[3] == 133, "Preserve the spell ID return")
  assert(session.functions.SpellBook[2].v[1] == 133, "Synthetic spell membership still uses the third return")
  assert(session.functionsDelta.PlayerKnownSpells.delta[1].add[1] == 133, "Known-spell delta must still update")
  arity = 4
  SendEvent(runtime, "SPELLS_CHANGED")
  assert(names[3].v.n == 4 and names[3].v[4] == nil, "Preserve extra trailing nil returns")
end

local function TestExportScrubsPlayerIdentity()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  runtime.core.StartCapture("export test")
  local session = Session(runtime)
  session.functions.UnitName = {
    player = { { t = 0, tp = 0, v = { "Hero", "Realm", n = 2 } } },
    questnpc = { { t = 0, tp = 0, v = { "Some NPC", nil, n = 2 } } },
  }
  session.functions.UnitGUID = {
    player = { { t = 0, tp = 0, v = "Player-1-000001" } },
    npc = { { t = 0, tp = 0, v = "Creature-0-1-1-1-123-000001" } },
  }
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()

  local payload = runtime.core.BuildExportPayload()
  local exported = payload.sessions[1]
  assert(exported.functions.UnitName.player == nil, "Player name must be scrubbed from export")
  assert(exported.functions.UnitName.questnpc ~= nil, "NPC name must remain in export")
  assert(exported.functions.UnitGUID.player == nil, "Player GUID must be scrubbed from export")
  assert(exported.functions.UnitGUID.npc ~= nil, "NPC GUID must remain in export")

  local saved = runtime.core.GetDiagnosticSession()
  assert(saved.functions.UnitName.player ~= nil, "BuildExportPayload must not change the saved session")
end

local function TestExportScrubsEventsOfOlderVersions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  ---@param session table
  local function RecordLikeOlderVersions(session)
    session.events[#session.events + 1] = { t = 1, tp = 1, e = "QUEST_ACCEPT_CONFIRM", a = { "Grimtotem", "Kaya's Alive", 672, n = 3 } }
    session.events[#session.events + 1] = { t = 2, tp = 2, e = "GROUP_JOINED", a = { 1, "Party-0-000012345678", n = 2 } }
    session.events[#session.events + 1] = { t = 3, tp = 3, e = "GROUP_LEFT", a = { 1, "Party-0-000012345678", n = 2 } }
    session.events[#session.events + 1] = { t = 4, tp = 4, e = "QUEST_ACCEPTED", a = { 1, 672, n = 2 } }
  end
  runtime.core.StartCapture("saved")
  RecordLikeOlderVersions(Session(runtime))
  runtime.core.SaveCapture()
  runtime.core.StartCapture("live")
  RecordLikeOlderVersions(Session(runtime))

  local payload = runtime.core.BuildExportPayload()
  assert(#payload.sessions == 2, "The saved and the live session are exported")
  for _, session in ipairs(payload.sessions) do
    local confirm, joined, left, accepted = unpack(session.events)
    assert(confirm.a[1] == nil and confirm.a[2] == "Kaya's Alive" and confirm.a[3] == 672, "The name must be scrubbed, the quest must remain")
    assert(joined.a[1] == 1 and joined.a[2] == nil and left.a[2] == nil, "The party GUID must be scrubbed")
    assert(accepted.a[1] == 1 and accepted.a[2] == 672, "Other events must not change")
  end
  assert(Session(runtime).events[1].a[1] == "Grimtotem", "BuildExportPayload must not change the live session")
end

--- The payload handed to the encoder (i.e. what Core.BuildExportString
--- actually serializes) must never contain the real, unscrubbed source
--- session tables -- only the second return value (sourceSessions) may
--- reference them, and that must never be nested inside the payload table
--- itself.
local function TestExportPayloadNeverExposesSourceSessions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  runtime.core.StartCapture("s1")
  local session = Session(runtime)
  session.functions.UnitName = {
    player = { { t = 0, tp = 0, v = { "Hero", "Realm", n = 2 } } },
  }
  session.functions.UnitGUID = {
    player = { { t = 0, tp = 0, v = "Player-1-000001" } },
  }
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()

  local payload, sourceSessions = runtime.core.BuildExportPayload()

  assert(payload.sourceSessions == nil, "The payload table must never carry the real session references")

  -- Simulate what the encoder actually sees: only `payload` is ever passed to
  -- Core.EncodeExportPayload()/serialization, never `sourceSessions`.
  local sawPlayerGuid = false
  local function ScanForPlayerGuid(value)
    if type(value) ~= "table" then return end
    for _, v in pairs(value) do
      if v == "Player-1-000001" then sawPlayerGuid = true end
      ScanForPlayerGuid(v)
    end
  end
  ScanForPlayerGuid(payload)
  assert(not sawPlayerGuid, "The scrubbed player GUID must not be reachable from the payload passed to the encoder")

  runtime.core.DeleteReportedSessions(sourceSessions)
  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "DeleteReportedSessions must remove the real source session")
end

local function TestExportPayloadExcludesDeletedSessions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  runtime.core.StartCapture("s1")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()

  local payload, sourceSessions = runtime.core.BuildExportPayload()
  assert(#payload.sessions == 1, "First build must include the freshly saved session")
  assert(payload.hasExportableData == true, "hasExportableData must be true when a session is included")

  runtime.core.DeleteReportedSessions(sourceSessions)

  local secondPayload = runtime.core.BuildExportPayload()
  assert(#secondPayload.sessions == 0, "A reported session must be deleted, not bundled again")
  assert(secondPayload.hasExportableData == false, "hasExportableData must be false once nothing new remains")
  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "Reported session must be permanently removed from SavedVariables")
end

local function TestExportPayloadIncludesOnlyNewSessionsAfterExport()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  runtime.core.StartCapture("s1")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()
  local _, firstSourceSessions = runtime.core.BuildExportPayload()
  runtime.core.DeleteReportedSessions(firstSourceSessions)

  runtime.core.StartCapture("s2")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()

  local payload, sourceSessions = runtime.core.BuildExportPayload()
  assert(#payload.sessions == 1, "Only the remaining saved session must be included")
  assert(sourceSessions[1].name == "s2", "The included session must be the new one, not the deleted one")
end

--- Save one session per entry of `eventCounts`, named s1, s2, ...
---@param runtime TestRuntime
---@param eventCounts number[]
local function SaveSessionsWithEvents(runtime, eventCounts)
  for i, eventCount in ipairs(eventCounts) do
    runtime.core.StartCapture("s" .. i)
    RecordEvents(runtime, eventCount)
    runtime.core.SaveCapture()
  end
end

---@param runtime TestRuntime
---@return string names Names of the saved sessions, in stored order.
local function SavedSessionNames(runtime)
  local names = {}
  for i, record in ipairs(runtime.env.QuestieTraceCharacter.sessions) do names[i] = record.name end
  return table.concat(names, " ")
end

--- A pure size backstop for players who never report/export: unreported
--- sessions must still be capped so SavedVariables can't grow forever.
local function TestSaveCaptureDropsSessionsWithFewestEventsPastCap()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  SaveSessionsWithEvents(runtime, { 90, 80, 70, 3, 60, 50, 2, 55, 65, 75 })
  assert(SavedSessionNames(runtime) == "s1 s2 s3 s4 s5 s6 s7 s8 s9 s10", "Up to ten sessions are kept, whatever their size")

  runtime.core.StartCapture("s11")
  RecordEvents(runtime, 85)
  runtime.core.SaveCapture()
  assert(SavedSessionNames(runtime) == "s1 s2 s3 s4 s5 s6 s8 s9 s10 s11", "The session with the fewest events is dropped")

  runtime.core.StartCapture("s12")
  RecordEvents(runtime, 40)
  runtime.core.SaveCapture()
  assert(SavedSessionNames(runtime) == "s1 s2 s3 s5 s6 s8 s9 s10 s11 s12", "The next one to go is the one with the fewest left")
  assert(runtime.env.QuestieTraceCharacter.lastSavedSession == "s12", "The last saved session is the newest one kept")
end

--- The reason for the rule: a few reloads must not push out a long recording.
local function TestSaveCaptureKeepsLongSessionsThroughReloads()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  SaveSessionsWithEvents(runtime, { 100, 100, 100, 100, 100, 100, 100, 100, 100, 100 })
  local kept = SavedSessionNames(runtime)

  for i = 1, 3 do
    runtime.core.StartCapture("reload " .. i)
    -- Short in events, long in time: idling next to a mailbox is not worth keeping either.
    RecordEvents(runtime, 5)
    runtime.now = runtime.now + 5000
    runtime.core.SaveCapture()
  end

  assert(SavedSessionNames(runtime) == kept, "Short sessions must not push out long ones")
  assert(runtime.env.QuestieTraceCharacter.lastSavedSession == "s10", "A session that was not kept is not the last saved one")
  assert(runtime.env.QuestieTraceCharacter.currentSession == nil, "A session that was not kept must not linger as the live one")
end

local function TestSaveCaptureDropsOldestOfEquallyShortSessions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  SaveSessionsWithEvents(runtime, { 9, 4, 9, 4, 9, 9, 9, 9, 9, 9, 4, 9 })
  assert(SavedSessionNames(runtime) == "s1 s3 s5 s6 s7 s8 s9 s10 s11 s12",
    "Of equally short sessions the oldest is dropped first, so the two old ones go and the newer one stays")
end

--- Older versions kept up to 20 sessions, as plain tables.
local function TestSaveCapturePrunesMigratedPlainSessions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua", "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  local sessions = {}
  for i = 1, 12 do
    local events = {}
    for j = 1, i % 2 == 0 and 8 or 0 do events[j] = { t = 0, tp = 0, e = "TEST_EVENT", a = {} } end
    sessions[i] = { schemaVersion = 8, name = "old" .. i, startedAt = 0, events = events, functions = {}, functionsDelta = {} }
  end
  runtime.env.QuestieTraceCharacter.sessions = sessions
  SendEvent(runtime, "PLAYER_LOGIN")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()

  assert(SavedSessionNames(runtime) == "old2 old4 old6 old7 old8 old9 old10 old11 old12 2024-01-01_12-00-00",
    "Sessions without events go first, the oldest of them before the others")
end

local function TestSaveCaptureSkipsSessionWithoutEvents()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  SaveSessionsWithEvents(runtime, { 2 })
  runtime.core.StartCapture("empty")
  Session(runtime).functions.GetZoneText = { { t = 0, tp = 0, v = "Dun Morogh" } }
  local record = runtime.core.SaveCapture()

  assert(record == nil and SavedSessionNames(runtime) == "s1", "A session without events must not be saved")
  assert(runtime.env.QuestieTraceCharacter.lastSavedSession == "s1", "A session without events is not the last saved one")
  assert(runtime.env.QuestieTraceCharacter.currentSession == nil, "A session without events must be dropped")
  assert(runtime.core.GetCaptureState() == "idle", "The next capture must be able to start")
end

--- The export window exports what SaveCapture returns, also when the session
--- itself was too short to be kept.
local function TestSaveCaptureReturnsSessionThatWasNotKept()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  SaveSessionsWithEvents(runtime, { 9, 9, 9, 9, 9, 9, 9, 9, 9, 9 })
  runtime.core.StartCapture("short")
  RecordEvents(runtime, 3)
  local record = assert(runtime.core.SaveCapture(), "The encoded session must be returned")

  assert(record.name == "short" and #runtime.core.DecodeExportPayload(record.encoded).events == 3,
    "The returned session must be the one that was just captured")
end

local function TestExportPayloadLiveSessionDeletedAndRestarted()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })

  -- Start a capture and add events
  runtime.core.StartCapture("live")
  local oldSession = Session(runtime)
  oldSession.events[1] = { t = 0, tp = 0, e = "TEST_EVENT", a = {} }

  local payload, sourceSessions = runtime.core.BuildExportPayload()
  assert(#payload.sessions == 1, "A live session with events must be included once")

  -- Report it: the live session must be discarded (never saved), and a fresh
  -- capture must start immediately (since consent is required for export).
  runtime.core.DeleteReportedSessions(sourceSessions)

  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "A reported live session must never be saved to sessions[]")

  local newSession = Session(runtime)
  assert(newSession ~= oldSession, "Fresh capture must be a different session object")
  assert(runtime.core.GetCaptureState() == "running", "After reporting, must be running a fresh capture")
  assert(#newSession.events == 0, "Fresh session must start empty")

  -- The old session must never resurface
  local secondPayload = runtime.core.BuildExportPayload()
  assert(#secondPayload.sessions == 0, "A reported live session must not be re-exportable after discard+restart")
end

local function TestExportSerializationRoundTrips()
  local runtime = { env = {}, core = {}, now = 0, timers = {}, frame = {} }
  local env = runtime.env
  setmetatable(env, { __index = _G })
  env._G = env
  env.QuestLog = {}
  env.SlashCmdList = {}
  env.QuestieTrace = { schemaVersion = 24, settings = { dataCollectionConsent = true } }
  env.QuestieTraceCharacter = { sessions = {} }
  env.print = function() end
  env.GetTime = function() return runtime.now end
  env.GetTimePreciseSec = env.GetTime
  env.C_Timer = {
    After = function(delay, callback)
      runtime.timers[#runtime.timers + 1] = { at = runtime.now + delay, callback = callback }
    end,
  }
  runtime.frame.RegisterEvent = function() end
  runtime.frame.SetScript = function(frame, name, callback) frame[name] = callback end
  env.CreateFrame = function() return runtime.frame end

  -- Initialize QuestieTraceCore BEFORE loading any addon files
  env.QuestieTraceCore = {}

  -- Mock C_EncodingUtil BEFORE loading Export.lua
  env.C_EncodingUtil = {
    SerializeCBOR = function(_value)
      -- Mock: return a fake CBOR string (just a marker)
      return "CBOR_ENCODED_DATA"
    end,
    DeserializeCBOR = function(source)
      if source == "CBOR_ENCODED_DATA" then
        return { exportVersion = 1, sessions = { { functions = { GetZoneText = { { t = 0, tp = 0, v = "Dun Morogh" } } } } } }
      end
      return nil
    end,
    CompressString = function(_source, _method, _level)
      -- Mock: return a fake compressed string
      return "DEFLATE_COMPRESSED_DATA"
    end,
    DecompressString = function(source, _method)
      if source == "DEFLATE_COMPRESSED_DATA" then
        return "CBOR_ENCODED_DATA"
      end
      return nil
    end,
  }

  -- Mock Enum compression methods
  env.Enum = {
    CompressionMethod = {
      Deflate = 1,
    },
    CompressionLevel = {
      Default = 1,
    },
  }

  -- Mock LibDeflate BEFORE loading Export.lua
  env.LibDeflate_Instance = {
    EncodeForPrint = function(_self, source)
      return "PRINT:" .. tostring(source)
    end,
    DecodeForPrint = function(_self, source)
      if type(source) == "string" and source:sub(1, 6) == "PRINT:" then
        return source:sub(7)
      end
      return nil
    end,
  }
  env.LibStub = function(name, _optional)
    if name == "LibDeflate" then
      return env.LibDeflate_Instance
    end
    return nil
  end

  -- Now load addon files with mocks in place
  LoadAddonFile(runtime, "Modules/globals.lua")

  LoadAddonFile(runtime, "Modules/Export/Encoding.lua")
  LoadAddonFile(runtime, "Modules/Export/Export.lua")
  LoadAddonFile(runtime, "QuestieTrace.lua")
  runtime.core = env.QuestieTraceCore

  runtime.core.StartCapture("serialize test")
  local session = assert(runtime.core.GetDiagnosticSession())
  session.functions.GetZoneText = { { t = 0, tp = 0, v = "Dun Morogh" } }
  session.events[1] = { t = 0, tp = 0, e = "TEST_EVENT", a = {} }
  runtime.core.SaveCapture()

  local ok, text = runtime.core.BuildExportString()

  assert(ok)
  -- text should be a compressed/encoded string, not raw Lua
  assert(type(text) == "string" and #text > 0, "Export string must be non-empty")
  -- Verify it starts with the version marker, followed by the print-encoding marker
  assert(text:match("^!QuestieTrace:%d+!"), "Export must start with the version marker")
  assert(text:find("PRINT:", 1, true), "Export must be print-encoded")
end

local function TestSaveCaptureStoresSessionEncoded()
  local runtime = NewRuntime({ "Modules/Export/Export.lua" })
  runtime.core.StartCapture("encoded")
  local session = Session(runtime)
  session.events[1] = { t = 0, tp = 0, e = "TEST_EVENT", a = {} }
  session.functions.UnitGUID = {
    player = { { t = 0, tp = 0, v = "Player-1-000001" } },
    npc = { { t = 0, tp = 0, v = "Creature-0-1-1-1-123-000001" } },
  }
  session.functions.UnitName = { player = { { t = 0, tp = 0, v = { "Hero", "Realm", n = 2 } } } }
  runtime.core.SaveCapture()

  local saved = runtime.env.QuestieTraceCharacter.sessions[1]
  assert(type(saved.encoded) == "string", "A saved session must be stored as an encoded string")
  assert(saved.events == nil and saved.functions == nil, "The plain session tables must not be stored next to the string")
  assert(saved.name == "encoded" and saved.schemaVersion == 24 and saved.eventCount == 1 and saved.duration ~= nil,
    "Metadata must stay readable without decoding")

  local diagnostic, source = runtime.core.GetDiagnosticSession()
  assert(source == "saved" and diagnostic.events[1].e == "TEST_EVENT", "Diagnostics must decode the saved session")

  local payload, sourceSessions = runtime.core.BuildExportPayload()
  local exported = payload.sessions[1]
  assert(exported.events[1].e == "TEST_EVENT", "Export must decode the saved session")
  assert(exported.functions.UnitGUID.player == nil and exported.functions.UnitGUID.npc ~= nil,
    "A decoded session must still be scrubbed")
  assert(sourceSessions[1] == saved, "The stored record must back the exported session")

  runtime.core.DeleteReportedSessions(sourceSessions)
  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "A reported encoded session must be deleted")
end

local function TestLoginEncodesPlainSessions()
  local runtime = NewRuntime({ "Modules/Export/Export.lua", "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  local env = runtime.env
  local legacy = {
    schemaVersion = 14, name = "legacy", startedAt = 0, startedAtPrecise = 0, duration = 5,
    events = { { t = 0, tp = 0, e = "TEST_EVENT", a = {} } }, functions = {}, functionsDelta = {},
  }
  env.QuestieTraceCharacter.sessions = { legacy, "broken" }
  SendEvent(runtime, "PLAYER_LOGIN")

  local sessions = env.QuestieTraceCharacter.sessions
  assert(#sessions == 1, "Entries that cannot be encoded must be dropped")
  local saved = sessions[1]
  assert(type(saved.encoded) == "string" and saved.events == nil, "A plain session must be encoded at login")
  assert(saved.name == "legacy" and saved.schemaVersion == 14 and saved.duration == 5 and saved.eventCount == 1,
    "An encoded plain session must keep its metadata")

  local payload, sourceSessions = runtime.core.BuildExportPayload()
  assert(payload.sessions[1].name == "legacy" and payload.sessions[1].events[1].e == "TEST_EVENT",
    "An encoded plain session must export its data")
  runtime.core.DeleteReportedSessions(sourceSessions)
  assert(#sessions == 0, "An encoded plain session must be deleted once reported")
end

local function TestLoginKeepsPlainSessionsWithoutCodec()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.env.C_EncodingUtil = nil
  local legacy = { name = "legacy", events = {}, functions = {}, functionsDelta = {} }
  runtime.env.QuestieTraceCharacter.sessions = { legacy }
  SendEvent(runtime, "PLAYER_LOGIN")
  assert(runtime.env.QuestieTraceCharacter.sessions[1] == legacy, "Plain sessions must be kept until they can be encoded")
end

local function TestLoginDropsPlainSessionsThatFailToEncode()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.core.EncodeExportPayload = function() return nil end
  local legacy = { name = "legacy", events = {}, functions = {}, functionsDelta = {} }
  runtime.env.QuestieTraceCharacter.sessions = { legacy, "broken" }
  SendEvent(runtime, "PLAYER_LOGIN")
  local sessions = runtime.env.QuestieTraceCharacter.sessions
  assert(#sessions == 0, "Sessions that fail to encode must be dropped")
end

local function TestSaveCaptureSkipsSessionThatCannotBeEncoded()
  local runtime = NewRuntime({})
  runtime.core.EncodeExportPayload = function() return nil end
  runtime.core.StartCapture("unencodable")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()
  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "A session that cannot be encoded must not be saved")
  assert(runtime.env.QuestieTraceCharacter.currentSession == nil, "A session that cannot be encoded must be dropped")
end

local function TestCurrentSessionLinkedOnStartCapture()
  local runtime = NewRuntime({})
  runtime.core.StartCapture("link test")
  local session = Session(runtime)
  assert(runtime.env.QuestieTraceCharacter.currentSession == session, "StartCapture must link currentSession to the same table as capture.session")
end

local function TestSaveCaptureClearsCurrentSession()
  local runtime = NewRuntime({})
  runtime.core.StartCapture("save test")
  RecordEvents(runtime, 1)
  runtime.core.SaveCapture()
  assert(runtime.env.QuestieTraceCharacter.currentSession == nil, "SaveCapture must clear currentSession")
  assert(runtime.env.QuestieTraceCharacter.sessions[1] ~= nil, "Session must be moved to sessions array")
end

local function TestApiStartCaptureBeforeLoginDoesNotBlockAutoStart()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.env.QuestieTraceCharacter = nil

  local ok, isRunning = pcall(runtime.env.QuestieTraceAPI.v1.StartCapture)
  assert(ok, "StartCapture before PLAYER_LOGIN must not raise: " .. tostring(isRunning))
  assert(isRunning == false, "StartCapture before PLAYER_LOGIN must report that no capture is running")

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(runtime.core.GetCaptureState() == "running", "Login must still auto-start after an early API StartCapture")
  assert(runtime.env.QuestieTraceCharacter.currentSession ~= nil, "Login must link the auto-started session")
end

local function TestLoginInitializesFreshCharacter()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  local env = runtime.env
  env.QuestieTraceCharacter = nil
  local settings = env.QuestieTrace.settings

  SendEvent(runtime, "PLAYER_LOGIN")

  local session = Session(runtime)
  assert(env.QuestieTrace.settings == settings, "Login must preserve account settings and consent")
  assert(runtime.core.GetCaptureState() == "running", "Login must auto-start on a fresh character with account consent")
  assert(env.QuestieTraceCharacter.currentSession == session, "Login must link the live session to the character database")
  assert(session.events[1].e == "PLAYER_LOGIN", "PLAYER_LOGIN must be the first recorded event")
  assert(#env.QuestieTraceCharacter.sessions == 0, "Login must not save the new capture")
end

local function TestRecoverCurrentSessionOnLogin()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  local env = runtime.env
  -- Simulate a leftover currentSession from a previous load (e.g. /reload without Save)
  local leftover = {
    schemaVersion = 10,
    recordingContractVersion = 1,
    name = "recovered",
    startedAt = 100,
    startedAtPrecise = 100,
    events = { { t = 101, e = "TEST_EVENT" } },
    functions = {},
    functionsDelta = {},
    -- stoppedAt/duration intentionally missing to test recovery fills them
  }
  env.QuestieTraceCharacter.currentSession = leftover

  -- Set virtual time to a value > startedAt so duration is non-negative
  runtime.now = 150

  -- Login finalizes the recovered session before starting a new capture.
  SendEvent(runtime, "PLAYER_LOGIN")

  -- The recovered session should now be in sessions[] (auto-finalized), not in capture.session
  assert(#env.QuestieTraceCharacter.sessions == 1, "Recovered session must be auto-finalized into sessions[]")
  local recovered = env.QuestieTraceCharacter.sessions[1]
  assert(recovered.name == "recovered" and type(recovered.encoded) == "string", "Recovered session must be saved encoded")
  recovered = runtime.core.DecodeExportPayload(recovered.encoded)
  assert(recovered.stoppedAt == 150, "Recovery must fill stoppedAt with current virtual time")
  assert(recovered.duration == 50, "Recovery must compute correct non-negative duration (150 - 100)")
  assert(recovered.durationPrecise == 50, "Recovery must compute correct durationPrecise")
  assert(runtime.core.GetCaptureState() == "running", "Login must start a new capture after recovery")
  local current = env.QuestieTraceCharacter.currentSession
  assert(current ~= nil and current ~= recovered, "Login must replace the recovered session with a new capture")
  assert(current.events[1].e == "PLAYER_LOGIN", "The new capture must record PLAYER_LOGIN first")
end

local function TestRecoverCurrentSessionWithoutEventsIsDropped()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.env.QuestieTraceCharacter.currentSession = {
    schemaVersion = 21, recordingContractVersion = 1, name = "recovered", startedAt = 100, startedAtPrecise = 100,
    events = {}, functions = {}, functionsDelta = {},
  }

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "A recovered session without events must not be saved")
  assert(runtime.core.GetCaptureState() == "running", "Login must start a new capture after dropping it")
  assert(runtime.env.QuestieTraceCharacter.currentSession.events[1].e == "PLAYER_LOGIN", "The new capture must be the live one")
end

local function TestRecoverCurrentSessionDiscardedWhenConsentDeclined()
  local runtime = NewRuntime({})
  local env = runtime.env
  -- Simulate a leftover currentSession from a previous load
  local leftover = {
    schemaVersion = 10,
    recordingContractVersion = 1,
    name = "recovered",
    startedAt = 100,
    startedAtPrecise = 100,
    events = { { t = 101, e = "TEST_EVENT" } },
    functions = {},
    functionsDelta = {},
  }
  env.QuestieTraceCharacter.currentSession = leftover
  -- Consent explicitly declined
  env.QuestieTrace.settings.dataCollectionConsent = false

  runtime.now = 150
  SendEvent(runtime, "PLAYER_LOGIN")

  -- Session should be discarded, not saved
  assert(#env.QuestieTraceCharacter.sessions == 0, "Recovered session must not be saved when consent is declined")
  assert(env.QuestieTraceCharacter.currentSession == nil, "currentSession must be cleared")
  assert(runtime.core.GetCaptureState() == "idle", "State must be idle after discarding")
end

local function TestRecoverCurrentSessionDiscardedWhenConsentUndecided()
  local runtime = NewRuntime({})
  local env = runtime.env
  -- Simulate a leftover currentSession from a previous load
  local leftover = {
    schemaVersion = 10,
    recordingContractVersion = 1,
    name = "recovered",
    startedAt = 100,
    startedAtPrecise = 100,
    events = { { t = 101, e = "TEST_EVENT" } },
    functions = {},
    functionsDelta = {},
  }
  env.QuestieTraceCharacter.currentSession = leftover
  -- Consent not yet decided (nil)
  env.QuestieTrace.settings.dataCollectionConsent = nil

  runtime.now = 150
  SendEvent(runtime, "PLAYER_LOGIN")

  -- Session should be discarded, not saved
  assert(#env.QuestieTraceCharacter.sessions == 0, "Recovered session must not be saved when consent is undecided")
  assert(env.QuestieTraceCharacter.currentSession == nil, "currentSession must be cleared")
  assert(runtime.core.GetCaptureState() == "idle", "State must be idle after discarding")
end

---@type string[] Files a share-reminder runtime needs on top of globals.lua.
local REMINDER_FILES = {
  "Modules/Localization/l10n.lua",
  "Modules/Localization/Translations/ExportReminder.lua",
  "Modules/Export/ExportReminder.lua",
}

---@param runtime TestRuntime
---@return string[] messages Captured chat output, appended to as reminders fire.
local function CaptureChat(runtime)
  ---@type string[]
  local messages = {}
  runtime.env.DEFAULT_CHAT_FRAME = {
    ---@param _ table
    ---@param message string
    AddMessage = function(_, message) messages[#messages + 1] = message end,
  }
  return messages
end

--- Save `count` sessions back to back through the real capture lifecycle.
---@param runtime TestRuntime
---@param count number
local function SaveSessions(runtime, count)
  for i = 1, count do
    runtime.core.StartCapture("session " .. i)
    RecordEvents(runtime, 1)
    runtime.core.SaveCapture()
  end
end

local function TestShareReminderNotDueWithoutSavedSessions()
  local runtime = NewRuntime(REMINDER_FILES)
  assert(runtime.core.IsShareDue() == false, "No saved sessions means nothing is shareable yet")

  -- A live, unsaved capture with no events yet is not in the export payload and must stay silent.
  runtime.core.StartCapture("live only")
  assert(runtime.core.IsShareDue() == false, "An unsaved live session with no events must not trigger a reminder")
end

local function TestShareReminderSuppressedAfterExportOpened()
  local runtime = NewRuntime(REMINDER_FILES)
  SaveSessions(runtime, 1)
  runtime.core.MarkExportOpened()
  assert(runtime.core.IsShareDue() == false, "Opening the export window must pause reminders")
end

--- Helper to set up a session with meaningful events
local function SetupShareableSession(runtime)
  runtime.core.StartCapture("test session")
  local session = runtime.env.QuestieTraceCharacter.currentSession
  session.events[#session.events + 1] = { t = 0, tp = 0, e = "QUEST_ACCEPTED", a = { n = 0 } }
  runtime.core.SaveCapture()
end

local function TestInnReminderNotDueBeforeOneHour()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  -- Player is in an inn from the start (simulate login in inn)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Wait 30 minutes - not enough
  AdvanceTo(runtime, 1800)
  assert(#messages == 0, "Must not remind before 1 hour of play, even in an inn")

  -- Wait until 1 hour - should fire now since we're in an inn
  AdvanceTo(runtime, 3600)
  assert(#messages == 1, "Must remind after 1 hour if already in an inn at login")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

local function TestInnReminderFiresWhenEnteringInnAfterOneHour()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  -- Player starts NOT in an inn
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play for 50 minutes, then enter inn - not enough
  AdvanceTo(runtime, 3000)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 0, "Must not remind if played less than 1 hour")

  -- Play for another 20 minutes (total 1h10m), then enter inn again
  AdvanceTo(runtime, 4200)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "Must remind when entering inn after 1+ hour of play")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

local function TestInnReminderFiresWhenEnteringInnBeforeOneHourAndStaying()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  -- Player starts NOT in an inn
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play for 50 minutes, then enter inn
  AdvanceTo(runtime, 3000)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 0, "Must not remind immediately when entering at 50 minutes")

  -- Stay in inn for 10 more minutes (total 1 hour) - timer should fire
  AdvanceTo(runtime, 3600)
  assert(#messages == 1, "Must remind at 1-hour mark while still in inn")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

local function TestInnReminderFiresOnZoneChangeToInn()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play for 1 hour
  AdvanceTo(runtime, 3600)

  -- Zone change into an inn (simulated via PLAYER_UPDATE_RESTING)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "Must remind on zone change into inn after 1+ hour")
end

local function TestInnReminderResetsAfterFiring()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 1 hour, enter inn -> reminder fires
  AdvanceTo(runtime, 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "First reminder must fire")

  -- Leave inn, play another hour, enter inn again -> second reminder
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  AdvanceTo(runtime, 7200)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 2, "Second reminder must fire after another hour of play")
end

local function TestInnReminderDoesNotFireWithoutShareableData()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)

  -- No sessions saved, no capture started (consent not granted)
  -- Simulate consent declined so no auto-start
  runtime.env.QuestieTrace.settings.dataCollectionConsent = false
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  AdvanceTo(runtime, 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 0, "Must not remind if there's no shareable data")
end

local function TestInnReminderPausedByExportWindow()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 1 hour, enter inn -> reminder fires
  AdvanceTo(runtime, 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "First reminder must fire")

  -- Open export window (marks last reminder time)
  runtime.core.MarkExportOpened()

  -- Leave inn, re-enter immediately - should not fire again
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "Must not remind again immediately after export window opened")

  -- Play another hour, enter inn -> should fire again
  AdvanceTo(runtime, 7200)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 2, "Must remind again after another hour of play post-export")
end

--- Test that leaving and re-entering an inn before the timer fires
--- cancels the old timer and schedules a fresh one (token validation).
--- Both timers target the same 1-hour mark, but only the latest executes.
local function TestInnReminderTokenInvalidatesStaleCallbacks()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 50 minutes, enter inn -> schedules timer for remaining 10 minutes (fires at 3600)
  AdvanceTo(runtime, 3000)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Leave inn after 5 minutes (at 55 min total) - increments token
  AdvanceTo(runtime, 3300)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Re-enter inn immediately (at 55 min) - new token, new timer also targets 3600
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Advance to 1-hour mark (3600) - BOTH timers fire, but token check allows only the fresh one
  AdvanceTo(runtime, 3600)
  assert(#messages == 1, "Only the fresh callback from re-entry must fire at 1-hour mark")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

--- Test multiple rapid inn re-entries before timer fires - only latest schedules.
--- All timers target the 1-hour mark; only the last entry's callback executes.
local function TestInnReminderMultipleReentriesBeforeTimer()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 50 minutes
  AdvanceTo(runtime, 3000)

  -- Enter inn (entry 1) -> timer for 10 min remaining (fires at 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Leave (51 min total)
  AdvanceTo(runtime, 3060)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Re-enter (entry 2) -> timer for 9 min remaining (fires at 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Leave (53 min total)
  AdvanceTo(runtime, 3180)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Re-enter (entry 3) -> timer for 7 min remaining (fires at 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")

  -- Advance to 1-hour mark (3600) - all three timers fire, but only the last executes
  AdvanceTo(runtime, 3600)
  assert(#messages == 1, "Only the latest inn entry's timer must fire at 1-hour mark")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

--- Test the bug where re-entering an inn after a reminder already fired
--- incorrectly calculates remaining time from sessionStart instead of lastReminderAt.
--- This causes negative remaining time and no timer is scheduled, so the next
--- reminder never fires.
local function TestInnReminderReentryAfterReminderUsesLastReminderAtBaseline()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 1 hour, enter inn -> reminder fires, lastReminderAt = 3600
  AdvanceTo(runtime, 3600)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "First reminder must fire at 1 hour")

  -- Leave inn at 1h30m (5400)
  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  AdvanceTo(runtime, 5400)

  -- Re-enter inn at 1h31m (5500) - only 1900s since last reminder
  -- Should schedule timer for 1700s remaining (to reach 3600s since last reminder)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 1, "Must not remind immediately on re-entry at 1h31m")

  -- Advance to 2 hours from session start (7200) = 3600s since last reminder
  -- Second reminder should fire
  AdvanceTo(runtime, 7200)
  assert(#messages == 2, "Second reminder must fire 1 hour after last reminder")
  assert(messages[2]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

--- Test that StartShareReminders() checks IsResting() immediately after registering
--- events, so that if the player is already in an inn (e.g., consent accepted while
--- in an inn), the inn logic runs and schedules the timer appropriately.
--- This covers the case where StartShareReminders is called from the consent dialog
--- Accept button while already in an inn, long after PLAYER_ENTERING_WORLD has fired.
local function TestInnReminderStartsWhenInInn()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  -- Disable consent so StartShareReminders is not auto-called on login
  runtime.env.QuestieTrace.settings.dataCollectionConsent = nil

  -- Simulate: PLAYER_LOGIN and PLAYER_ENTERING_WORLD already happened earlier
  -- Player is IN an inn at login time
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play for 50 minutes while in inn (no reminders started due to no consent)
  AdvanceTo(runtime, 3000)

  -- Player grants consent via dialog (calls StartShareReminders) while in inn
  -- This happens AFTER PLAYER_ENTERING_WORLD has already fired
  -- Do NOT send PLAYER_UPDATE_RESTING - player was already resting
  runtime.core.StartShareReminders()

  -- sessionStart is set to current time (3000) when StartShareReminders runs
  -- Timer should be scheduled for 1 hour from sessionStart (fires at 6600)
  assert(#messages == 0, "Must not remind immediately at 50 minutes")

  -- Advance to 1 hour after session start (6600) - timer should fire
  AdvanceTo(runtime, 6600)
  assert(#messages == 1, "Must remind 1 hour after session start while still in inn")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

--- Test that the timer callback re-arms itself if MarkExportOpened() updates
--- lastReminderAt while the timer is pending. Without re-arming, the reminder
--- would be lost because the timer fires, sees the updated lastReminderAt,
--- finds it's not due, and does nothing.
local function TestInnReminderTimerRearmsAfterExportWindowOpened()
  local runtime = NewRuntime(REMINDER_FILES)
  local messages = CaptureChat(runtime)
  SetupShareableSession(runtime)

  MockIsResting(runtime, false)
  SendEvent(runtime, "PLAYER_LOGIN")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")

  -- Play 50 minutes, enter inn -> schedules timer for remaining 10 minutes (fires at 3600)
  AdvanceTo(runtime, 3000)
  MockIsResting(runtime, true)
  SendEvent(runtime, "PLAYER_UPDATE_RESTING")
  assert(#messages == 0, "Must not remind immediately at 50 minutes")

  -- Open export window before timer fires (at 3500, 100s before 1-hour mark)
  -- This simulates user opening export window while timer is pending
  AdvanceTo(runtime, 3500)
  runtime.core.MarkExportOpened()

  -- After MarkExportOpened(), IsShareDue() must be false (lastReminderAt updated to now)
  assert(runtime.core.IsShareDue() == false, "IsShareDue must be false immediately after MarkExportOpened")

  -- Timer fires at 3600. It sees IsShareDue()==false and re-arms for 1 hour from MarkExportOpened (7100).
  AdvanceTo(runtime, 3600)
  assert(#messages == 0, "Must not remind at 3600 because export window was opened")

  -- Advance to 1 hour after export window (7100) - re-armed timer should fire
  AdvanceTo(runtime, 7100)
  assert(#messages == 1, "Must remind 1 hour after export window opened")
  assert(messages[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

--- Test that a fresh login (new runtime/addon load) resets sessionStart, so reminder
--- timing starts fresh. This ensures that if a player logs out and back in, the 1-hour
--- timer is based on the new session start, not the old one.
local function TestFreshLoginResetsSessionStart()
  -- First login session: play 50 minutes, enter inn
  local runtime1 = NewRuntime(REMINDER_FILES)
  local messages1 = CaptureChat(runtime1)
  SetupShareableSession(runtime1)

  MockIsResting(runtime1, false)
  SendEvent(runtime1, "PLAYER_LOGIN")
  SendEvent(runtime1, "PLAYER_ENTERING_WORLD")

  AdvanceTo(runtime1, 3000)
  MockIsResting(runtime1, true)
  SendEvent(runtime1, "PLAYER_UPDATE_RESTING")
  assert(#messages1 == 0, "Must not remind at 50 minutes in first session")

  -- Second login session (new addon load): simulate fresh login at virtual time 4000
  -- The new runtime gets a fresh InitReminderState call
  local runtime2 = NewRuntime(REMINDER_FILES)
  local messages2 = CaptureChat(runtime2)
  SetupShareableSession(runtime2)

  MockIsResting(runtime2, true) -- Player is in inn at login
  -- Set virtual time to 4000 to simulate 1000s passed since first login
  runtime2.now = 4000
  SendEvent(runtime2, "PLAYER_LOGIN")
  SendEvent(runtime2, "PLAYER_ENTERING_WORLD")

  -- sessionStart should be 4000 (current time), so timer fires at 7600
  AdvanceTo(runtime2, 7600)
  assert(#messages2 == 1, "Reminder must fire 1 hour after new sessionStart (at 7600)")
  assert(messages2[1]:find("|Hquestietrace:export|h", 1, true) ~= nil, "Reminder must have export link")
end

---@param runtime TestRuntime
---@param needle string
---@return boolean
local function WasPrinted(runtime, needle)
  for _, message in ipairs(runtime.printedMessages) do
    if message:find(needle, 1, true) then return true end
  end
  return false
end

local function TestConsentUndecidedShowsPromptAndDoesNotAutoStart()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  runtime.env.QuestieTrace.settings.dataCollectionConsent = nil

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(runtime.consentFrame.shown, "Consent dialog must be shown on first login when undecided")
  assert(not WasPrinted(runtime, "gameplay data is being collected"), "No reminder message should be printed while undecided")
  assert(runtime.core.GetCaptureState() == "idle", "Capture must not auto-start while consent is undecided")
end

local function TestConsentDeclinedBlocksEverything()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  runtime.env.QuestieTrace.settings.dataCollectionConsent = false

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(not runtime.consentFrame.shown, "Consent dialog must not be shown again once declined")
  assert(not WasPrinted(runtime, "gameplay data is being collected"), "No reminder message should be printed when consent is declined")
  assert(runtime.core.GetCaptureState() == "idle", "Capture must not auto-start when consent is declined")

  runtime.core.StartCapture("manual attempt")
  assert(runtime.core.GetCaptureState() == "idle", "Manual /qlt start must also be blocked when consent is declined")
end

local function TestConsentAcceptedPrintsReminderAndAllowsAutoStart()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.env.QuestieTrace.settings.dataCollectionConsent = true

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(not runtime.consentFrame.shown, "Consent dialog must not be shown once already accepted")
  assert(WasPrinted(runtime, "gameplay data is being collected"), "A reminder message must be printed every login once consented")
  assert(runtime.core.GetCaptureState() == "running", "Capture must auto-start when consent is granted")
end

local function TestDecliningConsentStopsAndDiscardsActiveCapture()
  local runtime = NewRuntime({})
  runtime.env.QuestieTrace.settings.dataCollectionConsent = true
  runtime.core.StartCapture("in progress")
  assert(runtime.core.GetCaptureState() == "running", "Precondition: capture must be running before declining")

  runtime.core.ShowConsentPrompt()
  runtime.consentFrame.DeclineButton:OnClick()

  assert(not runtime.consentFrame.shown, "No must close the consent dialog")
  assert(runtime.env.QuestieTraceCharacter.currentSession == nil, "Declining must remove the live SavedVariables reference")
  assert(runtime.env.QuestieTrace.settings.dataCollectionConsent == false, "Consent flag must be recorded as declined")
  assert(runtime.core.GetCaptureState() == "idle", "Declining consent must stop and discard any active capture")
  assert(#runtime.env.QuestieTraceCharacter.sessions == 0, "Declining consent must not save the discarded capture")
end

local function TestConsentAcceptImmediatelyStartsCapture()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.env.QuestieTrace.settings.dataCollectionConsent = nil

  runtime.core.ShowConsentPrompt()
  runtime.consentFrame.AcceptButton:OnClick()

  assert(not runtime.consentFrame.shown, "Yes must close the consent dialog")
  assert(runtime.env.QuestieTrace.settings.dataCollectionConsent == true, "Consent flag must be set to true")
  assert(runtime.core.GetCaptureState() == "running", "Capture must start immediately when consent is accepted")
end

local function TestSettingsPanelIsRegisteredOnLoginAfterSavedVariables()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua", "Modules/Settings.lua" })
  local env = runtime.env
  local registered = {}
  MockIsResting(runtime, false)
  env.Settings = {
    VarType = { Boolean = "boolean" },
    RegisterVerticalLayoutCategory = function(name) return { name = name } end,
    RegisterProxySetting = function(_, _, _, _, _, getValue) registered.getValue = getValue return {} end,
    CreateCheckbox = function() end,
    RegisterAddOnCategory = function(category) registered.category = category end,
  }
  assert(registered.category == nil, "The settings panel must not be registered before login")

  SendEvent(runtime, "PLAYER_LOGIN")

  assert(registered.category and registered.category.name == "QuestieTrace", "The settings panel must be registered on login")
  assert(registered.getValue() == true, "The checkbox must reflect the saved consent")
end

local function TestConsentPromptReopensWithoutChangingConsent()
  local runtime = NewRuntime({})
  runtime.env.QuestieTrace.settings.dataCollectionConsent = false
  local frame = runtime.consentFrame

  runtime.core.ShowConsentPrompt()
  assert(frame.shown, "The prompt must reopen even after consent was declined")
  assert(frame.AcceptButton.text == "Yes" and frame.DeclineButton.text == "No", "Both choices must be labeled")
  assert(frame.Text.text:find("Help improve Questie", 1, true), "The dialog must display the consent explanation")
  assert(frame.height == 162, "Dialog height must include wrapped text, button height, and original popup padding")
  frame:Hide()
  runtime.core.ShowConsentPrompt()

  assert(frame.shown, "The same dialog must be reusable")
  assert(runtime.env.QuestieTrace.settings.dataCollectionConsent == false, "Opening or hiding must not grant consent")
  assert(runtime.core.GetCaptureState() == "idle", "Opening or hiding must not start capture")
end

local function TestDialogUsesModernAssetsWhenAvailable()
  local runtime = NewRuntime({})
  local env, frame = runtime.env, runtime.consentFrame
  env.C_Texture = { GetAtlasInfo = function() return {} end }
  env.UserScaledFontGameHighlight = {}
  env.UserScaledFontGameNormal = {}
  env.UserScaledFontGameDisable = {}

  frame:OnLoad()

  assert(frame.Background.atlas == "UI-DialogBox-Background-Dark", "Use the original popup background")
  assert(frame.Border.atlas == "UI-DiamondDialogBox-Border", "Use the original popup border")
  assert(frame.Background.shown and frame.Border.shown and frame.backdrop == nil, "Do not draw a fallback behind modern art")
  assert(frame.Text.font == env.UserScaledFontGameHighlight, "Use the client's user-scaled body font")
  assert(frame.AcceptButton.normalFont == env.UserScaledFontGameNormal, "Use the client's user-scaled button font")
  assert(frame.DeclineButton.disabledFont == env.UserScaledFontGameDisable, "Use the client's disabled font")
end

local function TestDialogFallsBackWhenAnAtlasIsMissing()
  local runtime = NewRuntime({})
  local env, frame = runtime.env, runtime.consentFrame
  env.C_Texture = { GetAtlasInfo = function(atlas)
    if atlas == "UI-DialogBox-Background-Dark" then return {} end
  end }

  frame:OnLoad()

  assert(frame.backdrop == env.BACKDROP_DIALOG_32_32, "Older clients need the standard backdrop")
  assert(not frame.Background.shown and not frame.Border.shown, "Do not display incomplete modern art")
  assert(frame.Text.font == env.GameFontHighlight, "Older clients need the standard body font")
  assert(frame.AcceptButton.normalFont == env.GameFontNormal, "Older clients need the standard button font")
end

local function TestDialogFitsLongLabelsAndWrappedText()
  local runtime = NewRuntime({})
  local frame = runtime.consentFrame
  frame.Text.stringHeight = 200
  frame.AcceptButton.textWidth = 230
  frame.AcceptButton.Text.stringHeight = 24

  runtime.core.ShowConsentPrompt()

  assert(frame.AcceptButton.width == 250 and frame.DeclineButton.width == 250, "Both buttons must fit the longest label")
  assert(frame.AcceptButton.height == 32 and frame.DeclineButton.height == 32, "Buttons must fit taller fonts")
  assert(frame.width == 542, "Widen the dialog to fit both buttons, their gap, and side margins")
  assert(frame.height == 273, "Fit wrapped body text, buttons, and vertical spacing")
end

local function TestAcceptingConsentPreservesActiveCapture()
  local runtime = NewRuntime({ "Modules/Export/ExportReminder.lua" })
  MockIsResting(runtime, false)
  runtime.core.StartCapture("in progress")
  local session = Session(runtime)

  runtime.core.ShowConsentPrompt()
  runtime.consentFrame.AcceptButton:OnClick()

  assert(not runtime.consentFrame.shown, "Accepting an already granted consent must close the dialog")
  assert(Session(runtime) == session, "Accepting again must preserve the active capture")
end

---------------------------------------------------------------------------
-- Privacy tests
---------------------------------------------------------------------------

local function TestParseGUIDKindClassifiesPrefixes()
  local runtime = NewRuntime({})
  local Core = runtime.core

  assert(Core.ParseGUIDKind("Player-4618-0053656F") == "player", "Player- prefix must classify as player")
  assert(Core.ParseGUIDKind("Creature-0-6783-1-269-2980-00002C50D7") == "npc", "Creature- prefix must classify as npc")
  assert(Core.ParseGUIDKind("Pet-0-6783-1-269-2980-00002C50D7") == "npc", "Pet- prefix must classify as npc")
  assert(Core.ParseGUIDKind("Vehicle-0-6783-1-269-2980-00002C50D7") == "npc", "Vehicle- prefix must classify as npc")
  assert(Core.ParseGUIDKind("GameObject-0-6783-1-269-2980-00002C50D7") == "object", "GameObject- prefix must classify as object")
  assert(Core.ParseGUIDKind("Item-4-0-000012") == "item", "Item- prefix must classify as item")
  assert(Core.ParseGUIDKind("Nonsense-guid") == nil, "Unrecognized GUID prefixes must classify as nil")
  assert(Core.ParseGUIDKind(nil) == nil, "nil guid must classify as nil")

  assert(Core.IsPlayerGUID("Player-4618-0053656F") == true, "IsPlayerGUID must detect player GUIDs")
  assert(Core.IsPlayerGUID("Creature-0-6783-1-269-2980-00002C50D7") == false, "IsPlayerGUID must not flag npc GUIDs")
end

local function TestSanitizeTextRedactsLocalPlayerName()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function(token)
    if token == "player" then return "Cruxdruid" end
    return nil
  end

  local sanitized = runtime.core.SanitizeText("Greetings, Cruxdruid, and welcome to Camp Narache.")
  assert(sanitized == "Greetings, <name>, and welcome to Camp Narache.",
    "Local player's own name must be redacted: " .. tostring(sanitized))
  assert(not sanitized:find("Cruxdruid", 1, true), "Sanitized text must not contain the raw player name")
end

local function TestSanitizeTextRedactsGroupRosterNames()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function(token)
    if token == "player" then return "Cruxdruid" end
    if token == "party1" then return "Alice" end
    if token == "party2" then return "Bob" end
    return nil
  end
  runtime.env.IsInGroup = function() return true end
  runtime.env.IsInRaid = function() return false end

  local sanitized = runtime.core.SanitizeText("Alice and Bob and Cruxdruid enter the dungeon.")
  assert(sanitized == "<name> and <name> and <name> enter the dungeon.",
    "Party roster names must be redacted: " .. tostring(sanitized))
end

local function TestSanitizeTextLeavesUnrelatedTextAlone()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function() return nil end

  local text = "Your reputation with Timbermaw Hold has very slightly increased."
  assert(runtime.core.SanitizeText(text) == text, "Text without known player names must be left untouched")
  assert(runtime.core.SanitizeText(nil) == nil, "Non-string input must be returned unchanged")
  assert(runtime.core.SanitizeText("") == "", "Empty string must be returned unchanged")
end

local function TestSanitizeChatMsgArgsStripsNamesAndGuid()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function() return nil end

  -- CHAT_MSG_LOOT signature: text, playerName, languageName, channelName,
  -- playerName2, specialFlags, zoneChannelID, channelIndex, channelBaseName,
  -- languageID, lineID, guid, bnSenderID, isMobile, isSubtitle,
  -- hideSenderInLetterbox, supressRaidIcons
  local args = runtime.core.PackArgs(
    "Grimtotem receives loot: [Plainstrider Feather].", "Grimtotem", "", "",
    "", "", 0, 0, "", 0, 1, "Player-4618-0053656F", 0, false, false, false, false
  )

  local sanitized = runtime.core.SanitizeChatMsgArgs(args)

  assert(sanitized[1] == "<name> receives loot: [Plainstrider Feather].",
    "Message text must have the player's name redacted: " .. tostring(sanitized[1]))
  assert(sanitized[2] == nil, "playerName arg must be discarded")
  assert(sanitized[5] == nil, "playerName2 arg must be discarded")
  assert(sanitized[12] == nil, "Player guid arg must be discarded")
  assert(sanitized[11] == 1, "Unrelated args (lineID) must be preserved")
  assert(args[2] == "Grimtotem", "The original PackedArgs must not be mutated")
end

local function TestSanitizeChatMsgArgsPreservesNonPlayerGuid()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function() return nil end

  local args = runtime.core.PackArgs(
    "You loot 4 Copper", "Cruxdruid", "", "", "", "", 0, 0, "", 0, 1,
    "Creature-0-6783-1-269-2980-00002C50D7", 0, false, false, false, false
  )

  local sanitized = runtime.core.SanitizeChatMsgArgs(args)
  assert(sanitized[12] == "Creature-0-6783-1-269-2980-00002C50D7", "Non-player guid must be preserved")
end

local function TestChatMsgLootEventIsSanitizedInSession()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function() return nil end
  runtime.core.StartCapture("chat loot sanitize")

  runtime.frame.OnEvent(
    runtime.frame, "CHAT_MSG_LOOT",
    "Grimtotem receives loot: [Plainstrider Feather].", "Grimtotem", "", "",
    "", "", 0, 0, "", 0, 1, "Player-4618-0053656F", 0, false, false, false, false
  )

  local session = Session(runtime)
  local recorded = session.events[#session.events]
  assert(recorded.e == "CHAT_MSG_LOOT", "Precondition: last event must be CHAT_MSG_LOOT")
  assert(recorded.a[1] == "<name> receives loot: [Plainstrider Feather].",
    "Recorded event text must be sanitized: " .. tostring(recorded.a[1]))
  assert(recorded.a[2] == nil, "Recorded playerName must be scrubbed")
  assert(recorded.a[12] == nil, "Recorded guid must be scrubbed")
end

local function TestUnitInteractionSkipsPlayerTarget()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  runtime.env.UnitGUID = function(token)
    if token == "target" then return "Player-4620-00572164" end
    return nil
  end
  runtime.env.UnitName = function(token)
    if token == "target" then return "SomeOtherPlayer", nil end
    return nil
  end

  runtime.core.StartCapture("unit interaction privacy")
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")

  local session = Session(runtime)
  local guidStream = session.functions.UnitGUID.target
  local nameStream = session.functions.UnitName.target
  assert(#guidStream == 1 and guidStream[1].v == nil, "A player target's GUID must never be recorded")
  assert(#nameStream == 1 and nameStream[1].v.n == 2 and nameStream[1].v[1] == nil, "A player target's name must never be recorded")
end

local function TestUnitInteractionRecordsNpcTarget()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  runtime.env.UnitGUID = function(token)
    if token == "target" then return "Creature-0-6783-1-269-2980-00002C50D7" end
    return nil
  end
  runtime.env.UnitName = function(token)
    if token == "target" then return "Plainstrider", nil end
    return nil
  end

  runtime.core.StartCapture("unit interaction npc")
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")

  local session = Session(runtime)
  local guidStream = session.functions.UnitGUID.target
  local nameStream = session.functions.UnitName.target
  assert(#guidStream == 1 and guidStream[1].v == "Creature-0-6783-1-269-2980-00002C50D7",
    "NPC target GUID must still be recorded")
  assert(#nameStream == 1 and nameStream[1].v[1] == "Plainstrider", "NPC target name must still be recorded")
end

local function TestLootSkipsPlayerSourcedGuid()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function() return "Player-4620-00572164", 1 end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot privacy")
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  local sourceStream = session.functions.GetLootSourceInfo[1]
  assert(sourceStream == nil or #sourceStream == 0, "A player-sourced loot GUID must never be recorded")
end

local function TestLootRecordsNpcSourcedGuid()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function() return "Creature-0-6783-1-269-2980-00002C50D7", 1 end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot npc source")
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  local sourceStream = session.functions.GetLootSourceInfo[1]
  assert(sourceStream and #sourceStream == 1 and sourceStream[1].v[1] == "Creature-0-6783-1-269-2980-00002C50D7",
    "An npc-sourced loot GUID must be recorded")
end

local function TestLootKeepsUnchangedCorrelatedSamples()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function() return "Creature-0-6783-1-269-2980-00002C50D7", 1 end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot repeated samples")
  SendEvent(runtime, "LOOT_READY")
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  assert(#session.functions.GetLootSourceInfo[1] == 2, "Every successful source probe must be retained for timestamp correlation")
  assert(#session.functions.GetLootSlotLink[1] == 2, "Every successful link probe must be retained for timestamp correlation")
end

local function TestLootAllowsMultiPairAllNpcSourceTuple()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function()
    return "Creature-0-6783-1-269-2980-00002C50D7", 1, "Creature-0-6783-1-269-2981-00002C50D7", 1
  end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot multi npc source")
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  local sourceStream = session.functions.GetLootSourceInfo[1]
  assert(sourceStream and #sourceStream == 1 and sourceStream[1].v.n == 4,
    "A multi-pair source tuple with only npc guids must be recorded in full")
end

local function TestLootSkipsMultiPairSourceTupleWithAnyPlayerGuid()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function()
    return "Creature-0-6783-1-269-2980-00002C50D7", 1, "Player-4620-00572164", 1
  end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot mixed source with player")
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  local sourceStream = session.functions.GetLootSourceInfo[1]
  assert(sourceStream == nil or #sourceStream == 0,
    "A source tuple must be discarded entirely if any entry is a player guid, even alongside an npc entry")
end

local function TestLootSkipsUnrecognizedGuidKind()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function() return "Corpse-0-6783-1-269-2980-00002C50D7", 1 end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end

  runtime.core.StartCapture("loot unrecognized guid kind")
  SendEvent(runtime, "LOOT_READY")

  local session = Session(runtime)
  local sourceStream = session.functions.GetLootSourceInfo[1]
  assert(sourceStream == nil or #sourceStream == 0,
    "An unrecognized (non npc/object/item) guid kind must be discarded, not just player guids")
end

---@type table<string, any> A table, because a Lua chunk can have 200 local variables at most
local lootNameTests = {}

---@class LootNameRuntime : TestRuntime
---@field askedGUIDs string[] GUIDs UnitNameFromGUID was called with
---@field Loot fun(...: any) Open a loot window whose one slot comes from these (guid, quantity) pairs

---The loot tracker on a client that can name loot sources.
---@param nameOf fun(guid: string): any, any Answer of UnitNameFromGUID
---@return LootNameRuntime
function lootNameTests.NewRuntime(nameOf)
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" }) --[[@as LootNameRuntime]]
  local env = runtime.env
  local source = {}
  runtime.askedGUIDs = {}
  env.UNKNOWNOBJECT = "Unknown"
  env.UnitNameFromGUID = function(guid)
    runtime.askedGUIDs[#runtime.askedGUIDs + 1] = guid
    return nameOf(guid)
  end
  env.GetNumLootItems = function() return 1 end
  env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  env.GetLootSourceInfo = function() return unpack(source) end
  env.GetLootSlotLink = function() return "itemlink" end
  env.GetLootSlotType = function() return 1 end

  function runtime.Loot(...)
    source = { ... }
    AdvanceTo(runtime, runtime.now + 1)
    SendEvent(runtime, "LOOT_READY")
  end
  return runtime
end

lootNameTests.TIN_VEIN = "GameObject-0-16238-0-6333134-1732-D3E657B427"
lootNameTests.COPPER_VEIN = "GameObject-0-49128-0-2908872-1731-4E32DF1B98"

function lootNameTests.LootedObjectIsNamed()
  local runtime = lootNameTests.NewRuntime(function(guid) return guid == lootNameTests.TIN_VEIN and "Tin Vein" or "Copper Vein", "SomeRealm" end)
  runtime.core.StartCapture("looted objects")

  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  runtime.Loot(lootNameTests.COPPER_VEIN, 1)

  local names = Session(runtime).functions.UnitNameFromGUID --[[@as table<string, FunctionStreamEntry[]>]]
  assert(#names[lootNameTests.TIN_VEIN] == 1 and names[lootNameTests.TIN_VEIN][1].v.n == 1 and names[lootNameTests.TIN_VEIN][1].v[1] == "Tin Vein" and names[lootNameTests.TIN_VEIN][1].v[2] == nil,
    "The first object must be named by its GUID, without a realm")
  assert(names[lootNameTests.TIN_VEIN][1].t == 1, "The name must have the time it was read")
  assert(names[lootNameTests.COPPER_VEIN][1].v[1] == "Copper Vein", "Another object must have its own name")
end

function lootNameTests.LootedObjectIsNamedOnce()
  local runtime = lootNameTests.NewRuntime(function() return "Tin Vein", "" end)
  runtime.core.StartCapture("repeated loot")

  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  SendEvent(runtime, "LOOT_CLOSED")

  local names = Session(runtime).functions.UnitNameFromGUID
  assert(#names[lootNameTests.TIN_VEIN] == 1, "A known name must not be recorded again")
  assert(#runtime.askedGUIDs == 1, "A known name must not be read again, got " .. #runtime.askedGUIDs .. " reads")
end

function lootNameTests.LootedObjectIsNamedAgainInTheNextCapture()
  local runtime = lootNameTests.NewRuntime(function() return "Tin Vein", "" end)
  runtime.core.StartCapture("first capture")
  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  runtime.core.StopCapture()
  runtime.core.StartCapture("second capture")
  runtime.Loot(lootNameTests.TIN_VEIN, 1)

  assert(Session(runtime).functions.UnitNameFromGUID[lootNameTests.TIN_VEIN], "The second capture must not rely on the first one's names")
  assert(#runtime.askedGUIDs == 2, "The name must be read again, got " .. #runtime.askedGUIDs .. " reads")
end

function lootNameTests.OnlyObjectsAreNamed()
  -- Asking for a name is what could bring a player's back, so it is the call that is asserted, not just the result.
  local runtime = lootNameTests.NewRuntime(function() return "Somebody", "SomeRealm" end)
  runtime.core.StartCapture("other sources")

  runtime.Loot("Player-4620-00572164", 1)
  runtime.Loot("Creature-0-6783-1-269-2980-00002C50D7", 1)
  runtime.Loot("Vehicle-0-6783-1-269-2980-00002C50D7", 1)
  runtime.Loot("Pet-0-4234-0-6610-165189-0202F859E9", 1)
  runtime.Loot("Item-4620-0-4000000A369860E1", 1)
  runtime.Loot("Corpse-0-6783-1-269-2980-00002C50D7", 1)
  runtime.Loot("BNetAccount-0-000000000016", 1)
  runtime.Loot(nil)
  runtime.Loot(lootNameTests.TIN_VEIN, 1, "Player-4620-00572164", 1)

  assert(#runtime.askedGUIDs == 0, "UnitNameFromGUID must only be asked about objects, asked about " .. tostring(runtime.askedGUIDs[1]))
  assert(next(Session(runtime).functions.UnitNameFromGUID) == nil, "No name must be recorded")
end

function lootNameTests.EveryObjectOfASharedLootIsNamed()
  local runtime = lootNameTests.NewRuntime(function(guid) return guid == lootNameTests.TIN_VEIN and "Tin Vein" or "Copper Vein", "" end)
  runtime.core.StartCapture("shared loot")

  runtime.Loot("Creature-0-6783-1-269-2980-00002C50D7", 1, lootNameTests.TIN_VEIN, 1, lootNameTests.COPPER_VEIN, 2)

  local names = Session(runtime).functions.UnitNameFromGUID
  assert(names[lootNameTests.TIN_VEIN] and names[lootNameTests.COPPER_VEIN], "Each object of one slot must be named")
  assert(names["Creature-0-6783-1-269-2980-00002C50D7"] == nil, "The creature must not be named")
end

function lootNameTests.UnreadableNamesAreSkippedAndReadLater()
  local answer, isSecret
  local runtime = lootNameTests.NewRuntime(function() return answer, "" end)
  runtime.env.issecretvalue = function(value) return isSecret and value == answer end
  runtime.core.StartCapture("unreadable names")
  local names = Session(runtime).functions.UnitNameFromGUID

  answer, isSecret = "Tin Vein", true
  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  assert(names[lootNameTests.TIN_VEIN] == nil, "A secret name must not be recorded")
  isSecret = false
  for _, unusable in ipairs({ "Unknown", "", 42, false }) do
    answer = unusable
    runtime.Loot(lootNameTests.TIN_VEIN, 1)
    assert(names[lootNameTests.TIN_VEIN] == nil, "Must not be recorded: " .. tostring(unusable))
  end

  answer = "Tin Vein"
  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  assert(names[lootNameTests.TIN_VEIN][1].v[1] == "Tin Vein", "A readable name must be recorded on a later loot")
end

function lootNameTests.PlayerNamesInObjectNamesAreRedacted()
  local runtime = lootNameTests.NewRuntime(function() return "Cruxdruid's Chest", "" end)
  runtime.env.UnitName = function(token) if token == "player" then return "Cruxdruid" end end
  runtime.core.StartCapture("player-made object")

  runtime.Loot(lootNameTests.TIN_VEIN, 1)

  assert(Session(runtime).functions.UnitNameFromGUID[lootNameTests.TIN_VEIN][1].v[1] == "<name>'s Chest", "The player's name must be redacted")
end

function lootNameTests.ClientsWithoutTheApiRecordTheSameAsBefore()
  local runtime = lootNameTests.NewRuntime(function() return "Tin Vein", "" end)
  runtime.env.UnitNameFromGUID = nil
  runtime.core.StartCapture("no api")

  runtime.Loot(lootNameTests.TIN_VEIN, 1)

  local functions = Session(runtime).functions
  assert(functions.UnitNameFromGUID == nil, "No stream must be created")
  assert(functions.GetLootSourceInfo[1][1].v[1] == lootNameTests.TIN_VEIN, "The loot itself must still be recorded")
end

function lootNameTests.AnErroringApiDoesNotLoseTheLoot()
  local runtime = lootNameTests.NewRuntime(function() error("restricted") end)
  runtime.core.StartCapture("erroring api")

  runtime.Loot(lootNameTests.TIN_VEIN, 1)

  local functions = Session(runtime).functions
  assert(functions.GetLootSlotLink[1][1].v == "itemlink", "The rest of the loot must be recorded")
  assert(next(functions.UnitNameFromGUID) == nil, "No name must be recorded")
end

---@type table<string, any> A table, because a Lua chunk can have 200 local variables at most
local npcLookupTests = {}

---@class NpcLookupRuntime : LootNameRuntime
---@field inInstance boolean Whether the player is inside a dungeon
---@field answer any What C_TooltipInfo.GetHyperlink returns as the first line's text
---@field asked string[] Links C_TooltipInfo.GetHyperlink was called with
---@field askedAt number[] The time of each call in asked
---@field LoadingScreen fun() A loading screen ends
---@field Leave fun() Leave the instance: a loading screen ends outside it

npcLookupTests.CREATURE = "Creature-0-3065-12636559-263390-0000A1B2C3"
npcLookupTests.OTHER_CREATURE = "Creature-0-3065-12636559-263389-0000A1B2C4"

---The loot tracker inside a dungeon, where the client hides unit names.
---@return NpcLookupRuntime
function npcLookupTests.NewRuntime()
  local runtime = lootNameTests.NewRuntime(function() return nil end) --[[@as NpcLookupRuntime]]
  runtime.inInstance = true
  runtime.answer = "Tormented Soul"
  runtime.asked = {}
  runtime.env.IsInInstance = function() return runtime.inInstance, runtime.inInstance and "party" or "none" end
  runtime.askedAt = {}
  runtime.env.C_TooltipInfo = {
    GetHyperlink = function(link)
      runtime.asked[#runtime.asked + 1] = link
      runtime.askedAt[#runtime.askedAt + 1] = runtime.now
      return { lines = { { leftText = runtime.answer } } }
    end,
  }

  function runtime.LoadingScreen()
    for _, frame in ipairs(runtime.frames) do
      if frame.registered.PLAYER_ENTERING_WORLD then frame.OnEvent(frame, "PLAYER_ENTERING_WORLD") end
    end
  end

  function runtime.Leave()
    runtime.inInstance = false
    runtime.LoadingScreen()
  end
  return runtime
end

function npcLookupTests.NamesALootedNpcAfterLeavingTheInstance()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("dungeon loot")

  runtime.Loot(npcLookupTests.CREATURE, 1)
  AdvanceTo(runtime, runtime.now + 20)
  runtime.LoadingScreen()
  AdvanceTo(runtime, runtime.now + 20)
  assert(#runtime.asked == 0, "Nothing must be asked while the player is inside the instance, also after a loading screen")
  assert(#runtime.timers == 0, "Nothing must be scheduled while the player is inside the instance")

  runtime.Leave()
  local leftAt = runtime.now
  AdvanceTo(runtime, leftAt + 2.9)
  assert(#runtime.asked == 0, "The lookups must wait for the client to settle after the loading screen")
  AdvanceTo(runtime, leftAt + 20)

  assert(runtime.asked[1] == "unit:Creature-0-0-0-0-263390-0000000000", "The NPC must be asked for by ID, got " .. tostring(runtime.asked[1]))
  local entry = Session(runtime).functions.NpcLookup[263390][1]
  assert(entry.v == "Tormented Soul", "The name must be recorded")
  assert(entry.t >= leftAt + 3 and entry.t <= leftAt + 20, "The name must have the time it was read")
end

function npcLookupTests.IgnoresNpcsLootedOutsideInstances()
  local runtime = npcLookupTests.NewRuntime()
  runtime.inInstance = false
  runtime.core.StartCapture("open world loot")

  runtime.Loot(npcLookupTests.CREATURE, 1)
  AdvanceTo(runtime, runtime.now + 20)

  assert(#runtime.asked == 0, "A name that unit tokens can read must not be looked up")
  assert(next(Session(runtime).functions.NpcLookup) == nil, "No name must be recorded")
end

function npcLookupTests.OnlyLooksUpCreaturesAndVehicles()
  -- Only the link is built from an ID, so the assertion is on what was asked.
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("other sources")

  runtime.Loot("Player-4620-00572164", 1)
  runtime.Loot("Pet-0-4234-0-6610-165189-0202F859E9", 1)
  runtime.Loot(lootNameTests.TIN_VEIN, 1)
  runtime.Loot("Item-4620-0-4000000A369860E1", 1)
  runtime.Loot("Corpse-0-6783-1-269-2980-00002C50D7", 1)
  runtime.Loot(nil)
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 20)

  assert(#runtime.asked == 1 and runtime.asked[1]:find("263390", 1, true), "Only the creature must be looked up, asked " .. #runtime.asked)
  runtime.inInstance = true
  runtime.Loot("Vehicle-0-6783-1-269-2980-00002C50D7", 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 20)
  assert(runtime.asked[2] == "unit:Creature-0-0-0-0-2980-0000000000", "A vehicle must be looked up by its ID")
end

function npcLookupTests.LooksUpEachNpcOnce()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("repeated loot")

  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Loot(npcLookupTests.OTHER_CREATURE, 1, npcLookupTests.CREATURE, 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 20)
  runtime.inInstance = true
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 20)

  assert(#runtime.asked == 2, "Each NPC must be looked up once, got " .. #runtime.asked)
  local names = Session(runtime).functions.NpcLookup
  assert(#names[263390] == 1 and #names[263389] == 1, "Each name must be recorded once")
end

function npcLookupTests.SpacesTheLookups()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("many npcs")

  for id = 1, 10 do runtime.Loot("Creature-0-3065-12636559-" .. id .. "-0000A1B2C3", 1) end
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 10)

  assert(#runtime.askedAt == 10, "Every NPC must be looked up, got " .. #runtime.askedAt)
  for i = 2, #runtime.askedAt do
    local gap = runtime.askedAt[i] - runtime.askedAt[i - 1]
    assert(math.abs(gap - 0.5) < 0.001, "Lookups must be 0.5 seconds apart, got " .. gap)
  end
end

function npcLookupTests.AsksAgainWhenTheAnswerIsEmptyOrHidden()
  local runtime = npcLookupTests.NewRuntime()
  runtime.env.issecretvalue = function(value) return value == "hidden" end
  runtime.core.StartCapture("unreadable answers")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()

  local leftAt = runtime.now
  for i, unusable in ipairs({ "", "hidden" }) do
    runtime.answer = unusable
    AdvanceTo(runtime, leftAt + 3 + (i - 1) * 0.5)
  end
  assert(#runtime.asked == 2, "The NPC must be asked again, got " .. #runtime.asked)
  assert(Session(runtime).functions.NpcLookup[263390] == nil, "An empty or secret name must not be recorded")

  runtime.answer = "Tormented Soul"
  AdvanceTo(runtime, runtime.now + 10)
  assert(Session(runtime).functions.NpcLookup[263390][1].v == "Tormented Soul", "A readable name must be recorded on a later try")
end

function npcLookupTests.GivesUpOnAnNpcTheClientDoesNotKnow()
  local runtime = npcLookupTests.NewRuntime()
  runtime.answer = ""
  runtime.core.StartCapture("unknown npc")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()

  AdvanceTo(runtime, runtime.now + 100)

  assert(#runtime.asked == 5, "An NPC must be asked for 5 times at most, got " .. #runtime.asked)
  assert(Session(runtime).functions.NpcLookup[263390] == nil, "No name must be recorded")
end

function npcLookupTests.StopsWhenTheCaptureStops()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("stopped")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.core.StopCapture()
  runtime.Leave()

  AdvanceTo(runtime, runtime.now + 20)
  assert(#runtime.asked == 0, "A stopped capture must not look anything up")

  runtime.core.StartCapture("next")
  AdvanceTo(runtime, runtime.now + 20)
  assert(#runtime.asked == 0, "The next capture must not inherit the queue")

  runtime.inInstance = true
  runtime.Loot(npcLookupTests.OTHER_CREATURE, 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 20)
  assert(#runtime.asked == 1 and runtime.asked[1]:find("263389", 1, true), "The next capture must look up its own NPCs")
end

function npcLookupTests.IgnoresAPendingLookupOfAnEarlierCapture()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("first")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()
  runtime.core.StopCapture()
  runtime.core.StartCapture("second")
  runtime.inInstance = true
  runtime.Loot(npcLookupTests.OTHER_CREATURE, 1)
  runtime.Leave()

  AdvanceTo(runtime, runtime.now + 2.9)
  assert(#runtime.asked == 0, "The timer of the first capture must not start the lookups of the second")
  AdvanceTo(runtime, runtime.now + 20)
  assert(#runtime.asked == 1 and runtime.asked[1]:find("263389", 1, true), "Only the second capture's NPC must be looked up")
  assert(next(Session(runtime).functions.NpcLookup, nil) == 263389, "Only the second capture's NPC must be recorded")
end

function npcLookupTests.WaitsAfterEveryExit()
  local runtime = npcLookupTests.NewRuntime()
  runtime.core.StartCapture("two exits")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()
  AdvanceTo(runtime, runtime.now + 2)
  runtime.inInstance = true
  runtime.LoadingScreen()
  runtime.Leave()
  local leftAt = runtime.now

  AdvanceTo(runtime, leftAt + 2.9)
  assert(#runtime.asked == 0, "The delay must restart with the second exit")
  AdvanceTo(runtime, leftAt + 3.1)
  assert(#runtime.asked == 1, "The NPC must be looked up after the second delay, got " .. #runtime.asked)
end

function npcLookupTests.RedactsPlayerNamesInTheName()
  local runtime = npcLookupTests.NewRuntime()
  runtime.answer = "Cruxdruid's Spirit"
  runtime.env.UnitName = function(token) if token == "player" then return "Cruxdruid" end end
  runtime.core.StartCapture("player name")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()

  AdvanceTo(runtime, runtime.now + 10)

  assert(Session(runtime).functions.NpcLookup[263390][1].v == "<name>'s Spirit", "The player's name must be redacted")
end

function npcLookupTests.ClientsWithoutTheApiRecordNothing()
  local runtime = npcLookupTests.NewRuntime()
  runtime.env.C_TooltipInfo = nil
  runtime.core.StartCapture("no api")
  runtime.Loot(npcLookupTests.CREATURE, 1)
  runtime.Leave()

  AdvanceTo(runtime, runtime.now + 10)

  local functions = Session(runtime).functions
  assert(functions.NpcLookup == nil, "No stream must exist without the API")
  assert(functions.GetLootSourceInfo[1][1].v[1] == npcLookupTests.CREATURE, "The loot itself must still be recorded")
end

---@type table<string, any> A table, because a Lua chunk can have 200 local variables at most
local objectCastTests = {
  OPENING = 6247, MINING = 3564, HERBALISM = 2366, HEAL = 2061, ARCANE_INTELLECT = 1459, TERMITE_BARREL = 18952,
}

---@class ObjectCastRuntime : TestRuntime
---@field Cast fun(spellID: any, target: any, unit: any?) Fire UNIT_SPELLCAST_SENT a second later

---The object cast tracker with the generated spell list.
---@return ObjectCastRuntime
function objectCastTests.NewRuntime()
  local runtime = NewRuntime({ "Modules/ObjectSpells.lua", "Modules/Trackers/ObjectCast.lua" }) --[[@as ObjectCastRuntime]]
  runtime.env.UnitName = function(token) if token == "player" then return "Cruxdruid" end end

  function runtime.Cast(spellID, target, unit)
    AdvanceTo(runtime, runtime.now + 1)
    SendEvent(runtime, "UNIT_SPELLCAST_SENT", unit or "player", target, "Cast-3-0-0-0-0-0000", spellID)
  end
  return runtime
end

---Assert what the stream holds, as { spell ID, target } rows.
---@param runtime TestRuntime
---@param expected any[][]
function objectCastTests.AssertCasts(runtime, expected)
  local casts = Session(runtime).functions.ObjectCast
  for row = 1, math.max(#expected, #casts) do
    local where = "row " .. row
    assert(expected[row], where .. " must not be recorded, got " .. tostring(casts[row] and casts[row].v.target))
    assert(casts[row] and casts[row].v.target == expected[row][2], where .. " must have the target")
    assert(casts[row].v.spellID == expected[row][1], where .. " must have the spell")
  end
end

function objectCastTests.CastsOnObjectsAreRecorded()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  AdvanceTo(runtime, 100)
  runtime.core.StartCapture("object casts")

  runtime.Cast(t.OPENING, "Kobold Tracks")
  runtime.Cast(t.OPENING, "Kobold Tracks")
  runtime.Cast(t.MINING, "Tin Vein")
  runtime.Cast(t.HERBALISM, "Wilted Peacebloom")

  t.AssertCasts(runtime, {
    { t.OPENING, "Kobold Tracks" }, { t.OPENING, "Kobold Tracks" }, { t.MINING, "Tin Vein" }, { t.HERBALISM, "Wilted Peacebloom" },
  })
  local casts = Session(runtime).functions.ObjectCast
  assert(casts[1].t == 1 and casts[2].t == 2, "every cast must have its own time since the capture started, so a click can be placed")
end

function objectCastTests.CastsOnUnitsAreNeverRecorded()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("heals and buffs")

  -- Spells that can target a player send the player's name as the target.
  runtime.Cast(t.HEAL, "Somebody")
  runtime.Cast(t.ARCANE_INTELLECT, "Somebody")
  runtime.Cast(t.TERMITE_BARREL, "Somebody")
  runtime.Cast(999999999, "Somebody")

  t.AssertCasts(runtime, {})
end

function objectCastTests.CastsOfOtherUnitsAreNeverRecorded()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("other casters")

  runtime.Cast(t.OPENING, "Solid Chest", "party1")
  runtime.Cast(t.OPENING, "Solid Chest", "pet")
  runtime.Cast(t.OPENING, "Solid Chest", "target")

  t.AssertCasts(runtime, {})
end

function objectCastTests.TheRawEventIsNotRecorded()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("raw event")

  runtime.Cast(t.OPENING, "Solid Chest")
  runtime.Cast(t.HEAL, "Somebody")

  for _, event in ipairs(Session(runtime).events) do
    assert(event.e ~= "UNIT_SPELLCAST_SENT", "The event's arguments can hold a player's name")
  end
end

function objectCastTests.SecretAndUnreadableCastsAreSkipped()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  -- Secret values keep their ordinary type: only issecretvalue tells them apart.
  local hidden = {}
  runtime.env.issecretvalue = function(value) return hidden[value] == true end
  runtime.core.StartCapture("secrets")

  hidden = { ["Hidden Object"] = true, [t.MINING] = true }
  runtime.Cast(t.OPENING, "Hidden Object")
  runtime.Cast(t.MINING, "Solid Chest")
  runtime.Cast(t.OPENING, "")
  runtime.Cast(t.OPENING, nil)
  runtime.Cast(t.OPENING, 42)
  runtime.Cast("6247", "Solid Chest")
  hidden = { player = true }
  runtime.Cast(t.OPENING, "Hidden caster")
  hidden = {}
  runtime.Cast(t.OPENING, "Solid Chest")

  t.AssertCasts(runtime, { { t.OPENING, "Solid Chest" } })
end

function objectCastTests.PlayerNamesInTargetsAreRedacted()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("redaction")

  runtime.Cast(t.OPENING, "Cruxdruid's Chest")

  t.AssertCasts(runtime, { { t.OPENING, "<name>'s Chest" } })
end

function objectCastTests.NothingIsRecordedOutsideACapture()
  local t = objectCastTests
  local runtime = t.NewRuntime()
  runtime.Cast(t.OPENING, "Before")
  runtime.core.StartCapture("first")
  runtime.Cast(t.OPENING, "During")
  local first = Session(runtime)
  runtime.core.StopCapture()
  runtime.Cast(t.OPENING, "After")
  assert(#first.functions.ObjectCast == 1, "Nothing must be recorded after the capture")

  runtime.core.StartCapture("second")
  runtime.Cast(t.OPENING, "Again")

  t.AssertCasts(runtime, { { t.OPENING, "Again" } })
  assert(#first.functions.ObjectCast == 1, "A new capture must not write to the old one")
end

---@type table<string, any> A table, because a Lua chunk can have 200 local variables at most
local softInteractTests = {
  VEIN = "GameObject-0-4539-1-760891-562111-DF2E661549",
  CAULDRON = "GameObject-0-4539-1-760891-707086-DF2E661549",
}

---@class SoftInteractRuntime : TestRuntime
---@field softinteract { guid: any, name: any } What the "softinteract" unit is
---@field Change fun(oldTarget: any, newTarget: any) Fire PLAYER_SOFT_INTERACT_CHANGED a second later

---The soft interact tracker, with a "softinteract" unit the test sets.
---@return SoftInteractRuntime
function softInteractTests.NewRuntime()
  local runtime = NewRuntime({ "Modules/Trackers/SoftInteract.lua" }) --[[@as SoftInteractRuntime]]
  runtime.softinteract = {}
  runtime.env.UnitGUID = function(token) if token == "softinteract" then return runtime.softinteract.guid end end
  runtime.env.UnitName = function(token) if token == "softinteract" then return runtime.softinteract.name end end

  function runtime.Change(oldTarget, newTarget)
    AdvanceTo(runtime, runtime.now + 1)
    SendEvent(runtime, "PLAYER_SOFT_INTERACT_CHANGED", oldTarget, newTarget)
  end
  return runtime
end

---Assert what the stream holds, as { guid, name } rows.
---@param runtime TestRuntime
---@param expected string[][]
function softInteractTests.AssertObjects(runtime, expected)
  local objects = Session(runtime).functions.SoftInteractObject
  for row = 1, math.max(#expected, #objects) do
    local where = "row " .. row
    assert(expected[row], where .. " must not be recorded, got " .. tostring(objects[row] and objects[row].v.guid))
    assert(objects[row], where .. " must be recorded")
    assert(objects[row].v.guid == expected[row][1], where .. " must have the GUID, got " .. tostring(objects[row].v.guid))
    assert(objects[row].v.name == expected[row][2], where .. " must have the name, got " .. tostring(objects[row].v.name))
  end
end

function softInteractTests.ObjectsAreRecordedWithTheirName()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  AdvanceTo(runtime, 100)
  runtime.core.StartCapture("soft interact")

  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(nil, t.VEIN)
  runtime.softinteract = { guid = t.CAULDRON, name = "Crow Effigy" }
  runtime.Change(t.VEIN, t.CAULDRON)

  t.AssertObjects(runtime, { { t.VEIN, "Poor Copper Vein" }, { t.CAULDRON, "Crow Effigy" } })
  local objects = Session(runtime).functions.SoftInteractObject
  assert(objects[1].t == 1 and objects[2].t == 2, "every object must have its own time since the capture started, so its position can be found")
end

function softInteractTests.TheSameObjectIsRecordedOnce()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("repeats")

  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(nil, t.VEIN)
  runtime.Change(t.VEIN, t.VEIN)
  runtime.Change(t.VEIN, nil)
  runtime.Change(nil, nil)
  runtime.Change(nil, t.VEIN)

  t.AssertObjects(runtime, { { t.VEIN, "Poor Copper Vein" } })
end

function softInteractTests.AnObjectIsRecordedAgainAfterAnotherOne()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("back and forth")

  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(nil, t.VEIN)
  runtime.softinteract = { guid = t.CAULDRON, name = "Crow Effigy" }
  runtime.Change(t.VEIN, t.CAULDRON)
  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(t.CAULDRON, t.VEIN)

  t.AssertObjects(runtime, { { t.VEIN, "Poor Copper Vein" }, { t.CAULDRON, "Crow Effigy" }, { t.VEIN, "Poor Copper Vein" } })
end

function softInteractTests.UnitsAndPlayersAreNeverRecorded()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("units")

  for _, guid in ipairs({
    "Player-970-0002FD64", "Creature-0-1465-0-2105-448-000043F59F", "Pet-0-4234-0-6610-165189-0202F859E9",
    "Vehicle-0-3-1-1-1-1", "Item-1598-0-4000000A369860E1", "Corpse-0-6783-1-269-2980-00002C50D7", "", 42,
  }) do
    runtime.softinteract = { guid = guid, name = "Somebody" }
    runtime.Change(nil, guid)
  end

  t.AssertObjects(runtime, {})
end

function softInteractTests.TheRawEventIsNotRecorded()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("raw event")

  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change("Player-970-0002FD64", t.VEIN)

  for _, event in ipairs(Session(runtime).events) do
    assert(event.e ~= "PLAYER_SOFT_INTERACT_CHANGED", "The event's arguments can hold a player's GUID")
  end
end

function softInteractTests.SecretValuesAreSkipped()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  local hidden = {}
  runtime.env.issecretvalue = function(value) return hidden[value] == true end
  runtime.core.StartCapture("secrets")

  hidden = { [t.CAULDRON] = true }
  runtime.softinteract = { guid = t.CAULDRON, name = "Crow Effigy" }
  runtime.Change(nil, t.CAULDRON)
  hidden = { ["Poor Copper Vein"] = true }
  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(nil, t.VEIN)

  t.AssertObjects(runtime, { { t.VEIN, "" } })
  AdvanceTo(runtime, runtime.now + 10)
  t.AssertObjects(runtime, { { t.VEIN, "" } })
end

function softInteractTests.TheNameIsOnlyReadFromTheSameObject()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("other unit")

  -- The target changed before the event was handled: "softinteract" is somebody else by now.
  runtime.softinteract = { guid = "Player-970-0002FD64", name = "Cruxdruid" }
  runtime.Change(nil, t.VEIN)
  AdvanceTo(runtime, runtime.now + 10)

  t.AssertObjects(runtime, { { t.VEIN, "" } })
end

function softInteractTests.PlayerNamesInNamesAreRedacted()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.env.UnitName = function(token)
    if token == "player" then return "Cruxdruid" end
    if token == "softinteract" then return "Cruxdruid's Portal" end
  end
  runtime.softinteract = { guid = t.VEIN }
  runtime.core.StartCapture("redaction")

  runtime.Change(nil, t.VEIN)

  t.AssertObjects(runtime, { { t.VEIN, "<name>'s Portal" } })
end

function softInteractTests.ANameThatArrivesLateIsAddedToTheEntry()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("uncached name")

  -- The first call has no name; the client has it a moment later.
  runtime.softinteract = { guid = t.CAULDRON }
  runtime.Change(nil, t.CAULDRON)
  t.AssertObjects(runtime, { { t.CAULDRON, "" } })
  local enteredAt = Session(runtime).functions.SoftInteractObject[1].t

  runtime.softinteract.name = "Crow Effigy"
  AdvanceTo(runtime, runtime.now + 0.6)

  t.AssertObjects(runtime, { { t.CAULDRON, "Crow Effigy" } })
  assert(Session(runtime).functions.SoftInteractObject[1].t == enteredAt, "the time must stay the one of the first sighting")
end

function softInteractTests.ANameIsAskedForUntilTheTriesAreUsedUp()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("slow name")
  local asked = 0
  runtime.env.UnitName = function()
    asked = asked + 1
    return nil
  end
  runtime.softinteract = { guid = t.CAULDRON }

  runtime.Change(nil, t.CAULDRON)
  AdvanceTo(runtime, runtime.now + 60)

  assert(asked == 4, "the name must be asked for once, and three more times, got " .. asked)
  t.AssertObjects(runtime, { { t.CAULDRON, "" } })

  -- The name is still found the next time the object is the target.
  runtime.softinteract.name = "Crow Effigy"
  runtime.env.UnitName = function(token) if token == "softinteract" then return "Crow Effigy" end end
  runtime.Change(t.CAULDRON, t.CAULDRON)
  t.AssertObjects(runtime, { { t.CAULDRON, "Crow Effigy" } })
end

function softInteractTests.ALateNameIsNotAddedToAnotherCapture()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.core.StartCapture("first")
  runtime.softinteract = { guid = t.CAULDRON }
  runtime.Change(nil, t.CAULDRON)
  local first = Session(runtime)
  runtime.core.StopCapture()

  runtime.softinteract.name = "Crow Effigy"
  AdvanceTo(runtime, runtime.now + 10)

  assert(first.functions.SoftInteractObject[1].v.name == "", "A stopped capture must not get a name afterwards")
end

function softInteractTests.NothingIsRecordedOutsideACapture()
  local t = softInteractTests
  local runtime = t.NewRuntime()
  runtime.softinteract = { guid = t.VEIN, name = "Poor Copper Vein" }
  runtime.Change(nil, t.VEIN)
  runtime.core.StartCapture("first")
  runtime.Change(nil, t.VEIN)
  local first = Session(runtime)
  runtime.core.StopCapture()
  runtime.softinteract = { guid = t.CAULDRON, name = "Crow Effigy" }
  runtime.Change(nil, t.CAULDRON)
  assert(#first.functions.SoftInteractObject == 1, "Nothing must be recorded after the capture")

  runtime.core.StartCapture("second")
  runtime.Change(nil, t.CAULDRON)

  t.AssertObjects(runtime, { { t.CAULDRON, "Crow Effigy" } })
  assert(#first.functions.SoftInteractObject == 1, "A new capture must not write to the old one")
end

local function TestUnitInteractionSkipsUnrecognizedGuidKind()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  runtime.env.UnitGUID = function(token)
    if token == "target" then return "Corpse-0-6783-1-269-2980-00002C50D7" end
    return nil
  end
  runtime.env.UnitName = function(token)
    if token == "target" then return "SomeCorpse", nil end
    return nil
  end

  runtime.core.StartCapture("unit interaction unrecognized kind")
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")

  local session = Session(runtime)
  local guidStream = session.functions.UnitGUID.target
  local nameStream = session.functions.UnitName.target
  assert(#guidStream == 0, "An unrecognized guid kind must never be recorded")
  assert(#nameStream == 0, "The paired name for an unrecognized guid kind must never be recorded")
end

local function TestSanitizeTextEscapesSpecialCharactersInNames()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function(token)
    if token == "player" then return "Bri'ka-Nn" end
    return nil
  end

  local sanitized = runtime.core.SanitizeText("Greetings, Bri'ka-Nn, welcome home.")
  assert(sanitized == "Greetings, <name>, welcome home.",
    "Names with pattern-magic characters (apostrophe, hyphen) must be escaped and redacted: " .. tostring(sanitized))
end

local function TestChatMsgLootDispatchArgsAreSanitized()
  local runtime = NewRuntime({})
  runtime.env.UnitName = function() return nil end

  local capturedArgs
  runtime.core.RegisterTracker({
    events = { "CHAT_MSG_LOOT" },
    OnEvent = function(_, _, ...)
      capturedArgs = runtime.core.PackArgs(...)
    end,
  })

  runtime.core.StartCapture("dispatch sanitize")
  runtime.frame.OnEvent(
    runtime.frame, "CHAT_MSG_LOOT",
    "Grimtotem receives loot: [Plainstrider Feather].", "Grimtotem", "", "",
    "", "", 0, 0, "", 0, 1, "Player-4618-0053656F", 0, false, false, false, false
  )

  assert(capturedArgs, "The dummy tracker callback must have been invoked")
  assert(capturedArgs[1] == "<name> receives loot: [Plainstrider Feather].",
    "Args dispatched to trackers must be sanitized, not just the recorded event: " .. tostring(capturedArgs[1]))
  assert(capturedArgs[2] == nil, "Dispatched playerName must be scrubbed")
  assert(capturedArgs[12] == nil, "Dispatched guid must be scrubbed")
end

local function TestUnitInteractionMouseover()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env

  -- Mock WoW API for mouseover unit
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token)
    if token == "mouseover" then return "Creature-0-1-1-1-12345-000001" end
    return nil
  end
  env.UnitName = function(token)
    if token == "mouseover" then return "Test NPC", "Realm" end
    return nil
  end

  runtime.core.StartCapture("mouseover test")
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")

  local session = Session(runtime)
  local functions = session.functions

  -- Verify UnitGUID["mouseover"] was recorded
  assert(functions.UnitGUID and functions.UnitGUID.mouseover, "UnitGUID[mouseover] stream must exist")
  assert(#functions.UnitGUID.mouseover >= 1, "UnitGUID[mouseover] must have at least one entry")
  assert(functions.UnitGUID.mouseover[1].v == "Creature-0-1-1-1-12345-000001", "UnitGUID[mouseover] value must match mocked GUID")

  -- Verify UnitName["mouseover"] was recorded
  assert(functions.UnitName and functions.UnitName.mouseover, "UnitName[mouseover] stream must exist")
  assert(#functions.UnitName.mouseover >= 1, "UnitName[mouseover] must have at least one entry")
  assert(functions.UnitName.mouseover[1].v[1] == "Test NPC" and functions.UnitName.mouseover[1].v[2] == "Realm",
    "UnitName[mouseover] value must match mocked name")
end

local function TestUnitInteractionMouseoverPlayerIsSkipped()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env

  -- Mock WoW API for a mouseover unit that is another player
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return true end
  env.UnitPlayerControlled = function(_token) return true end
  env.UnitGUID = function(token)
    if token == "mouseover" then return "Player-4620-00572164" end
    return nil
  end
  env.UnitName = function(token)
    if token == "mouseover" then return "SomeOtherPlayer", "Realm" end
    return nil
  end

  runtime.core.StartCapture("mouseover player privacy")
  -- The mouseover event itself is filtered, other events still sample the mouseover token.
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")

  local session = Session(runtime)
  local functions = session.functions

  -- Verify neither the player GUID nor its name leaked into the mouseover streams
  assert(functions.UnitGUID and functions.UnitGUID.mouseover, "UnitGUID[mouseover] stream must exist")
  assert(#functions.UnitGUID.mouseover == 1 and functions.UnitGUID.mouseover[1].v == nil, "A mouseover player's GUID must never be recorded")
  assert(functions.UnitName and functions.UnitName.mouseover, "UnitName[mouseover] stream must exist")
  assert(#functions.UnitName.mouseover == 1 and functions.UnitName.mouseover[1].v[1] == nil, "A mouseover player's name must never be recorded")
end

local function TestUnitStateTracker()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env

  -- Mock WoW API for target and mouseover
  env.UnitExists = function(token) return token == "target" or token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitLevel = function(token)
    if token == "target" then return 20 end
    if token == "mouseover" then return -1 end -- "??" skull boss
    return nil
  end
  env.UnitClassification = function(token)
    if token == "target" then return "elite" end
    if token == "mouseover" then return "worldboss" end
    return nil
  end
  env.UnitReaction = function(unit, token)
    if unit == "player" and token == "target" then return 5 end -- Neutral
    if unit == "player" and token == "mouseover" then return 8 end -- Exalted
    return nil
  end
  env.UnitAffectingCombat = function(token) return token == "target" end
  env.UnitGUID = function(_token) return "Creature-0-1-1-1-1-000001" end

  runtime.core.StartCapture("unitstate test")
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")

  local session = Session(runtime)
  local functions = session.functions

  -- Verify UnitLevel["target"] recorded
  assert(functions.UnitLevel and functions.UnitLevel.target, "UnitLevel[target] stream must exist")
  assert(#functions.UnitLevel.target >= 1, "UnitLevel[target] must have entry")
  assert(functions.UnitLevel.target[1].v == 20, "UnitLevel[target] must be 20")

  -- Verify UnitLevel["mouseover"] recorded (-1 for "??")
  assert(functions.UnitLevel and functions.UnitLevel.mouseover, "UnitLevel[mouseover] stream must exist")
  assert(#functions.UnitLevel.mouseover >= 1, "UnitLevel[mouseover] must have entry")
  assert(functions.UnitLevel.mouseover[1].v == -1, "UnitLevel[mouseover] must be -1")

  -- Verify UnitClassification["target"] recorded
  assert(functions.UnitClassification and functions.UnitClassification.target, "UnitClassification[target] stream must exist")
  assert(#functions.UnitClassification.target >= 1, "UnitClassification[target] must have entry")
  assert(functions.UnitClassification.target[1].v == "elite", "UnitClassification[target] must be elite")

  -- Verify UnitClassification["mouseover"] recorded
  assert(functions.UnitClassification and functions.UnitClassification.mouseover, "UnitClassification[mouseover] stream must exist")
  assert(#functions.UnitClassification.mouseover >= 1, "UnitClassification[mouseover] must have entry")
  assert(functions.UnitClassification.mouseover[1].v == "worldboss", "UnitClassification[mouseover] must be worldboss")

  -- Verify UnitReaction["player"]["target"] recorded
  assert(functions.UnitReaction and functions.UnitReaction.player and functions.UnitReaction.player.target,
    "UnitReaction[player][target] stream must exist")
  assert(#functions.UnitReaction.player.target >= 1, "UnitReaction[player][target] must have entry")
  assert(functions.UnitReaction.player.target[1].v == 5, "UnitReaction[player][target] must be 5 (neutral)")

  -- Verify UnitReaction["player"]["mouseover"] recorded
  assert(functions.UnitReaction and functions.UnitReaction.player and functions.UnitReaction.player.mouseover,
    "UnitReaction[player][mouseover] stream must exist")
  assert(#functions.UnitReaction.player.mouseover >= 1, "UnitReaction[player][mouseover] must have entry")
  assert(functions.UnitReaction.player.mouseover[1].v == 8, "UnitReaction[player][mouseover] must be 8 (exalted)")

  -- Verify UnitAffectingCombat recorded per token
  assert(functions.UnitAffectingCombat and functions.UnitAffectingCombat.target, "UnitAffectingCombat[target] stream must exist")
  assert(#functions.UnitAffectingCombat.target == 1, "UnitAffectingCombat[target] must have one entry")
  assert(functions.UnitAffectingCombat.target[1].v == true, "UnitAffectingCombat[target] must be true")
  assert(functions.UnitAffectingCombat.mouseover[1].v == false, "UnitAffectingCombat[mouseover] must be false")

  -- Verify an unchanged combat state is not recorded again, and a restricted answer is skipped
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitAffectingCombat.target == 1, "Unchanged UnitAffectingCombat[target] must not be recorded again")
  env.UnitAffectingCombat = function(_token) return false end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitAffectingCombat.target == 2 and functions.UnitAffectingCombat.target[2].v == false,
    "A readable UnitAffectingCombat change must be recorded")
  local restrictedCombatCalls = 0
  env.UnitAffectingCombat = function(_token)
    restrictedCombatCalls = restrictedCombatCalls + 1
    return true
  end
  -- Only the restricted combat answer is secret; UnitPlayerControlled's readable false is not.
  env.issecretvalue = function(value) return value == true end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(restrictedCombatCalls > 0, "UnitAffectingCombat must be asked for the restricted answer")
  assert(#functions.UnitAffectingCombat.target == 2, "A restricted UnitAffectingCombat answer must not be recorded")
  env.issecretvalue = nil

  -- Verify player units are NOT sampled (guard works)
  env.UnitIsPlayer = function(_token) return true end
  env.UnitLevel = function(_token) return 60 end
  env.UnitClassification = function(_token) return "normal" end
  env.UnitReaction = function(_unit, _token) return 5 end
  env.UnitAffectingCombat = function(_token) return false end

  SendEvent(runtime, "PLAYER_TARGET_CHANGED")

  -- Should NOT have new entries (player guard)
  assert(#functions.UnitLevel.target == 1, "Player target must not be sampled")
  assert(#functions.UnitClassification.target == 1, "Player target must not be sampled")
  assert(#functions.UnitReaction.player.target == 1, "Player target must not be sampled for reaction")
  assert(#functions.UnitAffectingCombat.target == 2, "Player target must not be sampled for combat")

  -- Verify player pets are NOT sampled
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return true end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitLevel.target == 1, "Player pet target must not be sampled")
  assert(#functions.UnitAffectingCombat.target == 2, "Player pet target must not be sampled for combat")

  -- Verify a pet GUID is NOT sampled even when UnitPlayerControlled says otherwise
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(_token) return "Pet-0-1-1-1-416-0100000001" end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitLevel.target == 1, "A pet GUID must not be sampled")
  env.UnitGUID = nil

  -- Verify a restricted UnitPlayerControlled answer is treated as player-controlled
  env.UnitPlayerControlled = function(_token) return "secret" end
  env.issecretvalue = function(value) return value == "secret" end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitLevel.target == 1, "A restricted UnitPlayerControlled answer must not be sampled")
  env.issecretvalue = nil

  -- Verify a restricted GUID is treated as not an NPC
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(_token) return "secret-guid" end
  env.issecretvalue = function(value) return value == "secret-guid" end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitLevel.target == 1, "A restricted UnitGUID answer must not be sampled")
  env.issecretvalue = nil
  env.UnitGUID = nil
end

local function TestUnitStateRecordsTargetDistance()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local inRange, inCombat = true, false
  local requestedIndex
  local distanceCalls = 0
  env.UnitExists = function(token) return token == "target" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.InCombatLockdown = function() return inCombat end
  env.CheckInteractDistance = function(token, index)
    requestedIndex = index
    distanceCalls = distanceCalls + 1
    if token == "target" then return inRange end
  end

  runtime.core.StartCapture("target distance test")
  local stream = Session(runtime).functions.CheckInteractDistance.target[4]
  assert(requestedIndex == 4, "CheckInteractDistance must be asked for the ~28 yard range")
  assert(#stream == 1 and stream[1].v == true, "An NPC target in range must be recorded as true")

  inRange = false
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#stream == 2 and stream[2].v == false, "An NPC target out of range must be recorded as false")

  inRange = true
  inCombat = true
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#stream == 3 and stream[3].v == nil, "The distance must be recorded as unknown while the player is in combat")

  inCombat = false
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  inRange = nil
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#stream == 5 and stream[5].v == nil, "A nil answer from CheckInteractDistance must be recorded as unknown")

  inRange = true
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  local callsBefore = distanceCalls
  env.UnitIsPlayer = function(_token) return true end
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(distanceCalls == callsBefore, "A player target's distance must not be queried")
  assert(#stream == 7 and stream[7].v == nil, "A target that is no NPC must reset the distance to unknown")
end

---@param runtime table
---@return { callback: function? }
local function InstallUnitTooltipProcessor(runtime)
  local holder = {}
  runtime.env.TooltipDataProcessor = {
    AddTooltipPostCall = function(tooltipType, callback)
      if tooltipType == 2 then holder.callback = callback end -- Enum.TooltipDataType.Unit
    end,
  }
  runtime.env.Enum = {
    TooltipDataType = { Unit = 2 },
    TooltipDataLineType = { UnitName = 2, UnitOwner = 16 },
  }
  return holder
end

local function TestUnitStateRecordsSubNameFromTooltip()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  local mouseoverGUID = "Creature-0-1-1-1-6740-000001"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return mouseoverGUID end end

  runtime.core.StartCapture("unit subname test")
  holder.callback(nil, {
    guid = mouseoverGUID,
    lines = {
      { type = 2, leftText = "Innkeeper Allison" },
      { type = 0, leftText = "Innkeeper" },
      { type = 0, leftText = "Level 30" },
    },
  })
  mouseoverGUID = "Creature-0-1-1-1-1-000002"
  AdvanceTo(runtime, 1)
  holder.callback(nil, {
    guid = mouseoverGUID,
    lines = {
      { type = 2, leftText = "Kobold Vermin" },
      { type = 0, leftText = "Level 1" },
    },
  })

  local stream = Session(runtime).functions.UnitSubName.mouseover
  assert(#stream == 2, "UnitSubName[mouseover] must have two entries")
  assert(stream[1].v == "Innkeeper", "UnitSubName must record the title line")
  assert(stream[2].v == "", "UnitSubName must record an empty string for an NPC without title")
end

local function TestUnitStateRecordsGuidWithSubName()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  local guid = "Creature-0-1-1-1-1-000001"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end
  local function Hover(name, subName)
    holder.callback(nil, {
      guid = guid,
      lines = { { type = 2, leftText = name }, { type = 0, leftText = subName } },
    })
  end

  runtime.core.StartCapture("unit subname guid test")
  Hover("Isaac Chan", "Isaac Chan's Companion")
  guid = "Creature-0-1-1-1-2-000002"
  AdvanceTo(runtime, 1)
  Hover("Nordun", "Isaac Chan's Companion")
  AdvanceTo(runtime, 2)
  Hover("Nordun", "Isaac Chan's Companion")

  local functions = Session(runtime).functions
  local names, guids = functions.UnitSubName.mouseover, functions.UnitSubNameGUID.mouseover
  assert(#names == 2 and #guids == 2, "a new NPC with the same title must get its own entry, an unchanged hover none")
  assert(guids[1].v == "Creature-0-1-1-1-1-000001" and guids[2].v == "Creature-0-1-1-1-2-000002", "each subname must carry its NPC's GUID")
  assert(names[2].v == "Isaac Chan's Companion" and names[2].t == guids[2].t and names[2].tp == guids[2].tp, "both streams must share t and tp")
end

local function TestUnitStateSanitizesSubName()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  local guid = "Creature-0-1-1-1-1-000003"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end
  env.UnitName = function(token) if token == "player" then return "Cruxdruid" end end

  runtime.core.StartCapture("unit subname sanitize test")
  holder.callback(nil, {
    guid = guid,
    lines = {
      { type = 2, leftText = "Escort" },
      { type = 0, leftText = "Cruxdruid's Escort" },
    },
  })

  local stream = Session(runtime).functions.UnitSubName.mouseover
  assert(stream[1].v == "<name>'s Escort", "UnitSubName must redact player names: " .. tostring(stream[1].v))
end

local function TestUnitStateUsesUnitLevelLineTypeWhenAvailable()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  env.Enum.TooltipDataLineType.UnitLevel = 47
  local guid = "Creature-0-1-1-1-1-000004"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end

  runtime.core.StartCapture("unit subname level line type test")
  holder.callback(nil, {
    guid = guid,
    lines = { { type = 2, leftText = "Trainer" }, { type = 0, leftText = "Level Trainer" } },
  })
  AdvanceTo(runtime, 1)
  holder.callback(nil, {
    guid = guid,
    lines = { { type = 2, leftText = "Kobold" }, { type = 47, leftText = "Level 1" } },
  })

  local stream = Session(runtime).functions.UnitSubName.mouseover
  assert(stream[1].v == "Level Trainer", "A title starting with 'Level ' must be kept when UnitLevel exists")
  assert(stream[2].v == "", "A UnitLevel line must be treated as no title")
end

local function TestUnitStateDetectsLevelLinesWithoutLevelLineType()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  env.Enum.TooltipDataLineType.UnitLevel = 47
  local guid = "Creature-0-1-1-1-1-000005"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end

  runtime.core.StartCapture("unit subname level line text test")
  for _, text in ipairs({ "Level 15", "Level 60 (Elite)", "Level ?? (Boss)" }) do
    holder.callback(nil, { guid = guid, lines = { { type = 2, leftText = "Kobold" }, { type = 0, leftText = text } } })
    guid = guid .. "0"
  end

  local stream = Session(runtime).functions.UnitSubName.mouseover
  assert(#stream == 3, "each new NPC must get an entry")
  for i = 1, 3 do
    assert(stream[i].v == "", "a level line without the UnitLevel line type must be treated as no title: " .. tostring(stream[i].v))
  end
end

local function TestUnitStateKeepsTitlesThatLookLikeLevelLines()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  env.Enum.TooltipDataLineType.UnitLevel = 47
  local guid = "Creature-0-1-1-1-1-000006"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end

  runtime.core.StartCapture("unit subname level title test")
  for _, case in ipairs({
    { template = "Level %s", text = "Level Trainer", expected = "Level Trainer" },
    { template = "Stufe %s", text = "Stufe 15", expected = "" },
    { template = "Stufe %s", text = "Stufe ?? (Boss)", expected = "" },
    { template = "%s 레벨", text = "15 레벨", expected = "" },
    { template = "%s 레벨", text = "레벨 담당관", expected = "레벨 담당관" },
    { template = "等级 %s", text = "等级 15", expected = "" },
    { template = "等级 %s", text = "等级 10（精英）", expected = "" },
    { template = "Level %s", text = "Level 7 Trainer", expected = "Level 7 Trainer" },
    { template = "Level %s", text = "Level 60 (Elite)", expected = "" },
    { template = "%s 레벨", text = "15 레벨 담당관", expected = "15 레벨 담당관" },
  }) do
    env.TOOLTIP_UNIT_LEVEL = case.template
    guid = guid .. "0"
    holder.callback(nil, { guid = guid, lines = { { type = 2, leftText = "Someone" }, { type = 0, leftText = case.text } } })
    local stream = Session(runtime).functions.UnitSubName.mouseover
    assert(stream[#stream].v == case.expected, case.template .. " / " .. case.text .. " -> " .. tostring(stream[#stream].v))
  end
end

local function TestUnitStateSkipsSubNameForPlayersPetsAndOtherUnits()
  local runtime = NewRuntime({ "Modules/Trackers/UnitState.lua" })
  local env = runtime.env
  local holder = InstallUnitTooltipProcessor(runtime)
  local isPlayer = true
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return isPlayer end
  env.UnitPlayerControlled = function(_token) return isPlayer end
  env.UnitGUID = function(token) if token == "mouseover" then return "Player-1-00000001" end end

  runtime.core.StartCapture("unit subname player test")
  local data = {
    guid = "Player-1-00000001",
    lines = { { type = 2, leftText = "Somebody" }, { type = 0, leftText = "<Some Guild>" } },
  }
  holder.callback(nil, data)
  env.UnitIsPlayer = function(_token) return false end
  holder.callback(nil, data)
  isPlayer = false
  holder.callback(nil, { guid = "Creature-0-1-1-1-1-000009", lines = data.lines })
  env.UnitGUID = function(token) if token == "mouseover" then return "Corpse-0-1-1-1-1-000010" end end
  holder.callback(nil, { guid = "Corpse-0-1-1-1-1-000010", lines = data.lines })
  env.UnitGUID = function(token) if token == "mouseover" then return "Player-1-00000001" end end
  holder.callback(nil, data)

  assert(#Session(runtime).functions.UnitSubName.mouseover == 0 and #Session(runtime).functions.UnitSubNameGUID.mouseover == 0,
    "UnitSubName must not record players, player pets, non-npc guids or other units")
end

local function TestEveryTrackerEventIsRegistered()
  local files = {}
  for path in io.open("QuestieTrace-Forever.toc"):read("*a"):gmatch("(Modules/Trackers/[%w]+%.lua)") do
    files[#files + 1] = path
  end
  local runtime = NewRuntime(files)
  local missing = {}
  for event in pairs(runtime.core._trackerCallbacks) do
    if not runtime.frame.registered[event] then missing[#missing + 1] = event end
  end
  table.sort(missing)
  assert(#missing == 0, "Tracker events not registered on the main frame: " .. table.concat(missing, ", "))
end

local function TestMouseoverEventIsRecordedAndSampled()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env
  local guid = "Creature-0-1-1-1-1-000001"
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return false end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end
  env.UnitName = function(token) if token == "mouseover" then return "Test NPC" end end

  runtime.core.StartCapture("mouseover event test")
  guid = "Creature-0-1-1-1-2-000002"
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")

  local session = Session(runtime)
  local stream = session.functions.UnitGUID.mouseover
  assert(stream[#stream].v == "Creature-0-1-1-1-2-000002", "mouseover change must be sampled from the event")
  assert(session.events[#session.events].e == "UPDATE_MOUSEOVER_UNIT", "UPDATE_MOUSEOVER_UNIT must be recorded")
end

local function TestMouseoverEventIsFilteredForPlayersPetsAndOtherUnits()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env
  local guid = "Player-4620-00572164"
  local isPlayer, controlled = true, true
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return isPlayer end
  env.UnitPlayerControlled = function(_token) return controlled end
  env.UnitGUID = function(token) if token == "mouseover" then return guid end end
  env.UnitName = function(token) if token == "mouseover" then return "Somebody" end end

  runtime.core.StartCapture("mouseover filter test")
  local session = Session(runtime)
  local eventsBefore = #session.events
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
  isPlayer = false
  guid = "Pet-0-1-1-1-1-000001"
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
  guid = "Creature-0-1-1-1-1-000002"
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
  guid = "GameObject-0-1-1-1-1-000003"
  controlled = false
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
  guid = "Creature-0-1-1-1-1-000004"
  env.UnitExists = function(_token) return false end
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")

  assert(#session.events == eventsBefore, "UPDATE_MOUSEOVER_UNIT must not be recorded for players, pets, player controlled units, objects or no unit")
  assert(#session.functions.UnitGUID.mouseover == 1, "UnitGUID[mouseover] must not be sampled for them")
end

local function TestMouseoverLeavingNpcIsRecordedOnce()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env
  local unit = { exists = true, isPlayer = false, guid = "Creature-0-1-1-1-1-000001", name = "Test NPC" }
  env.UnitExists = function(token) return token == "mouseover" and unit.exists end
  env.UnitIsPlayer = function(_token) return unit.isPlayer end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" and unit.exists then return unit.guid end end
  env.UnitName = function(token) if token == "mouseover" and unit.exists then return unit.name end end

  local function Last(stream) return stream[#stream].v end
  local function CountEvents(session)
    local n = 0
    for _, e in ipairs(session.events) do if e.e == "UPDATE_MOUSEOVER_UNIT" then n = n + 1 end end
    return n
  end

  local transitions = {
    { isPlayer = true, guid = "Player-4620-00572164", name = "Somebody" },
    { guid = "Pet-0-1-1-1-1-000002", name = "Rex" },
    { exists = false },
  }
  for _, target in ipairs(transitions) do
    unit = { exists = true, isPlayer = false, guid = "Creature-0-1-1-1-1-000001", name = "Test NPC" }
    runtime.core.StopCapture()
    runtime.core.StartCapture("mouseover leave test")
    local session = Session(runtime)
    SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
    assert(CountEvents(session) == 1, "NPC hover must be recorded")

    unit = target
    if unit.exists == nil then unit.exists = true end
    SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
    assert(CountEvents(session) == 2, "leaving the NPC must be recorded")
    assert(Last(session.functions.UnitGUID.mouseover) == nil, "UnitGUID[mouseover] must end with no unit")
    assert(Last(session.functions.UnitName.mouseover)[1] == nil, "UnitName[mouseover] must end empty")

    SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")
    assert(CountEvents(session) == 2, "further non-NPC hovers must not be recorded")
  end
end

local function TestMouseoverLeavingNpcHoveredAtCaptureStartIsRecorded()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local env = runtime.env
  local unit = { guid = "Creature-0-1-1-1-1-000001", name = "Test NPC", isPlayer = false }
  env.UnitExists = function(token) return token == "mouseover" end
  env.UnitIsPlayer = function(_token) return unit.isPlayer end
  env.UnitPlayerControlled = function(_token) return false end
  env.UnitGUID = function(token) if token == "mouseover" then return unit.guid end end
  env.UnitName = function(token) if token == "mouseover" then return unit.name end end

  runtime.core.StartCapture("mouseover at start test")
  local session = Session(runtime)
  local guids = session.functions.UnitGUID.mouseover
  assert(guids[#guids].v == unit.guid, "the initial sample must hold the hovered NPC")

  unit = { guid = "Player-4620-00572164", name = "Somebody", isPlayer = true }
  SendEvent(runtime, "UPDATE_MOUSEOVER_UNIT")

  assert(guids[#guids].v == nil, "UnitGUID[mouseover] must be cleared when leaving the NPC")
  local names = session.functions.UnitName.mouseover
  assert(names[#names].v[1] == nil, "UnitName[mouseover] must be cleared when leaving the NPC")
end

-- Merchant tracker tests
local function TestMerchantClassicAPIRecordsItems()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  -- Classic API only
  runtime.env.GetMerchantNumItems = function() return 2 end
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then
      return "Minor Healing Potion", 133765, 5000, 1, -1, true, true, false, nil, nil
    elseif index == 2 then
      return "Linen Cloth", 2596, 100, 1, 20, true, true, false, nil, nil
    end
    return nil
  end

  runtime.core.StartCapture("merchant classic")
  SendEvent(runtime, "MERCHANT_SHOW")
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "MERCHANT_CLOSED")

  local session = Session(runtime)
  -- Count stream only records changes, so 1 entry (value is always 2)
  local count = session.functions.GetMerchantNumItems and #session.functions.GetMerchantNumItems or 0
  assert(count == 1, "GetMerchantNumItems must record initial value (1 entry since value doesn't change), got " .. count)
  -- Legacy item streams record initial values
  local item1 = session.functions.GetMerchantItemInfo[1]
  local item2 = session.functions.GetMerchantItemInfo[2]
  assert(item1 and #item1 == 1 and item1[1].v[1] == "Minor Healing Potion", "First item name must be recorded")
  assert(item1[1].v[3] == 5000, "First item price must be recorded")
  assert(item1[1].v[5] == -1, "First item numAvailable (-1 unlimited) must be recorded")
  assert(item2 and #item2 == 1 and item2[1].v[1] == "Linen Cloth", "Second item name must be recorded")
  assert(item2[1].v[5] == 20, "Second item numAvailable (limited) must be recorded")
  -- Modern API stream should not exist when C_MerchantFrame is not available
  assert(next(session.functions["C_MerchantFrame.GetItemInfo"]) == nil,
    "Modern API stream should not exist when C_MerchantFrame is not available")
end

local function TestMerchantModernAPIRecordsItems()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  -- Both APIs available
  runtime.env.GetMerchantNumItems = function() return 2 end
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then
      return "Minor Healing Potion", 133765, 5000, 1, -1, true, true, false, nil, nil
    elseif index == 2 then
      return "Linen Cloth", 2596, 100, 1, 20, true, true, false, nil, nil
    end
    return nil
  end
  runtime.env.C_MerchantFrame = {
    GetItemInfo = function(index)
      if index == 1 then
        return { name = "Minor Healing Potion", texture = 133765, price = 5000, stackCount = 1,
                 numAvailable = -1, isPurchasable = true, isUsable = true, hasExtendedCost = false,
                 currencyID = nil, spellID = nil, isQuestStartItem = false }
      elseif index == 2 then
        return { name = "Linen Cloth", texture = 2596, price = 100, stackCount = 1,
                 numAvailable = 20, isPurchasable = true, isUsable = true, hasExtendedCost = false,
                 currencyID = nil, spellID = nil, isQuestStartItem = false }
      end
      return nil
    end,
  }

  runtime.core.StartCapture("merchant both")
  SendEvent(runtime, "MERCHANT_SHOW")
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "MERCHANT_CLOSED")

  local session = Session(runtime)
  -- Count stream only records changes, so 1 entry (value is always 2)
  local count = session.functions.GetMerchantNumItems and #session.functions.GetMerchantNumItems or 0
  assert(count == 1, "GetMerchantNumItems must record initial value (1 entry since value doesn't change), got " .. count)
  -- Legacy item streams
  local legacy1 = session.functions.GetMerchantItemInfo[1]
  local legacy2 = session.functions.GetMerchantItemInfo[2]
  assert(legacy1 and #legacy1 == 1 and legacy1[1].v[1] == "Minor Healing Potion", "Legacy: First item name must be recorded")
  assert(legacy2 and #legacy2 == 1 and legacy2[1].v[1] == "Linen Cloth", "Legacy: Second item name must be recorded")
  -- Modern item streams
  local modern1 = session.functions["C_MerchantFrame.GetItemInfo"][1]
  local modern2 = session.functions["C_MerchantFrame.GetItemInfo"][2]
  assert(modern1 and #modern1 == 1 and modern1[1].v[1].name == "Minor Healing Potion",
    "Modern: First item name must be recorded")
  assert(modern1[1].v[1].price == 5000, "Modern: First item price must be recorded")
  assert(modern1[1].v[1].numAvailable == -1, "Modern: First item numAvailable must be recorded")
  assert(modern2 and #modern2 == 1 and modern2[1].v[1].name == "Linen Cloth",
    "Modern: Second item name must be recorded")
  assert(modern2[1].v[1].numAvailable == 20, "Modern: Second item numAvailable must be recorded")
end

local function TestMerchantCloseProbesKnownIndices()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  runtime.env.GetMerchantNumItems = function() return 2 end
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then return "Item One", 1, 100, 1, -1, true, true, false, nil, nil end
    if index == 2 then return "Item Two", 2, 200, 1, 5, true, true, false, nil, nil end
    return nil
  end

  runtime.core.StartCapture("merchant close probes")
  SendEvent(runtime, "MERCHANT_SHOW")
  -- Change item count to 1 (simulating item sold out)
  runtime.env.GetMerchantNumItems = function() return 1 end
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then return "Item One", 1, 100, 1, -1, true, true, false, nil, nil end
    return nil
  end
  SendEvent(runtime, "MERCHANT_CLOSED")

  local session = Session(runtime)
  local item1 = session.functions.GetMerchantItemInfo[1]
  local item2 = session.functions.GetMerchantItemInfo[2]
  -- Item 1: value doesn't change, so only 1 entry (initial)
  assert(item1 and #item1 == 1, "First item value unchanged, only initial sample recorded")
  -- Item 2: value changes from "Item Two" to nil at close, so 2 entries
  assert(item2 and #item2 == 2, "Second item must have initial and close samples (value changes to nil)")
  -- Close sample for item 2 should have nil (API returns nil for index > count)
  assert(item2[2].v == nil or (item2[2].v and item2[2].v[1] == nil),
    "Close sample for removed item must record the observed nil/error return")
end

local function TestMerchantRecordsChangedItems()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  runtime.env.GetMerchantNumItems = function() return 1 end
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then return "Minor Healing Potion", 133765, 5000, 1, -1, true, true, false, nil, nil end
    return nil
  end

  runtime.core.StartCapture("merchant changed items")
  SendEvent(runtime, "MERCHANT_SHOW")
  AdvanceTo(runtime, 1)
  -- Item changed
  runtime.env.GetMerchantItemInfo = function(index)
    if index == 1 then return "Major Healing Potion", 133766, 10000, 1, -1, true, true, false, nil, nil end
    return nil
  end
  SendEvent(runtime, "MERCHANT_SHOW") -- Simulate update
  AdvanceTo(runtime, 2)
  SendEvent(runtime, "MERCHANT_CLOSED")

  local session = Session(runtime)
  local item1 = session.functions.GetMerchantItemInfo[1]
  -- Item changes from Minor to Major at second SHOW, then no change at CLOSE
  -- So we get: initial (Minor), update (Major) = 2 entries
  assert(#item1 == 2, "Must record initial and update samples when item changes, got " .. #item1)
  assert(item1[1].v[1] == "Minor Healing Potion", "First sample must be initial item")
  assert(item1[2].v[1] == "Major Healing Potion", "Second sample must be updated item")
end

local function TestMerchantEmptyVendor()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  runtime.env.GetMerchantNumItems = function() return 0 end

  runtime.core.StartCapture("merchant empty")
  SendEvent(runtime, "MERCHANT_SHOW")
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "MERCHANT_CLOSED")

  local session = Session(runtime)
  assert(session.functions.GetMerchantNumItems and #session.functions.GetMerchantNumItems >= 1,
    "GetMerchantNumItems must be sampled even when zero")
  assert(session.functions.GetMerchantNumItems[#session.functions.GetMerchantNumItems].v == 0,
    "Last sample must be 0 for empty vendor")
  -- No item streams should be created
  assert(next(session.functions.GetMerchantItemInfo) == nil,
    "No item streams should exist for empty vendor")
end

local function TestTrainerServicesRecordedPerNpc()
  local runtime = NewRuntime({ "Modules/Trackers/TrainerServices.lua" })
  local env = runtime.env
  local guid, serviceType = "Creature-0-4621-1-167-331-000036BB3E", "available"
  env.UnitGUID = function(token) if token == "npc" then return guid end end
  env.UnitExists = function(token) return token == "npc" end
  env.UnitIsPlayer = function() return guid:find("^Player") ~= nil end
  env.UnitPlayerControlled = env.UnitIsPlayer
  env.IsTradeskillTrainer = function() return false end
  env.GetNumTrainerServices = function() return 1 end
  env.GetTrainerServiceInfo = function() return "Fireball", "Rank 2", serviceType, false end
  env.GetTrainerServiceLevelReq = function() return 6 end
  env.GetTrainerServiceCost = function() return 100, false end
  env.GetTrainerServiceSkillReq = function() return nil, 0, true end
  env.GetTrainerServiceItemLink = function() return nil end
  env.GetTrainerServiceTypeFilter = function() return true end

  runtime.core.StartCapture("trainer services")
  SendEvent(runtime, "TRAINER_SHOW")
  AdvanceTo(runtime, 1)
  serviceType = "used"
  SendEvent(runtime, "TRAINER_UPDATE")
  SendEvent(runtime, "TRAINER_SERVICE_INFO_NAME_UPDATE")
  AdvanceTo(runtime, 2)

  local session = Session(runtime)
  local streams = session.functions.TrainerServices --[[@as table<number, table<string, FunctionStreamEntry[]>>]]
  local fireball = streams[331]["Fireball:6"]
  assert(#fireball == 2 and fireball[1].v.type == "available" and fireball[2].v.type == "used",
    "Services are recorded when the window opens and on updates")
  assert(#session.events == 1 and session.events[1].e == "TRAINER_SHOW", "Trainer updates are never recorded")

  -- Privacy: a player behind the npc token is not recorded.
  guid = "Player-4618-0053656F"
  serviceType = "unavailable"
  SendEvent(runtime, "TRAINER_SHOW")
  AdvanceTo(runtime, 3)
  for npcID in pairs(streams) do assert(npcID == 331, "Only NPC IDs are keys") end
  assert(#fireball == 2, "A player's window adds nothing")

  guid = "Creature-0-4621-1-167-331-000036BB3E"
  SendEvent(runtime, "TRAINER_UPDATE")
  runtime.core.StopCapture()
  AdvanceTo(runtime, 4)
  assert(#fireball == 2, "A pending sample is dropped when the capture stops")
end

local function TestMerchantUpdatesArePrivateTriggers()
  local runtime = NewRuntime({ "Modules/Trackers/Merchant.lua" })
  local link, reads = nil, 0
  runtime.env.GetMerchantNumItems = function() return 1 end
  runtime.env.GetMerchantItemLink = function()
    reads = reads + 1
    return link
  end

  runtime.core.StartCapture("merchant updates")
  SendEvent(runtime, "MERCHANT_SHOW")
  link = "|Hitem:3371::::::::10:::::::::|h[Empty Vial]|h|r"
  SendEvent(runtime, "MERCHANT_UPDATE")
  SendEvent(runtime, "MERCHANT_FILTER_ITEM_UPDATE", 3371)
  AdvanceTo(runtime, 1)

  local session = Session(runtime)
  assert(session.functions.GetMerchantItemLink[1][1].v == link, "An update samples the slots again")
  assert(#session.events == 1 and session.events[1].e == "MERCHANT_SHOW", "Merchant updates are never recorded")

  link = nil
  SendEvent(runtime, "MERCHANT_SHOW")
  SendEvent(runtime, "MERCHANT_UPDATE")
  local readsBeforeStop = reads
  runtime.core.StopCapture()
  AdvanceTo(runtime, 2)
  assert(reads == readsBeforeStop, "A pending sample is dropped when the capture stops")
end

local function TestQuestPOTracker()
  local runtime = NewRuntime({ "Modules/Trackers/QuestPOI.lua" })
  local env = runtime.env

  -- Mock C_QuestLog.GetMapForQuestPOIs (returns starting map for POIs)
  -- Mock C_QuestLog.GetQuestsOnMap (returns POIs for a given map)
  env.C_QuestLog = {
    GetMapForQuestPOIs = function()
      return 1453 -- Stormwind
    end,
    ---@param uiMapID number
    GetQuestsOnMap = function(uiMapID)
      if uiMapID == 1453 then
        return {
          {
            questID = 12345,
            mapID = 1453,
            x = 0.5,
            y = 0.5,
            isQuestStart = true,
            isDaily = false,
            isCombatAllyQuest = false,
            isMeta = false,
            inProgress = true,
            isMapIndicatorQuest = false,
            numObjectives = 2,
            childDepth = 0,
          },
        }
      end
      return {}
    end
  }

  runtime.core.StartCapture("quest poi test")
  local session = Session(runtime)
  local functions = session.functions

  -- Verify C_QuestLog.GetQuestsOnMap stream exists
  assert(functions["C_QuestLog.GetQuestsOnMap"], "C_QuestLog.GetQuestsOnMap stream must exist")
  assert(functions["C_QuestLog.GetQuestsOnMap"][1453], "C_QuestLog.GetQuestsOnMap[1453] stream must exist")
  assert(#functions["C_QuestLog.GetQuestsOnMap"][1453] >= 1, "C_QuestLog.GetQuestsOnMap[1453] must have entry")

  local pois = functions["C_QuestLog.GetQuestsOnMap"][1453][1].v
  assert(#pois == 1, "Must have 1 POI")
  assert(pois[1].questID == 12345, "POI questID must match")
  assert(pois[1].x == 0.5, "POI x must match")
  assert(pois[1].y == 0.5, "POI y must match")
  assert(pois[1].isQuestStart == true, "POI isQuestStart must be true")
end

local function TestQuestPOTrackerQuestPOIUpdate()
  local runtime = NewRuntime({ "Modules/Trackers/QuestPOI.lua" })
  local env = runtime.env

  -- Track whether POI data should be "updated"
  local useUpdatedPOI = false

  env.C_QuestLog = {
    GetMapForQuestPOIs = function()
      return 1453 -- Stormwind
    end,
    ---@param uiMapID number
    GetQuestsOnMap = function(uiMapID)
      if uiMapID == 1453 then
        if useUpdatedPOI then
          return {
            {
              questID = 67890,
              questTagType = 1,
              numObjectives = 3,
              mapID = 1453,
              x = 0.7,
              y = 0.8,
              isQuestStart = false,
              isDaily = true,
              isCombatAllyQuest = false,
              isMeta = false,
              inProgress = false,
              isMapIndicatorQuest = true,
              childDepth = 0,
            },
          }
        end
        return {
          {
            questID = 12345,
            questTagType = 0,
            numObjectives = 2,
            mapID = 1453,
            x = 0.5,
            y = 0.5,
            isQuestStart = true,
            isDaily = false,
            isCombatAllyQuest = false,
            isMeta = false,
            inProgress = true,
            isMapIndicatorQuest = false,
            childDepth = 0,
          },
        }
      end
      return {}
    end
  }

  runtime.core.StartCapture("quest poi update test")
  local session = Session(runtime)
  local functions = session.functions

  -- Verify initial POI recorded
  assert(functions["C_QuestLog.GetQuestsOnMap"][1453], "Initial stream must exist")
  assert(#functions["C_QuestLog.GetQuestsOnMap"][1453] == 1, "Must have 1 entry initially")
  assert(functions["C_QuestLog.GetQuestsOnMap"][1453][1].v[1].questID == 12345, "Initial POI must match")

  -- Move to the next frame so the event gets its own immediate sample
  AdvanceTo(runtime, 0)

  -- Now change the POI data and send QUEST_POI_UPDATE
  useUpdatedPOI = true
  SendEvent(runtime, "QUEST_POI_UPDATE")

  -- Re-fetch session after event
  session = Session(runtime)
  functions = session.functions

  -- Verify updated POI was recorded as a new entry
  assert(functions["C_QuestLog.GetQuestsOnMap"][1453], "Stream must still exist")
  assert(#functions["C_QuestLog.GetQuestsOnMap"][1453] == 2, "Must have 2 entries after update, got " .. #functions["C_QuestLog.GetQuestsOnMap"][1453])

  local updatedPOI = functions["C_QuestLog.GetQuestsOnMap"][1453][2].v
  assert(#updatedPOI == 1, "Must have 1 updated POI")
  assert(updatedPOI[1].questID == 67890, "Updated POI questID must match, got " .. updatedPOI[1].questID)
  assert(updatedPOI[1].x == 0.7, "Updated POI x must match")
  assert(updatedPOI[1].y == 0.8, "Updated POI y must match")
  assert(updatedPOI[1].isQuestStart == false, "Updated POI isQuestStart must be false")
  assert(updatedPOI[1].isDaily == true, "Updated POI isDaily must be true")
  assert(updatedPOI[1].isMapIndicatorQuest == true, "Updated POI isMapIndicatorQuest must be true")
end

local function TestQuestPOTrackerSameFrameQuestPOIUpdate()
  local runtime = NewRuntime({ "Modules/Trackers/QuestPOI.lua" })
  local env = runtime.env

  local questID = 12345
  env.C_QuestLog = {
    GetMapForQuestPOIs = function() return 1453 end,
    ---@param uiMapID number
    GetQuestsOnMap = function(uiMapID)
      if uiMapID ~= 1453 then return {} end
      return { { questID = questID, mapID = 1453, x = 0.5, y = 0.5 } }
    end,
  }

  runtime.core.StartCapture("quest poi same-frame update test")

  -- The event arrives in the same frame as the capture's immediate sample
  questID = 67890
  SendEvent(runtime, "QUEST_POI_UPDATE")
  local stream = Session(runtime).functions["C_QuestLog.GetQuestsOnMap"][1453]
  assert(#stream == 1, "Same-frame event must not sample immediately, got " .. #stream)

  AdvanceTo(runtime, 0)

  stream = Session(runtime).functions["C_QuestLog.GetQuestsOnMap"][1453]
  assert(#stream == 2, "Next frame must sample the update, got " .. #stream)
  assert(stream[2].v[1].questID == 67890, "Next-frame sample must reflect the updated POI")
end

-- These tests model restriction flags; native secret-value enforcement is verified in the game client.
local function TestRestrictedUnitIdentityDoesNotInterruptCapture()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local restrictedGuid = "Creature-0-1-1-1-123-000001"
  local npcGuid = "Creature-0-1-1-1-456-000002"
  local targetGuid, restricted = restrictedGuid, true
  runtime.env.issecretvalue = function(value) return restricted and value == restrictedGuid end
  runtime.env.UnitGUID = function(token)
    if token == "target" then return targetGuid end
    if token == "npc" then return npcGuid end
    if token == "questnpc" then return "Player-1-000001" end
  end
  runtime.env.UnitName = function(token)
    if token == "target" then
      assert(not restricted, "A restricted unit's name must not be sampled")
      if targetGuid then return "Creature" end
    elseif token == "npc" then return "Quest giver" end
  end
  runtime.env.C_GossipInfo = {
    GetAvailableQuests = function() return {{questID = 123}} end,
    GetActiveQuests = function() return {} end,
  }
  runtime.core.StartCapture("restricted identity")
  SendEvent(runtime, "GOSSIP_SHOW")
  local functions = Session(runtime).functions
  assert(#functions.UnitGUID.target == 0 and #functions.UnitName.target == 0, "Restricted identity must not be recorded")
  assert(#functions.UnitGUID.questnpc == 1 and functions.UnitGUID.questnpc[1].v == nil, "Readable player identity must be recorded as no unit")
  assert(functions.UnitGUID.npc[1].v == npcGuid, "Other readable units must still be recorded")
  assert(functions["C_GossipInfo.GetAvailableQuests"][1].v[1].questID == 123, "Gossip recording must continue")
  restricted = false
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitGUID.target == 1 and functions.UnitGUID.target[1].v == restrictedGuid, "Readable identity must resume recording")
  assert(functions.UnitName.target[1].v[1] == "Creature", "Readable name must resume recording")
  restricted = true
  AdvanceTo(runtime, 2)
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitGUID.target == 1 and #functions.UnitName.target == 1, "A restriction must not invent a nil observation")
  targetGuid, restricted = nil, false
  AdvanceTo(runtime, 3)
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(#functions.UnitGUID.target == 2 and functions.UnitGUID.target[2].v == nil, "A real nil observation must still be recorded")
end

local function TestRestrictedLootSourcePreservesOtherLootData()
  local runtime = NewRuntime({ "Modules/Trackers/Loot.lua" })
  local guid = "Creature-0-1-1-1-123-000001"
  local restricted = true
  runtime.env.issecretvalue = function(value) return restricted and value == guid end
  runtime.env.GetNumLootItems = function() return 1 end
  runtime.env.GetLootSlotInfo = function() return "icon", "Item", 1, 0, 1, false, false, 0, true end
  runtime.env.GetLootSourceInfo = function() return guid, 1 end
  runtime.env.GetLootSlotLink = function() return "itemlink" end
  runtime.env.GetLootSlotType = function() return 1 end
  runtime.core.StartCapture("restricted loot source")
  SendEvent(runtime, "LOOT_READY")
  local functions = Session(runtime).functions
  assert(#functions.GetLootSourceInfo[1] == 0, "Restricted loot source must be discarded")
  assert(functions.GetLootSlotLink[1][1].v == "itemlink", "The item link must remain usable")
  assert(functions.GetLootSlotInfo[1][1].v[2] == "Item", "Other item information must remain usable")
  restricted = false
  AdvanceTo(runtime, 1)
  SendEvent(runtime, "LOOT_READY")
  assert(functions.GetLootSourceInfo[1][1].v[1] == guid, "Readable source must resume recording")
end

local function TestGameObjectTrackerRecordsObjectName()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  runtime.env.TooltipDataProcessor = {
    AddTooltipPostCall = function(tooltipType, callback)
      -- Simulate the callback being called with Object tooltip data
      if tooltipType == 4 then -- Enum.TooltipDataType.Object
        callback(nil, {
          type = 4, -- Enum.TooltipDataType.Object
          -- Note: Object tooltips don't include GUID in practice
          guid = nil,
          lines = {
            { type = 2, leftText = "Copper Vein", rightText = "" }, -- Enum.TooltipDataLineType.UnitName
            { type = 1, leftText = "Requires Mining (1)", rightText = "" },
          },
        })
      end
    end,
  }
  runtime.env.Enum = {
    TooltipDataType = { Object = 4 },
    TooltipDataLineType = { UnitName = 2 },
  }

  runtime.core.StartCapture("game object test")

  local session = Session(runtime)
  local functions = session.functions

  -- Verify GameObjectName stream recorded
  assert(functions.GameObjectName, "GameObjectName stream must exist")
  assert(#functions.GameObjectName >= 1, "GameObjectName must have entry")
  assert(functions.GameObjectName[1].v == "Copper Vein", "GameObjectName must be 'Copper Vein'")

  -- GameObjectGUID marks the missing GUID, as on Forever
  assert(#functions.GameObjectGUID == 1 and functions.GameObjectGUID[1].v == "", "GameObjectGUID must be empty without a GUID")
end

local function TestGameObjectTrackerSkipsUnreadableUnitNameLine()
  local secretMarker = {}
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  -- Simulate WoW's issecretvalue for tainted data
  runtime.env.issecretvalue = function(value) return value == secretMarker end

  runtime.env.TooltipDataProcessor = {
    AddTooltipPostCall = function(tooltipType, callback)
      if tooltipType == 4 then -- Enum.TooltipDataType.Object
        callback(nil, {
          type = 4,
          lines = {
            -- The UnitName line is secret/tainted - name must stay unset
            { type = 2, leftText = secretMarker, rightText = "" },
            -- A readable description line must not be used as a fallback
            { type = 1, leftText = "Requires Mining (1)", rightText = "" },
          },
        })
      end
    end,
  }
  runtime.env.Enum = {
    TooltipDataType = { Object = 4 },
    TooltipDataLineType = { UnitName = 2 },
  }

  runtime.core.StartCapture("game object unreadable unit name")

  local session = Session(runtime)
  local functions = session.functions

  -- No name must be recorded: the UnitName line exists but is unreadable,
  -- and the description line must never be used as a stand-in for the name.
  assert(functions.GameObjectName == nil or #functions.GameObjectName == 0,
    "GameObjectName must not record when the UnitName line is unreadable")
end

---@param runtime TestRuntime
---@param tooltips table[] Tooltip data handed to the Object post-call, in order
local function InstallObjectTooltips(runtime, tooltips)
  runtime.env.TooltipDataProcessor = {
    AddTooltipPostCall = function(tooltipType, callback)
      if tooltipType == 4 then -- Enum.TooltipDataType.Object
        for _, data in ipairs(tooltips) do callback(nil, data) end
      end
    end,
  }
  runtime.env.Enum = {
    TooltipDataType = { Object = 4 },
    TooltipDataLineType = { UnitName = 2 },
  }
end

local function TestGameObjectTrackerRecordsFirstLineWithoutUnitNameLine()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  -- The shape Forever sends: the name is a default line, followed by quest lines.
  InstallObjectTooltips(runtime, { {
    type = 4,
    lines = {
      { type = 0, leftText = "Crate with Holes" },
      { type = 17, leftText = "Blueleaf Tubers" },
      { type = 8, leftText = "0/1 Crate With Holes" },
    },
  } })

  runtime.core.StartCapture("game object forever tooltip")

  local stream = Session(runtime).functions.GameObjectName
  assert(#stream == 1 and stream[1].v == "Crate with Holes", "GameObjectName must be the first tooltip line")
end

local function TestGameObjectTrackerPrefersUnitNameLine()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  runtime.env.issecretvalue = function(value) return value == "secret-guid" end
  InstallObjectTooltips(runtime, {
    { type = 4, guid = "GameObject-0-1-1-1-673206-0000399", lines = {
      { type = 0, leftText = "Locked" },
      { type = 2, leftText = "Stolen Explosives" },
    } },
    { type = 4, guid = "secret-guid", lines = { { type = 0, leftText = "Someplayer" } } },
  })

  runtime.core.StartCapture("game object unit name line")

  local stream = Session(runtime).functions.GameObjectName
  assert(#stream == 1 and stream[1].v == "Stolen Explosives",
    "GameObjectName must prefer the UnitName line and skip a restricted GUID")
end

local function TestGameObjectTrackerRecordsObjectGUID()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  local explosivesA = "GameObject-0-1-1-1-673206-0000399"
  local explosivesB = "GameObject-0-1-1-1-673207-0000400"
  InstallObjectTooltips(runtime, {
    { type = 4, guid = explosivesA, lines = { { type = 0, leftText = "Stolen Explosives" } } },
    { type = 4, guid = explosivesA, lines = { { type = 0, leftText = "Stolen Explosives" } } },
    { type = 4, guid = explosivesB, lines = { { type = 0, leftText = "Stolen Explosives" } } },
    { type = 4, lines = { { type = 0, leftText = "Crate with Holes" } } },
    { type = 4, guid = explosivesA, lines = { { type = 0, leftText = "Stolen Explosives" } } },
    { type = 4, guid = "Creature-0-1-1-1-1-000001", lines = { { type = 0, leftText = "Crate with Holes" } } },
  })

  runtime.core.StartCapture("game object guid")

  local functions = Session(runtime).functions
  local names, guids = functions.GameObjectName, functions.GameObjectGUID
  local expected = {
    { "Stolen Explosives", explosivesA },
    { "Stolen Explosives", explosivesB },
    { "Crate with Holes", "" },
    { "Stolen Explosives", explosivesA },
  }
  assert(#names == #expected and #guids == #expected, "Both streams must have one entry per changed tooltip")
  for i, pair in ipairs(expected) do
    assert(names[i].v == pair[1] and guids[i].v == pair[2],
      string.format("Entry %d must be %s / %q, got %s / %q", i, pair[1], pair[2], names[i].v, guids[i].v))
    assert(names[i].t == guids[i].t and names[i].tp == guids[i].tp, "Name and GUID must be recorded at the same time")
  end
end

local function TestGameObjectTrackerSkipsNonObjectTooltips()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  InstallObjectTooltips(runtime, {
    { type = 2, lines = { { type = 0, leftText = "Someplayer" } } }, -- a unit tooltip
    { type = 4, guid = "Player-1-000001", lines = { { type = 0, leftText = "Someplayer" } } },
    { type = 4, guid = "Pet-0-1-1-1-416-0100000001", lines = { { type = 0, leftText = "Raichu" } } },
  })

  runtime.core.StartCapture("game object non object tooltips")

  local stream = Session(runtime).functions.GameObjectName
  assert(#stream == 0, "GameObjectName must not record unit, player or pet tooltips")
end

local function TestGameObjectTrackerRedactsPlayerNamesInObjectNames()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua" })
  runtime.env.UnitName = function(unit)
    if unit == "player" then
      return "Tester"
    end
  end
  InstallObjectTooltips(runtime, { { type = 4, lines = { { type = 0, leftText = "Tester's Portal" } } } })

  runtime.core.StartCapture("game object player name")

  local stream = Session(runtime).functions.GameObjectName
  assert(#stream == 1 and stream[1].v ~= "Tester's Portal" and (not stream[1].v:find("Tester")),
    "GameObjectName must redact player names: " .. tostring(stream[1] and stream[1].v))
end

---Whether any string anywhere in a value (keys included) contains needle.
---@param value any
---@param needle string
---@return boolean
local function ContainsString(value, needle)
  if type(value) == "string" then return value:find(needle, 1, true) ~= nil end
  if type(value) ~= "table" then return false end
  for key, field in pairs(value) do
    if ContainsString(key, needle) or ContainsString(field, needle) then return true end
  end
  return false
end

---@class NameplateUnit
---@field guid string
---@field name string
---@field controlled any UnitPlayerControlled answer; a boolean or a restricted (secret) value

---Nameplate tokens mapped to the unit each one currently shows.
---@param runtime TestRuntime
---@param units table<string, NameplateUnit>
local function MockNameplateUnits(runtime, units)
  runtime.env.UnitGUID = function(token) return units[token] and units[token].guid end
  runtime.env.UnitName = function(token) return units[token] and units[token].name, nil end
  runtime.env.UnitPlayerControlled = function(token) return units[token] and units[token].controlled or false end
end

local function TestNameplatesRecordOnlyWorldCreatures()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  -- Restricted values: a boolean stand-in and a GUID string that would otherwise pass the filter.
  local secret = {}
  local secretGUID = "Creature-0-5251-0-12-6-000099999"
  runtime.env.issecretvalue = function(value) return value == secret or value == secretGUID end
  local npc = { guid = "Creature-0-5251-0-12-6-000012345", name = "Kobold Vermin" }
  local units = {
    nameplate1 = npc,
    nameplate2 = { guid = "Player-4620-00572164", name = "Someplayer" },
    nameplate3 = { guid = "Pet-0-5251-0-12-165189-000001", name = "Fluffypet" },
    nameplate4 = { guid = "Creature-0-5251-0-12-416-000001", name = "Imp", controlled = true },
    nameplate5 = { guid = "GameObject-0-5251-0-12-1617-000001", name = "Silverleaf" },
    nameplate6 = { guid = "Vehicle-0-5251-0-12-28605-000001", name = "Havenshire Stallion" },
    nameplate7 = { guid = "Unknown-0-1", name = "Mystery" },
    nameplate8 = { guid = "Creature-0-5251-0-12-31216-000001", name = "Mirror Image", controlled = secret },
    target = { guid = "Creature-0-5251-0-12-7-000001", name = "Target Mob" },
  }
  MockNameplateUnits(runtime, units)
  runtime.core.StartCapture("nameplates")
  local session = Session(runtime)
  local functions = session.functions --[[@as table<string, any>]]
  local guids = functions.UnitGUID
  local targetEntries = #guids.target

  for i = 1, 8 do SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate" .. i) end
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "target")

  assert(guids.nameplate1[1].v == npc.guid and guids.nameplate6[1].v:find("^Vehicle%-"),
    "Creature and vehicle nameplates record their GUID")
  for _, token in ipairs({ "nameplate2", "nameplate3", "nameplate4", "nameplate5", "nameplate7", "nameplate8" }) do
    assert(#guids[token] == 1 and guids[token][1].v == nil, token .. " must be recorded as nil, never as its GUID")
  end
  assert(#guids.target == targetEntries, "Only nameplate tokens are sampled from NAME_PLATE_UNIT_ADDED")

  -- The same NPC re-added is change-only; a player taking over the token replaces it with nil.
  runtime.now = 5
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  units.nameplate1 = units.nameplate2
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  assert(#guids.nameplate1 == 2 and guids.nameplate1[2].v == nil and guids.nameplate1[2].t == 5,
    "A reused token never keeps answering with its previous NPC")

  -- Inside instances: a readable creature is recorded (Classic Questie draws dungeon icons),
  -- a restricted GUID as Forever returns there records nil, and so does a failed call.
  runtime.env.IsInInstance = function() return true, "party" end
  units.nameplate1 = npc
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  assert(#guids.nameplate1 == 3 and guids.nameplate1[3].v == npc.guid, "Nameplates are sampled inside instances")
  units.nameplate1 = { guid = secretGUID, name = "Restricted" }
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  assert(#guids.nameplate1 == 4 and guids.nameplate1[4].v == nil, "A restricted GUID records nil, like any withheld unit")
  units.nameplate1 = npc
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  runtime.env.UnitGUID = function() error("token not available to addons") end
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate1")
  assert(#guids.nameplate1 == 6 and guids.nameplate1[6].v == nil, "A failed UnitGUID call records nil")
  assert(not ContainsString(session, secretGUID), "A restricted GUID never reaches the session")

  for token in pairs(functions.UnitName) do
    assert(not token:find("^nameplate"), "Nameplate names are never recorded")
  end
  for _, needle in ipairs({ "Player-", "Someplayer", "Pet-", "Fluffypet", "Imp", "GameObject-", "Mystery", "Mirror Image", "Kobold" }) do
    assert(not ContainsString(session, needle), "Withheld nameplate data leaked into the session: " .. needle)
  end
end

local function TestInteractionWindowsRecordTheirUnit()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  ---@type table<string, NameplateUnit>
  local units = {}
  MockNameplateUnits(runtime, units)
  runtime.core.StartCapture("interaction windows")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local guids, names = functions.UnitGUID.npc, functions.UnitName.npc

  -- A mailbox (17) has no closing event of its own, so only HIDE clears its unit.
  runtime.now = 10
  units.npc = { guid = "GameObject-0-5251-0-12-142075-000001", name = "Mailbox" }
  SendEvent(runtime, "PLAYER_INTERACTION_MANAGER_FRAME_SHOW", 17)
  runtime.now = 15
  units.npc = nil
  SendEvent(runtime, "PLAYER_INTERACTION_MANAGER_FRAME_HIDE", 17)
  assert(#guids == 3, "The unit is recorded at capture start, SHOW and HIDE, got " .. #guids)
  assert(guids[2].t == 10 and guids[2].v == "GameObject-0-5251-0-12-142075-000001" and names[2].v[1] == "Mailbox", "SHOW records the window's object")
  assert(guids[3].t == 15 and guids[3].v == nil and names[3].v[1] == nil, "HIDE clears the window's object")

  -- An innkeeper (20) opens no window with events of its own.
  runtime.now = 20
  units.npc = { guid = "Creature-0-5251-0-12-295-000001", name = "Innkeeper Farley" }
  SendEvent(runtime, "PLAYER_INTERACTION_MANAGER_FRAME_SHOW", 20)
  assert(#guids == 4 and guids[4].t == 20 and guids[4].v == units.npc.guid, "SHOW records the window's NPC")

  local events = Session(runtime).events
  assert(#events == 3 and events[1].e == "PLAYER_INTERACTION_MANAGER_FRAME_SHOW" and events[1].a[1] == 17, "SHOW is recorded with its type")
  assert(events[2].e == "PLAYER_INTERACTION_MANAGER_FRAME_HIDE" and events[2].a[1] == 17, "HIDE is recorded with its type")
end

local function TestTradePartnerIsNotRecorded()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  ---@type table<string, NameplateUnit>
  local units = { npc = { guid = "Creature-0-5251-0-12-295-000001", name = "Innkeeper Farley" } }
  MockNameplateUnits(runtime, units)
  runtime.core.StartCapture("trade")
  local session = Session(runtime)
  local functions = session.functions --[[@as table<string, any>]]

  units.npc = { guid = "Player-4620-00572164", name = "Grimtotem" }
  SendEvent(runtime, "PLAYER_INTERACTION_MANAGER_FRAME_SHOW", 1)
  local guids, names = functions.UnitGUID.npc, functions.UnitName.npc
  assert(#guids == 2 and guids[2].v == nil and names[2].v[1] == nil, "A trade partner is recorded as no unit, so the last NPC does not linger")
  SendEvent(runtime, "PLAYER_INTERACTION_MANAGER_FRAME_HIDE", 1)
  assert(not ContainsString(session, "Grimtotem") and not ContainsString(session, "Player-"), "A trade partner's name and GUID are never recorded")
end

local function TestHiddenUnitIsToldFromNoUnit()
  local runtime = NewRuntime({ "Modules/Trackers/UnitInteraction.lua" })
  local secretGUID = "Creature-0-5251-36-12-644-000099999"
  local npcGUID = "Creature-0-5251-0-12-295-000001"
  ---@type table<string, string?>
  local guids = {}
  local fails = false
  runtime.env.issecretvalue = function(value) return value == secretGUID end
  runtime.env.UnitGUID = function(token)
    if fails then error("token not available to addons") end
    return guids[token]
  end
  runtime.env.UnitName = function(token) return guids[token] and "Some unit", nil end
  runtime.env.UnitPlayerControlled = function() return false end
  runtime.core.StartCapture("hidden units")
  local session = Session(runtime)
  local functions = session.functions --[[@as table<string, any>]]
  local secrecy, recorded = functions.UnitGUIDIsSecret, functions.UnitGUID.target

  ---@param now number
  ---@param guid string?
  local function Target(now, guid)
    runtime.now = now
    guids.target = guid
    SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  end

  -- Outside instances nothing is hidden, and nothing is recorded about it.
  Target(1, npcGUID)
  Target(2, nil)
  assert(next(secrecy) == nil, "No stream before the first hidden unit")

  Target(3, secretGUID)
  Target(4, secretGUID)
  assert(#secrecy.target == 1 and secrecy.target[1].t == 3 and secrecy.target[1].v == true, "A hidden unit is recorded once")
  assert(#recorded == 3 and recorded[3].t == 2, "A hidden unit adds no GUID")

  Target(5, nil)
  assert(#secrecy.target == 2 and secrecy.target[2].t == 5 and secrecy.target[2].v == false, "No unit is told from a hidden unit")
  Target(6, secretGUID)
  Target(7, npcGUID)
  assert(#secrecy.target == 4 and secrecy.target[4].t == 7 and secrecy.target[4].v == false, "So is a readable unit")
  assert(recorded[#recorded].t == 7 and recorded[#recorded].v == npcGUID, "A readable unit is recorded after a hidden one")

  -- A call that fails tells nothing about the unit.
  Target(8, secretGUID)
  local entries = #secrecy.target
  fails = true
  Target(9, nil)
  assert(#secrecy.target == entries, "A failed call is no observation")
  fails = false

  -- Nameplates
  guids.nameplate3 = secretGUID
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate3")
  assert(#secrecy.nameplate3 == 1 and secrecy.nameplate3[1].v == true, "A hidden nameplate unit is recorded")
  guids.nameplate3 = npcGUID
  SendEvent(runtime, "NAME_PLATE_UNIT_ADDED", "nameplate3")
  assert(#secrecy.nameplate3 == 2 and secrecy.nameplate3[2].v == false, "A readable unit on a reused nameplate is recorded")
  assert(secrecy.npc == nil and secrecy.nameplate1 == nil, "Tokens without hidden units have no stream")

  assert(not ContainsString(session, secretGUID), "The hidden GUID itself is never recorded")

  runtime.core.SaveCapture()
  runtime.core.StartCapture("next capture")
  SendEvent(runtime, "PLAYER_TARGET_CHANGED")
  assert(next(Session(runtime).functions.UnitGUIDIsSecret) == nil, "A new capture starts without hidden units")
end

local function TestGhostStateIsRecorded()
  local runtime = NewRuntime({ "Modules/Trackers/GhostState.lua" })
  local isGhost = false
  runtime.env.UnitIsGhost = function(unit) return unit == "player" and isGhost end
  runtime.core.StartCapture("ghost state")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local stream = functions.UnitIsGhost.player
  assert(#stream == 1 and stream[1].t == 0 and stream[1].v == false, "The state is recorded at capture start")

  local entries = 1
  for index, event in ipairs({ "PLAYER_ALIVE", "PLAYER_UNGHOST", "PLAYER_ENTERING_WORLD", "PLAYER_DEAD" }) do
    isGhost = not isGhost
    runtime.now = index * 10
    SendEvent(runtime, event)
    SendEvent(runtime, event)
    entries = entries + 1
    assert(#stream == entries and stream[entries].t == index * 10 and stream[entries].v == isGhost, event .. " must record the changed state once")
  end

  local events = Session(runtime).events
  assert(events[1].e == "PLAYER_ALIVE" and events[3].e == "PLAYER_UNGHOST" and events[7].e == "PLAYER_DEAD", "Dying and resurrecting are recorded as events")
end

local function TestFailingGhostStateIsReported()
  local runtime = NewRuntime({ "Modules/Trackers/GhostState.lua", "Modules/Trackers/GroupState.lua" })
  local fails = true
  ---@type any[]
  local reported = {}
  runtime.env.geterrorhandler = function() return function(err) reported[#reported + 1] = err end end
  runtime.env.UnitIsGhost = function()
    if fails then error("not available") end
    return true
  end
  runtime.env.IsInGroup = function() return false end
  runtime.env.GetNumGroupMembers = function() return 0 end
  runtime.core.StartCapture("failing ghost state")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  assert(#reported == 1 and tostring(reported[1]):find("not available", 1, true), "The error is reported once")
  assert(#functions.UnitIsGhost.player == 0, "A failed call records nothing")
  assert(functions.IsInGroup, "The other trackers still start")

  fails = false
  SendEvent(runtime, "PLAYER_ALIVE")
  assert(#functions.UnitIsGhost.player == 1 and functions.UnitIsGhost.player[1].v == true, "Recording resumes when the call works again")
end

local function TestTrivialRangeFollowsTheLevelOnForever()
  local runtime = NewRuntime({ "Modules/Trackers/UnitLevel.lua" })
  local level, range = 33, 7
  runtime.env.UnitLevel = function(unit) return unit == "player" and level or nil end
  runtime.env.C_QuestLog = { GetTrivialRange = function() return range end }
  -- Forever has no such global; this one stands for another addon's.
  runtime.env.GetQuestGreenRange = function() return 99 end
  runtime.core.StartCapture("trivial range")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local stream = functions["C_QuestLog.GetTrivialRange"]
  assert(#stream == 1 and stream[1].t == 0 and stream[1].v == 7, "The range is recorded at capture start")
  assert(functions.GetQuestGreenRange == nil, "Another addon's GetQuestGreenRange must not be recorded")

  -- The client still answers for the old level when PLAYER_LEVEL_UP fires.
  runtime.now = 10
  SendEvent(runtime, "PLAYER_LEVEL_UP", 34)
  level, range = 34, 8
  runtime.now = 11
  SendEvent(runtime, "SPELLS_CHANGED")
  assert(#stream == 2 and stream[2].t == 11 and stream[2].v == 8, "A new range is recorded once, when the client answers with it")
  assert(functions.UnitLevel.player[2].t == 11 and functions.UnitLevel.player[2].v == 34, "The level is recorded with it")
end

local function TestQuestGreenRangeOnClassic()
  local runtime = NewRuntime({ "Modules/Trackers/UnitLevel.lua" })
  runtime.env.UnitLevel = function() return 20 end
  runtime.env.C_QuestLog = {}
  runtime.env.GetQuestGreenRange = function() return 5 end
  runtime.core.StartCapture("green range")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  assert(#functions.GetQuestGreenRange == 1 and functions.GetQuestGreenRange[1].v == 5, "Clients without GetTrivialRange record GetQuestGreenRange")
  assert(functions["C_QuestLog.GetTrivialRange"] == nil, "An API the client lacks has no stream")
end

local function TestLevelIsRecordedWithoutAWorkingRange()
  for _, case in ipairs({ "no API", "failing API" }) do
    local runtime = NewRuntime({ "Modules/Trackers/UnitLevel.lua" })
    local level = 20
    ---@type any[]
    local reported = {}
    runtime.env.UnitLevel = function() return level end
    runtime.env.geterrorhandler = function() return function(err) reported[#reported + 1] = err end end
    if case == "failing API" then
      runtime.env.GetQuestGreenRange = function() error("not available") end
    end
    runtime.core.StartCapture(case)
    level = 21
    SendEvent(runtime, "SPELLS_CHANGED")
    local functions = Session(runtime).functions --[[@as table<string, any>]]
    assert(#functions.UnitLevel.player == 2 and functions.UnitLevel.player[2].v == 21, case .. ": the level must still be recorded")
    assert(#reported == (case == "failing API" and 2 or 0), case .. ": errors are reported, a missing API is none")
  end
end

---Starts a capture with the PlayerIdentity tracker and returns its function streams.
---@param mocks table<string, any> Globals of the client under test
---@return table<string, any> functions
local function PlayerIdentityStreams(mocks)
  local runtime = NewRuntime({ "Modules/Trackers/PlayerIdentity.lua" })
  local env = runtime.env
  env.UnitRace = function() return "Orc", "Orc", 2 end
  env.UnitClass = function() return "Warrior", "WARRIOR", 1 end
  env.UnitSex = function() return 2 end
  env.UnitFactionGroup = function() return "Horde", "Horde" end
  env.GetBuildInfo = function() return "1.15.9", "70003", "Oct 14 2026", 11509 end
  for name, mock in pairs(mocks) do env[name] = mock end
  runtime.core.StartCapture("player identity")
  return Session(runtime).functions --[[@as table<string, any>]]
end

local function TestRealmRulesAreRecordedOnce()
  local functions = PlayerIdentityStreams({
    C_GameRules = { IsHardcoreActive = function() return true end },
    C_Seasons = { HasActiveSeason = function() return true end, GetActiveSeason = function() return 3 end },
    issecurevariable = function(name) return name == "C_Seasons" end,
  })
  for key, expected in pairs({ ["C_GameRules.IsHardcoreActive"] = true, ["C_Seasons.HasActiveSeason"] = true, ["C_Seasons.GetActiveSeason"] = 3 }) do
    local stream = functions[key]
    assert(#stream == 1 and stream[1].t == 0 and stream[1].v == expected, key .. " is recorded at capture start")
  end

  functions = PlayerIdentityStreams({
    C_Seasons = { HasActiveSeason = function() return false end, GetActiveSeason = function() return nil end },
    issecurevariable = function(name) return name == "C_Seasons" end,
  })
  assert(functions["C_Seasons.HasActiveSeason"][1].v == false, "A realm without a season is recorded")
  assert(#functions["C_Seasons.GetActiveSeason"] == 1 and functions["C_Seasons.GetActiveSeason"][1].v == nil, "So is the missing season")
  assert(functions["C_GameRules.IsHardcoreActive"] == nil, "An API the client lacks has no stream")
end

local function TestAddonsSeasonStandInIsNotRecorded()
  -- Questie defines C_Seasons on clients that have none, and loads before QuestieTrace.
  local functions = PlayerIdentityStreams({
    C_GameRules = { IsHardcoreActive = function() return false end },
    C_Seasons = { HasActiveSeason = function() return false end, GetActiveSeason = function() return 0 end },
    issecurevariable = function() return false, "Questie" end,
  })
  assert(functions["C_Seasons.HasActiveSeason"] == nil and functions["C_Seasons.GetActiveSeason"] == nil, "Another addon's answers must not be recorded")
  assert(functions["C_GameRules.IsHardcoreActive"][1].v == false, "The client's own rule is recorded")
end

local function TestFailingRealmRuleIsReported()
  ---@type any[]
  local reported = {}
  local functions = PlayerIdentityStreams({
    C_GameRules = { IsHardcoreActive = function() error("not available") end },
    C_Seasons = { HasActiveSeason = function() return true end, GetActiveSeason = function() return 2 end },
    issecurevariable = function(name) return name == "C_Seasons" end,
    geterrorhandler = function() return function(err) reported[#reported + 1] = err end end,
  })
  assert(#reported == 1, "The failing call is reported")
  assert(functions["C_Seasons.GetActiveSeason"][1].v == 2 and functions.UnitRace.player[1].v[3] == 2, "Everything else is still recorded")
end

local function TestDisplayRecordsOnlyAllowlistedCVars()
  local runtime = NewRuntime({ "Modules/Trackers/Display.lua" })
  local env = runtime.env
  local cvars = { uiScale = "0.65", useUiScale = "0", questPOI = "1", closedInfoFrames = "\002@@B", softTargetInteract = "3", realmName = "Secret Realm" }
  env.GetCVar = function(name) return cvars[name] end
  env.GetPhysicalScreenSize = function() return 2560, 1440 end
  env.GetScreenWidth = function() return 1920 end
  env.GetScreenHeight = function() return 1080 end
  env.UIParent.GetScale = function() return 0.711 end
  runtime.core.StartCapture("display")
  local session = Session(runtime)
  local functions = session.functions --[[@as table<string, any>]]
  local cvarStreams = functions.GetCVar

  local size = functions.GetPhysicalScreenSize[1].v
  assert(size.n == 2 and size[1] == 2560 and size[2] == 1440, "Physical screen size is a packed tuple")
  assert(functions["UIParent:GetScale"][1].v == 0.711 and functions.GetScreenHeight[1].v == 1080,
    "UI scale and screen size are recorded at capture start")
  assert(cvarStreams.uiscale[1].v == "0.65" and cvarStreams.uiScale == nil, "CVar streams are keyed by lowercase name")
  assert(#cvarStreams.mapfade == 1 and cvarStreams.mapfade[1].v == nil, "A nil CVar answer is recorded explicitly")
  assert(cvarStreams.closedinfoframes[1].v == "\002@@B", "The help-tip bitfield is recorded as the raw string")
  assert(cvarStreams.softtargetinteract[1].v == "3", "Whether the interact key is on is recorded, for the SoftInteract tracker")

  -- SetCVar can pass an event name instead of the CVar name, so any update re-reads the allowlist.
  cvars.questPOI = "0"
  SendEvent(runtime, "CVAR_UPDATE", "QUEST_POI", "0")
  SendEvent(runtime, "CVAR_UPDATE", "realmName", "Secret Realm")
  SendEvent(runtime, "UI_SCALE_CHANGED")

  assert(#cvarStreams.questpoi == 2 and cvarStreams.questpoi[2].v == "0", "A CVar change is recorded whatever CVAR_UPDATE names")
  assert(#cvarStreams.mapfade == 1 and #functions.GetScreenWidth == 1, "Unchanged values are not re-appended")
  local recorded = {}
  for _, entry in ipairs(session.events) do recorded[entry.e] = (recorded[entry.e] or 0) + 1 end
  assert(recorded.CVAR_UPDATE == nil and recorded.UI_SCALE_CHANGED == 1, "CVAR_UPDATE is a private trigger, never recorded")
  assert(not ContainsString(session, "Secret Realm") and not ContainsString(session, "realmName"),
    "CVars outside the allowlist must never reach the session")
end

local function TestQuestDialogRecordsRewardItems()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local env = runtime.env
  local counts = { choice = 0, reward = 0, required = 0 }
  env.GetNumQuestChoices = function() return counts.choice end
  env.GetNumQuestRewards = function() return counts.reward end
  env.GetNumQuestItems = function() return counts.required end
  ---@param itemType string
  ---@param index number
  env.GetQuestItemInfo = function(itemType, index)
    return itemType .. " item " .. index, 134400 + index, 1, 2, true, 1000 + index, nil
  end
  ---@param itemType string
  env.GetQuestItemLink = function(itemType, index)
    if itemType == "required" then return nil end
    return "|Hitem:" .. (1000 + index) .. "|h[" .. itemType .. "]|h"
  end
  env.GetRewardSkillPoints = function() return nil, nil, nil end
  env.UnitName = function(token) if token == "player" then return "Testplayer" end end
  local title
  env.GetRewardTitle = function() return title end
  runtime.core.StartCapture("quest rewards")

  counts.choice, counts.reward, counts.required = 2, 1, 1
  title = "Testplayer the Explorer"
  SendEvent(runtime, "QUEST_DETAIL")

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local choice = functions.GetQuestItemInfo.choice
  assert(choice[2][1].v.n == 7 and choice[2][1].v[6] == 1002 and choice[3] == nil,
    "Item info is a raw tuple per [type][index], read only within the count")
  assert(functions.GetQuestItemInfo.reward[1][1].v[1] == "reward item 1", "Fixed rewards are keyed by the reward type")
  assert(#functions.GetQuestItemLink.required[1] == 1 and functions.GetQuestItemLink.required[1][1].v == nil,
    "A nil item link is recorded explicitly")
  local skill = functions.GetRewardSkillPoints
  assert(skill[#skill].v.n == 3, "Reward skill points keep their three-value tuple")
  local titles = functions.GetRewardTitle
  assert(titles[#titles].v == "<name> the Explorer", "Reward titles are sanitized")
  assert(not ContainsString(Session(runtime), "Testplayer"), "The player's name never reaches the session")
end

local function TestQuestDialogRecordsMistsRewardCurrencies()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local env = runtime.env
  env.GetNumRewardCurrencies = function() return 1 end
  env.GetMaxRewardCurrencies = function() return 2 end
  ---@param itemType string
  ---@param index number
  env.GetQuestCurrencyInfo = function(itemType, index)
    if itemType == "reward" and index == 1 then return "Justice Points", 463446, 75, 1 end
  end
  ---@param index number
  env.GetQuestCurrencyID = function(_, index) if index == 1 then return 395 end end
  runtime.core.StartCapture("reward currencies")
  SendEvent(runtime, "QUEST_COMPLETE")

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local info, ids = functions.GetQuestCurrencyInfo.reward, functions.GetQuestCurrencyID.reward
  assert(info[1][1].v.n == 4 and info[1][1].v[3] == 75 and ids[1][1].v == 395, "Reward currencies keep their raw tuple and ID")
  -- Mists' quest frame reads every slot up to GetMaxRewardCurrencies(), past the count.
  assert(#info[2] == 1 and info[2][1].v.n == 0 and #ids[2] == 1 and ids[2][1].v == nil,
    "Slots past the count are read up to the maximum, as Blizzard's frame does")
  assert(functions.GetNumRewardCurrencies[1].v == 1 and functions.GetMaxRewardCurrencies[1].v == 2,
    "Both bounds are recorded")
  assert(functions["C_QuestOffer.GetQuestRewardCurrencyInfo"] == nil, "Forever's API creates no stream on Mists")
end

---Runtime with Forever's reward currency APIs: GetQuestCurrencyID answers 0 for an
---empty slot, GetQuestRewardCurrencyInfo a fresh table per call or nil. Slot 1
---holds the currency.
---@return TestRuntime runtime
---@return { amount: number, bonus: number } reward
local function ForeverRewardCurrencyRuntime()
  local runtime = NewRuntime({ "Modules/Trackers/QuestDialog.lua" })
  local env = runtime.env
  local reward = { amount = 3, bonus = 0 }
  env.GetMaxRewardCurrencies = function() return 2 end
  env.GetQuestCurrencyID = function(_, index) return index == 1 and 3402 or 0 end
  env.C_QuestOffer = {
    ---@param itemType string
    ---@param index number
    GetQuestRewardCurrencyInfo = function(itemType, index)
      if itemType ~= "reward" or index ~= 1 then return nil end
      return {
        texture = 132996, name = "A Currency", currencyID = 3402, quality = 1, baseRewardAmount = reward.amount,
        bonusRewardAmount = reward.bonus, totalRewardAmount = reward.amount + reward.bonus, questRewardContextFlags = 0,
      }
    end,
  }
  return runtime, reward
end

local function TestQuestDialogRecordsForeverRewardCurrencies()
  local runtime, reward = ForeverRewardCurrencyRuntime()
  runtime.core.StartCapture("reward currency amounts")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local info = functions["C_QuestOffer.GetQuestRewardCurrencyInfo"].reward
  assert(#info[1] == 1, "An identical (fresh) table is not re-appended by the delayed samples")
  assert(runtime.core.DeepCompare(info[1][1].v, { currencyID = 3402, baseRewardAmount = 3, totalRewardAmount = 3 }),
    "Only the currency ID and the amounts are stored")
  assert(#info[2] == 1 and info[2][1].v == nil and info[3] == nil,
    "An empty slot records nil once, and no slot past GetMaxRewardCurrencies is read")

  reward.bonus = 2
  SendEvent(runtime, "QUEST_COMPLETE")
  assert(#info[1] == 2 and info[1][2].v.baseRewardAmount == 3 and info[1][2].v.totalRewardAmount == 5,
    "A changed amount is appended")
end

local function TestQuestDialogSkipsFailedRewardCurrencies()
  local runtime = ForeverRewardCurrencyRuntime()
  runtime.env.C_QuestOffer.GetQuestRewardCurrencyInfo = function() error("No quest offer") end
  runtime.core.StartCapture("failing reward currency")
  SendEvent(runtime, "QUEST_DETAIL")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  assert(functions["C_QuestOffer.GetQuestRewardCurrencyInfo"] == nil, "A failed call records nothing")
  assert(functions.GetQuestCurrencyID.reward[1][1].v == 3402, "A failing API does not block the others")

  -- Classic clients document the C_QuestOffer namespace without this function.
  local classic = ForeverRewardCurrencyRuntime()
  local lookups = 0
  classic.env.C_QuestOffer = setmetatable({}, { __index = function() lookups = lookups + 1 end })
  classic.core.StartCapture("no reward currency API")
  SendEvent(classic, "QUEST_DETAIL")
  functions = Session(classic).functions --[[@as table<string, any>]]
  assert(functions["C_QuestOffer.GetQuestRewardCurrencyInfo"] == nil and functions.GetQuestCurrencyID.reward[1][1].v == 3402,
    "Without the API there is no stream, and the other currency streams stay")
  assert(lookups == 1, "The API is looked for once per capture, not in every sample")
end

local function TestItemCountSnapshotAndChanges()
  local runtime = NewRuntime({ "Modules/Trackers/ItemCount.lua" })
  local env = runtime.env
  local itemCounts = { [750] = 2, [6948] = 1, [2361] = 1 }
  local bags = { [0] = { 750, 6948 }, [1] = { false } }
  local reads = {}
  env.C_Container = {
    GetContainerNumSlots = function(bag) return bags[bag] and #bags[bag] or 0 end,
    GetContainerItemID = function(bag, slot) return bags[bag][slot] or nil end,
  }
  env.GetInventoryItemID = function(_, slot) if slot == 16 then return 2361 end end
  env.C_Item = {
    GetItemCount = function(itemID)
      reads[itemID] = (reads[itemID] or 0) + 1
      return itemCounts[itemID] or 0
    end,
  }
  runtime.core.StartCapture("item counts")
  local session = Session(runtime)
  local streams = session.functions["C_Item.GetItemCount"] --[[@as table<number, FunctionStreamEntry[]>]]

  assert(streams[750][1].v == 2 and streams[750][1].t == 0 and streams[2361][1].v == 1,
    "Capture start samples every bag and equipped item")
  assert(streams[752] == nil, "Items not carried at capture start have no entry")

  runtime.now = 3
  itemCounts[750] = 3
  SendEvent(runtime, "ITEM_COUNT_CHANGED", 750)
  SendEvent(runtime, "ITEM_COUNT_CHANGED", 6948)
  assert(#streams[750] == 2 and streams[750][2].v == 3 and streams[750][2].t == 3, "The event's item is sampled")
  assert(#streams[6948] == 1, "An unchanged count is not re-appended")

  -- A pickup without ITEM_COUNT_CHANGED, and 750 handed in, during a burst of bag updates.
  bags[0] = { 752, 6948 }
  itemCounts[750], itemCounts[752] = 0, 1
  for _ = 1, 5 do SendEvent(runtime, "BAG_UPDATE_DELAYED") end
  assert(streams[752] == nil, "Bag rescans wait for the burst to end")
  AdvanceTo(runtime, 4.5)
  assert(streams[752][1].v == 1 and streams[752][1].t == 4, "The rescan finds a new item one second later")
  assert(streams[750][3].v == 0, "An item that left the bags is recorded as 0")
  assert(reads[6948] == 3, "A burst of bag updates costs one rescan")

  SendEvent(runtime, "BAG_UPDATE_DELAYED")
  AdvanceTo(runtime, 6)
  assert(reads[750] == 3, "An item at 0 that is not carried is not read again")
  for _, entry in ipairs(session.events) do
    assert(entry.e ~= "BAG_UPDATE_DELAYED", "BAG_UPDATE_DELAYED is a private trigger, never recorded")
  end
end

local function TestQuestLogExtrasStoredByQuestID()
  local runtime = NewRuntime({ "Modules/Trackers/QuestLog.lua" })
  local env = runtime.env
  env.C_QuestLog = {
    GetInfo = function(index)
      if index == 1 then return { title = "Elwynn Forest", isHeader = true, questID = 0 } end
      if index == 2 then return { title = "A Quest", isHeader = false, questID = 100 } end
    end,
    GetLogIndexForQuestID = function(questID) if questID == 100 then return 2 end end,
    GetRequiredMoney = function() return -1 end,
    -- A fresh, equal table on every call, as the client returns
    GetQuestTimers = function() return {} end,
  }
  env.UnitName = function(token) if token == "player" then return "Testplayer" end end
  env.GetQuestLogCompletionText = function(index) if index == 2 then return "Return to Testplayer's friend." end end
  env.GetQuestLogSpecialItemInfo = function() end
  runtime.core.StartCapture("quest log extras")
  AdvanceTo(runtime, 1.1)
  local functions = Session(runtime).functions --[[@as table<string, any>]]

  assert(functions.GetQuestLogCompletionText[100][1].v == "Return to <name>'s friend.",
    "Completion text is stored by quest ID and sanitized")
  assert(functions.GetQuestLogCompletionText[2] == nil, "The quest-log index is not used as the key")
  assert(functions.GetQuestLogSpecialItemInfo[100][1].v.n == 0, "No special item is recorded as an empty tuple")
  assert(functions["C_QuestLog.GetRequiredMoney"][100][1].v == -1, "Required money is the raw API value")
  local timers = functions["C_QuestLog.GetQuestTimers"]
  assert(#timers == 1 and next(timers[1].v) == nil, "No running timers is recorded once, across the delayed re-samples")
end

---@class LoggedQuestFixture
---@field runtime TestRuntime
---@field logged number[] Quest IDs the log lists, in log order
---@field turnedIn table<number, boolean> Quests the log still lists, but the player is no longer on
---@field dialogQuestID number Returned by GetQuestID
---@field breadcrumbs table<number, boolean>
---@field sequenced table<number, boolean>

---Runtime with both quest trackers and the two flags that are only asked while
---the player is on the quest. Like the Forever client, IsBreadcrumbQuest answers
---false for every other quest; that IsQuestSequenced does too is an assumption.
---@return LoggedQuestFixture
local function LoggedQuestRuntime()
  local runtime = NewRuntime({ "Modules/Trackers/QuestLog.lua", "Modules/Trackers/QuestDialog.lua" })
  ---@type LoggedQuestFixture
  local state = { runtime = runtime, logged = {}, turnedIn = {}, dialogQuestID = 0, breadcrumbs = {}, sequenced = {} }
  local env = runtime.env
  ---@param questID number
  ---@return number? index
  local function LogIndex(questID)
    for index, loggedID in ipairs(state.logged) do
      if loggedID == questID then return index end
    end
  end
  ---@param questID number
  local function IsOnQuest(questID) return LogIndex(questID) ~= nil and not state.turnedIn[questID] end
  env.C_QuestLog = {
    GetInfo = function(index)
      if state.logged[index] then return { title = "A Quest", isHeader = false, questID = state.logged[index] } end
    end,
    GetLogIndexForQuestID = LogIndex,
    IsOnQuest = IsOnQuest,
  }
  env.GetQuestID = function() return state.dialogQuestID end
  env.C_QuestInfoSystem = { GetQuestClassification = function() return 7 end }
  ---@param questID number
  env.IsBreadcrumbQuest = function(questID) return IsOnQuest(questID) and state.breadcrumbs[questID] == true end
  ---@param questID number
  env.IsQuestSequenced = function(questID) return IsOnQuest(questID) and state.sequenced[questID] == true end
  return state
end

local function TestQuestLogFlagsOnlyWhileOnQuest()
  local state = LoggedQuestRuntime()
  local runtime = state.runtime
  state.logged, state.breadcrumbs, state.sequenced = { 100 }, { [100] = true, [200] = true }, { [200] = true }
  runtime.core.StartCapture("logged quest flags")
  AdvanceTo(runtime, 2)

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  assert(#functions.IsBreadcrumbQuest[100] == 1 and functions.IsBreadcrumbQuest[100][1].v == true,
    "A quest already in the log at capture start has its breadcrumb flag")
  assert(#functions.IsQuestSequenced[100] == 1 and functions.IsQuestSequenced[100][1].v == false,
    "A quest that is not sequenced records false, once")

  state.dialogQuestID = 200
  SendEvent(runtime, "QUEST_DETAIL")
  AdvanceTo(runtime, 4)
  assert(functions["C_QuestInfoSystem.GetQuestClassification"][200] ~= nil, "The offered quest is sampled by QuestDialog")
  assert(functions.IsBreadcrumbQuest[200] == nil and functions.IsQuestSequenced[200] == nil,
    "An offered quest that is not in the log has no log flags")

  state.logged, state.dialogQuestID = { 100, 200 }, 0
  SendEvent(runtime, "QUEST_ACCEPTED", 200)
  assert(functions.IsBreadcrumbQuest[200][1].v == true and functions.IsQuestSequenced[200][1].v == true,
    "Accepting a quest records its log flags")

  -- A turned-in quest: the log lists it for some more frames.
  AdvanceTo(runtime, 6)
  state.turnedIn = { [200] = true }
  SendEvent(runtime, "UNIT_QUEST_LOG_CHANGED", "player")
  local onQuest = functions["C_QuestLog.IsOnQuest"][200]
  assert(onQuest[#onQuest].v == false and functions.QuestLog[#functions.QuestLog].v[2] == 200,
    "The sample sees a listed quest the player is not on")
  assert(#functions.IsBreadcrumbQuest[200] == 1 and #functions.IsQuestSequenced[200] == 1,
    "A listed quest the player is no longer on is not asked")

  AdvanceTo(runtime, 6.05)
  state.logged = { 100 }
  SendEvent(runtime, "QUEST_REMOVED", 200)
  AdvanceTo(runtime, 8)
  assert(functions.QuestLog[#functions.QuestLog].v[2] == nil, "The quest left the log")
  assert(#functions.IsBreadcrumbQuest[200] == 1 and #functions.IsQuestSequenced[200] == 1,
    "A quest that left the log is not asked by the probes after its removal")
end

local function TestQuestLogFlagsChangeOnly()
  local state = LoggedQuestRuntime()
  local runtime = state.runtime
  state.logged, state.breadcrumbs = { 100, 200 }, { [200] = true }
  runtime.core.StartCapture("logged quest flag changes")
  AdvanceTo(runtime, 2)

  state.breadcrumbs, state.sequenced = { [100] = true, [200] = true }, { [100] = true }
  runtime.now = 10
  SendEvent(runtime, "QUEST_LOG_UPDATE")
  AdvanceTo(runtime, 12)

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local breadcrumb, sequenced = functions.IsBreadcrumbQuest[100], functions.IsQuestSequenced[100]
  assert(#breadcrumb == 2 and breadcrumb[2].v == true and breadcrumb[2].t == 10, "A changed breadcrumb flag is appended once")
  assert(#sequenced == 2 and sequenced[2].v == true and sequenced[2].t == 10, "A changed sequenced flag is appended once")
  assert(#functions.IsBreadcrumbQuest[200] == 1 and #functions.IsQuestSequenced[200] == 1,
    "Another quest's unchanged flags are not appended")
end

local function TestQuestLogFlagsFailedAndAbsentApis()
  local state = LoggedQuestRuntime()
  state.logged = { 100 }
  state.runtime.env.IsBreadcrumbQuest = function() error("Breadcrumb data unavailable") end
  state.runtime.core.StartCapture("failing flag")
  AdvanceTo(state.runtime, 2)
  local functions = Session(state.runtime).functions --[[@as table<string, any>]]
  assert(functions.IsBreadcrumbQuest == nil, "A failed call records nothing")
  assert(functions.IsQuestSequenced[100][1].v == false and functions["C_QuestLog.GetInfo"][100] ~= nil,
    "A failing flag does not block the other quest APIs")

  -- Classic clients have neither flag.
  local classic = LoggedQuestRuntime()
  classic.logged = { 100 }
  classic.runtime.env.IsBreadcrumbQuest, classic.runtime.env.IsQuestSequenced = nil, nil
  classic.runtime.core.StartCapture("no flags")
  AdvanceTo(classic.runtime, 2)
  functions = Session(classic.runtime).functions --[[@as table<string, any>]]
  assert(functions["C_QuestLog.GetInfo"][100] ~= nil, "The quest itself is sampled")
  assert(functions.IsBreadcrumbQuest == nil and functions.IsQuestSequenced == nil, "Absent APIs create no stream")
end

local function TestQuestLogDefersInitialSample()
  local runtime = NewRuntime({ "Modules/Trackers/QuestLog.lua" })
  local env = runtime.env
  env.C_QuestLog = {
    GetInfo = function(index)
      if index == 1 then return { title = "Elwynn Forest", isHeader = true, questID = 0 } end
      if index == 2 then return { title = "A Quest", isHeader = false, questID = 100 } end
    end,
    GetLogIndexForQuestID = function(questID) if questID == 100 then return 2 end end,
  }
  runtime.core.StartCapture("deferred sample")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  assert(#functions.QuestLog == 1 and functions.QuestLog[1].t == 0 and functions.QuestLog[1].v[1] == 100,
    "StartCapture records the quest ID list synchronously as a t=0 baseline")
  assert(functions.QuestLogZone == nil, "Per-quest sampling does not run synchronously")
  AdvanceTo(runtime, 0)
  assert(#functions.QuestLog == 1, "The deferred sample does not duplicate the baseline")
  assert(functions.QuestLogZone[100][1].v == "Elwynn Forest", "Per-quest sampling runs on the next frame")
end

local function TestQuestLogRecordsLegacyTimerSlots()
  local runtime = NewRuntime({ "Modules/Trackers/QuestLog.lua" })
  local env = runtime.env
  -- Classic clients: legacy quest-log globals only, no C_QuestLog.GetInfo
  env.GetQuestLogTitle = function(index)
    if index == 1 then return "Tanaris", 0, 0, true, false, false, 0, 0 end
    if index == 2 then return "Rescue OOX-17/TN!", 45, 0, false, false, false, 0, 351 end
  end
  env.GetQuestLogIndexByID = function(questID) if questID == 351 then return 2 end end
  local timers, slots = { 300 }, { 2 }
  env.GetQuestTimers = function() return unpack(timers) end
  env.GetQuestIndexForTimer = function(slot) return slots[slot] end
  runtime.core.StartCapture("legacy timers")
  AdvanceTo(runtime, 2)
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local slotStream = functions.GetQuestIndexForTimer[1]
  assert(#slotStream == 1 and slotStream[1].v == 2, "Timer slot 1 maps to quest-log index 2, raw and change-only")
  assert(functions.GetQuestTimers[351][1].v == 300, "The derived questID stream still carries the seconds")

  -- The escort ends: no slot is current any more, which the derived stream's nil
  -- shows (replay counts slots from it); the ended slot itself is not read.
  timers, slots = {}, {}
  runtime.now = 10
  SendEvent(runtime, "QUEST_LOG_UPDATE")
  local seconds = functions.GetQuestTimers[351]
  assert(#seconds == 2 and seconds[2].v == nil and seconds[2].t == 10, "An ended timer leaves the derived stream")
  assert(#slotStream == 1, "Slots past the current timers are not read")
end

---@class PositionFixture
---@field mapID number
---@field explored table<number, table[]>
---@field exploredCalls number
---@field indoors boolean

---@param runtime TestRuntime
---@return PositionFixture
local function MockPositionApis(runtime)
  ---@type PositionFixture
  local state = { mapID = 1429, explored = { [1429] = { { fileDataIDs = { 8061955 } } } }, exploredCalls = 0, indoors = false }
  local env = runtime.env
  env.IsIndoors = function() return state.indoors end
  env.GetZoneText = function() return "Elwynn Forest" end
  env.GetSubZoneText = function() return "" end
  env.GetRealZoneText = env.GetZoneText
  env.C_Map = {
    GetBestMapForUnit = function() return state.mapID end,
    GetPlayerMapPosition = function() return nil end,
  }
  env.IsInInstance = function() return false, "none" end
  env.GetInstanceInfo = function() return "Eastern Kingdoms", "none" end
  env.C_MapExplorationInfo = {
    GetExploredMapTextures = function(mapID)
      state.exploredCalls = state.exploredCalls + 1
      local textures = state.explored[mapID]
      if textures then return textures end
      -- Maps without overlays return nothing at all
    end,
  }
  return state
end

local function TestPositionRecordsExploredMap()
  local runtime = NewRuntime({ "Modules/Trackers/Position.lua" })
  local state = MockPositionApis(runtime)
  runtime.core.StartCapture("explored map")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local explored = functions["C_MapExplorationInfo.GetExploredMapTextures"]

  AdvanceTo(runtime, 1)
  assert(#explored[1429] == 1 and state.exploredCalls == 1, "Timer ticks on an unchanged map do not re-read exploration")

  state.mapID = 1453
  AdvanceTo(runtime, 1.25)
  assert(#explored[1453] == 1 and explored[1453][1].v == nil, "A map without overlays is recorded as nil on arrival")

  state.mapID = 1429
  state.explored[1429] = { { fileDataIDs = { 8061955 } }, { fileDataIDs = { 8061956 } } }
  AdvanceTo(runtime, 1.45)
  SendEvent(runtime, "MAP_EXPLORATION_UPDATED")
  assert(#explored[1429] == 2 and #explored[1429][2].v == 2, "Returning to a map re-reads its overlays")
  assert(state.exploredCalls == 4, "MAP_EXPLORATION_UPDATED re-reads the current map")
  assert(functions.GetPlayerFacing == nil, "Facing is not recorded")

  -- Stepping into a building, without ZONE_CHANGED_INDOORS
  state.indoors = true
  AdvanceTo(runtime, 1.7)
  local indoors = functions.IsIndoors
  assert(#indoors == 2 and indoors[1].v == false and indoors[2].v == true and math.abs(indoors[2].t - 1.6) < 1e-9,
    "IsIndoors is sampled on the next position tick, change-only")
end

local function TestResetTimeRecordsCalendarTime()
  local runtime = NewRuntime({ "Modules/Trackers/ResetTime.lua" })
  local minute = 4
  runtime.env.GetServerTime = function() return 1792141585 + minute * 60 end
  runtime.env.C_DateAndTime = {
    GetCurrentCalendarTime = function()
      return { year = 2026, month = 10, monthDay = 16, weekday = 6, hour = 2, minute = minute }
    end,
  }
  runtime.core.StartCapture("calendar time")
  SendEvent(runtime, "PLAYER_ENTERING_WORLD")
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local calendar = functions["C_DateAndTime.GetCurrentCalendarTime"]
  assert(#calendar == 1 and calendar[1].v.hour == 2, "An equal calendar table is not re-appended")

  runtime.now, minute = 60, 5
  SendEvent(runtime, "PLAYER_LOGOUT")
  assert(#calendar == 2 and calendar[2].t == 60 and calendar[2].v.minute == 5, "A changed calendar time is appended")
end

local function TestPlayerProgressRecordsExperienceAndMoney()
  local runtime = NewRuntime({ "Modules/Trackers/PlayerProgress.lua" })
  local env = runtime.env
  local xp, rested, money = 3109, nil, 12345
  env.UnitXP = function(unit) if unit == "player" then return xp end end
  env.UnitXPMax = function(unit) if unit == "player" then return 4500 end end
  env.GetXPExhaustion = function() return rested end
  env.GetMoney = function() return money end
  runtime.core.StartCapture("progress")
  local session = Session(runtime)
  local functions = session.functions --[[@as table<string, any>]]

  assert(functions.UnitXP.player[1].v == 3109 and functions.UnitXPMax.player[1].v == 4500, "Experience is read at capture start")
  assert(#functions.GetXPExhaustion == 1 and functions.GetXPExhaustion[1].v == nil, "No rested bonus is recorded as nil")

  runtime.now = 5
  xp, rested = 3209, 900
  SendEvent(runtime, "PLAYER_XP_UPDATE", "player")
  money = 12400
  runtime.now = 6
  SendEvent(runtime, "PLAYER_MONEY")

  assert(#functions.UnitXP.player == 2 and functions.UnitXP.player[2].t == 5, "A kill's experience is appended")
  assert(#functions.UnitXPMax.player == 1, "Unchanged values are not re-appended")
  assert(functions.GetXPExhaustion[2].v == 900 and functions.GetMoney[2].v == 12400 and functions.GetMoney[2].t == 6,
    "Rested experience and money follow their events")
  local recorded = {}
  for _, entry in ipairs(session.events) do recorded[entry.e] = true end
  assert(recorded.PLAYER_XP_UPDATE and recorded.PLAYER_MONEY, "The trigger events are recorded raw")
end

local function TestItemInfoRecordsUncachedItemsUntilArrival()
  local runtime = NewRuntime({ "Modules/Trackers/ItemInfo.lua" })
  local env = runtime.env
  local cached = { [2589] = true }
  env.C_Item = {
    GetItemInfo = function(item) if cached[item] then return "Linen Cloth" end end,
    IsItemDataCachedByID = function(itemID) return cached[itemID] == true end,
    RequestLoadItemDataByID = function() end,
  }
  env.GetItemInfo = env.C_Item.GetItemInfo
  runtime.core.StartCapture("item info")
  local session = Session(runtime)
  local streams = session.functions["C_Item.IsItemDataCachedByID"] --[[@as table<number, FunctionStreamEntry[]>]]

  runtime.now = 1
  assert(env.C_Item.GetItemInfo(2589) == "Linen Cloth", "The hook keeps the original answer")
  env.GetItemInfo(4306)
  runtime.now = 1.5
  env.C_Item.GetItemInfo("|cffffffff|Hitem:4306::::::::60:::::::::|h[Silk Cloth]|h|r")
  env.C_Item.GetItemInfo("Silk Cloth")
  assert(streams[2589] == nil, "An item that was already cached gets no stream")
  assert(#streams[4306] == 1 and streams[4306][1].v == false and streams[4306][1].t == 1,
    "The first call that finds an item uncached is recorded once, through either name")

  runtime.now = 2.5
  cached[4306] = true
  SendEvent(runtime, "GET_ITEM_INFO_RECEIVED", 4306, true)
  SendEvent(runtime, "GET_ITEM_INFO_RECEIVED", 2589, true)
  assert(#streams[4306] == 2 and streams[4306][2].v == true and streams[4306][2].t == 2.5, "The data's arrival is recorded")
  assert(streams[2589] == nil, "Arrivals of items without a stream are ignored")
  env.C_Item.GetItemInfo(30000)

  -- Item:ContinueOnItemLoad requests through RequestLoadItemDataByID; that load reports ITEM_DATA_LOAD_RESULT.
  runtime.now = 3
  env.C_Item.RequestLoadItemDataByID(5000)
  runtime.now = 3.2
  cached[5000] = true
  SendEvent(runtime, "ITEM_DATA_LOAD_RESULT", 5000, true)
  assert(#streams[5000] == 2 and streams[5000][1].t == 3 and streams[5000][2].t == 3.2,
    "A load requested by item ID is recorded until ITEM_DATA_LOAD_RESULT")

  for _, entry in ipairs(session.events) do
    assert(entry.e ~= "GET_ITEM_INFO_RECEIVED" and entry.e ~= "ITEM_DATA_LOAD_RESULT",
      "Item data arrivals are private triggers, never recorded")
  end

  -- Hooks cannot be removed: after capture stop they stay installed but record nothing.
  runtime.core.StopCapture()
  env.C_Item.GetItemInfo(20000)
  assert(streams[20000] == nil, "The hook does nothing without an active capture")

  -- A new capture checks every item again, through the same hooks.
  runtime.core.SaveCapture()
  runtime.core.StartCapture("item info again")
  local newStreams = Session(runtime).functions["C_Item.IsItemDataCachedByID"] --[[@as table<number, FunctionStreamEntry[]>]]
  env.C_Item.GetItemInfo(30000)
  assert(#newStreams[30000] == 1, "An item checked in the last capture is checked again")

  -- The hook runs inside every addon's calls, so odd arguments must not raise, and
  -- only whole item IDs become keys: infinity would not survive SavedVariables.
  env.issecretvalue = function(value) return value == 4444 end
  local isCached = env.C_Item.IsItemDataCachedByID
  env.C_Item.IsItemDataCachedByID = function(itemID)
    if itemID == 6666 then error("unknown item") end
    return isCached(itemID)
  end
  for _, item in ipairs({ 0, -1, 1.5, 2 ^ 31, math.huge, string.rep("9", 400), 4444, 6666 }) do
    env.C_Item.GetItemInfo(item)
  end
  env.C_Item.GetItemInfo(0 / 0)
  env.C_Item.GetItemInfo(nil)
  env.C_Item.GetItemInfo({})
  local keys = 0
  for _ in pairs(newStreams) do keys = keys + 1 end
  assert(keys == 1, "Junk numbers, secret values and failed cache checks get no stream")
end

local function TestItemInfoKeepsOnlyQuestieRequestsPastTheCap()
  local runtime = NewRuntime({ "Modules/Trackers/ItemInfo.lua" })
  local env = runtime.env
  local cached = { [7000] = true }
  env.C_Item = {
    GetItemInfo = function() end,
    IsItemDataCachedByID = function(itemID) return cached[itemID] == true end,
    RequestLoadItemDataByID = function() end,
  }
  -- Callers as Forever 1.60.1 prints them, below QuestieTrace's own frames
  -- (levels 1-3: the stack check, the hook and hooksecurefunc's C wrapper).
  local auctionScan = { "[Interface/AddOns/Auctionator/Source/Scan.lua]:40: in function 'Scan'" }
  local questieCompat = { "[Interface/AddOns/Questie/Modules/QuestieCompat.lua]:566: in function 'GetItemInfo'" }
  local questieContinueOnItemLoad = {
    "[Interface/AddOns/Blizzard_ObjectAPI/Classic/Item.lua]:274: in function 'AddCallback'",
    "[Interface/AddOns/Blizzard_ObjectAPI/Classic/Item.lua]:238: in function 'ContinueOnItemLoad'",
    "[Interface/AddOns/Questie/Modules/Libs/QuestieLib.lua]:407: in function 'CacheItemNames'",
  }
  local callers, stackReads = auctionScan, 0
  ---@param start number
  ---@param count number
  env.debugstack = function(start, count)
    stackReads = stackReads + 1
    local frames = {
      "[Interface/AddOns/QuestieTrace/Modules/Trackers/ItemInfo.lua]:90: in function 'IsQuestieOnStack'",
      "[Interface/AddOns/QuestieTrace/Modules/Trackers/ItemInfo.lua]:118: in function <...>",
      "[C]: in function 'GetItemInfo'",
    }
    for _, frame in ipairs(callers) do frames[#frames + 1] = frame end
    return table.concat(frames, "\n", start, math.min(#frames, start + count - 1))
  end
  runtime.core.StartCapture("item info cap")
  local streams = Session(runtime).functions["C_Item.IsItemDataCachedByID"] --[[@as table<number, FunctionStreamEntry[]>]]
  local function CountStreams()
    local count = 0
    for _ in pairs(streams) do count = count + 1 end
    return count
  end

  for itemID = 10001, 10500 do env.C_Item.GetItemInfo(itemID) end
  assert(CountStreams() == 500 and stackReads == 0, "The first 500 items come from any addon, without reading the stack")

  env.C_Item.GetItemInfo(20000)
  env.C_Item.GetItemInfo(7000)
  assert(streams[20000] == nil, "Past 500, another addon's uncached request gets no stream")
  assert(stackReads == 1, "Only uncached requests read the stack")

  runtime.now = 4
  callers = questieContinueOnItemLoad
  env.C_Item.RequestLoadItemDataByID(20000)
  assert(streams[20000] and streams[20000][1].t == 4, "Questie asking for an item another addon was refused still gets a stream")

  callers = auctionScan
  for _ = 1, 5 do env.C_Item.GetItemInfo(40000) end
  assert(streams[40000] == nil and stackReads == 2 + 3, "Another addon polling an uncached item reads the stack at most 3 times")

  callers = questieCompat
  for itemID = 30001, 31000 do env.C_Item.GetItemInfo(itemID) end
  assert(CountStreams() == 1000, "Questie's requests stop at 1000 streams")
  local readsAtCap = stackReads
  callers = auctionScan
  env.C_Item.GetItemInfo(50000)
  assert(stackReads == readsAtCap, "Past 1000 streams, requests return before reading the stack")
end

local function TestFrameHeartbeatRecordsFirstFramesAndGaps()
  local runtime = NewRuntime({ "Modules/Trackers/FrameHeartbeat.lua" })
  local heartbeat
  for _, frame in ipairs(runtime.frames) do
    if frame.OnUpdate then heartbeat = frame end
  end
  assert(heartbeat and not heartbeat.shown, "The heartbeat frame is hidden until capture starts")
  runtime.core.StartCapture("heartbeat")
  local session = Session(runtime)
  assert(heartbeat.shown, "Capture start shows the heartbeat frame")

  for frame = 1, 12 do
    runtime.now = 0.5 + frame * 0.02
    heartbeat.OnUpdate(heartbeat, 0.02)
  end
  local updates = assert(session.frameUpdates)
  assert(#updates == 10 and updates[1].v == 0.52, "The first ten frame updates are recorded, since capture start")

  -- A loading screen that stops frame updates for five seconds
  SendEvent(runtime, "LOADING_SCREEN_ENABLED")
  runtime.now = runtime.now + 5
  heartbeat.OnUpdate(heartbeat, 5)
  runtime.now = runtime.now + 0.02
  heartbeat.OnUpdate(heartbeat, 0.02)
  assert(#updates == 11 and math.abs(updates[11].v - 5) < 1e-9, "Only a frame update that ends a gap over 1 s is recorded")
  assert(session.events[#session.events].e == "LOADING_SCREEN_ENABLED", "The start of a loading screen is recorded")

  runtime.core.StopCapture()
  assert(not heartbeat.shown, "Capture stop hides the heartbeat frame")

  -- A new capture (e.g. after /reload) records its own first frame updates.
  runtime.core.SaveCapture()
  runtime.core.StartCapture("heartbeat again")
  local restarted = runtime.now
  runtime.now = restarted + 0.02
  heartbeat.OnUpdate(heartbeat, 0.02)
  local newUpdates = assert(Session(runtime).frameUpdates)
  assert(newUpdates ~= updates and #newUpdates == 1 and math.abs(newUpdates[1].v - 0.02) < 1e-9,
    "Each capture starts its own first frame updates, timed from its own start")
end
--- Tracked events whose arguments were checked against Blizzard's API documentation of every client: no player or guild
--- name, no player or party GUID and no free text that can hold one.
local EVENTS_WITHOUT_PERSONAL_ARGUMENTS = {
    "ACHIEVEMENT_EARNED", "ADDON_LOADED", "AREA_POIS_UPDATED", "AUCTION_HOUSE_CLOSED", "AUCTION_HOUSE_SHOW", "BANKFRAME_CLOSED",
    "BANKFRAME_OPENED", "BATTLEFIELDS_CLOSED", "BATTLEFIELDS_SHOW", "CRITERIA_UPDATE", "CURRENCY_DISPLAY_UPDATE",
    "DISPLAY_SIZE_CHANGED", "DUEL_FINISHED", "GOSSIP_CLOSED", "GOSSIP_SHOW", "GROUP_ROSTER_UPDATE", "GUILDBANKFRAME_CLOSED",
    "GUILDBANKFRAME_OPENED", "GUILD_REGISTRAR_CLOSED", "GUILD_REGISTRAR_SHOW", "ITEM_COUNT_CHANGED", "ITEM_LOCK_CHANGED", "ITEM_PUSH",
    "LOADING_SCREEN_DISABLED", "LOADING_SCREEN_ENABLED", "LOOT_CLOSED", "LOOT_OPENED", "LOOT_READY", "MAIL_CLOSED", "MAIL_SHOW",
    "MAP_EXPLORATION_UPDATED", "MERCHANT_CLOSED", "MERCHANT_SHOW", "MODIFIER_STATE_CHANGED", "NAME_PLATE_UNIT_ADDED",
    "NAME_PLATE_UNIT_REMOVED", "NEW_RECIPE_LEARNED", "NEW_WMO_CHUNK", "PETITION_CLOSED", "PETITION_SHOW", "PET_STABLE_CLOSED",
    "PET_STABLE_SHOW", "PLAYER_ALIVE", "PLAYER_DEAD", "PLAYER_ENTERING_WORLD", "PLAYER_EQUIPMENT_CHANGED", "PLAYER_INTERACTION_MANAGER_FRAME_HIDE",
    "PLAYER_INTERACTION_MANAGER_FRAME_SHOW", "PLAYER_LEAVING_WORLD", "PLAYER_LEVEL_UP",
    "PLAYER_LOGIN", "PLAYER_LOGOUT", "PLAYER_MAP_CHANGED", "PLAYER_MONEY", "PLAYER_REGEN_DISABLED", "PLAYER_REGEN_ENABLED",
    "PLAYER_TARGET_CHANGED", "PLAYER_UNGHOST", "PLAYER_XP_UPDATE", "QUESTLINE_UPDATE", "QUEST_ACCEPTED", "QUEST_AUTOCOMPLETE", "QUEST_COMPLETE",
    "QUEST_DATA_LOAD_RESULT", "QUEST_DETAIL", "QUEST_FINISHED", "QUEST_GREETING", "QUEST_ITEM_UPDATE", "QUEST_LOG_CRITERIA_UPDATE",
    "QUEST_LOG_UPDATE", "QUEST_POI_UPDATE", "QUEST_PROGRESS", "QUEST_REMOVED", "QUEST_TURNED_IN", "QUEST_WATCH_LIST_CHANGED",
    "QUEST_WATCH_UPDATE", "SKILL_LINES_CHANGED", "SPELLS_CHANGED", "TASK_PROGRESS_UPDATE", "TAXIMAP_CLOSED", "TAXIMAP_OPENED",
    "TRACKED_ACHIEVEMENT_LIST_CHANGED", "TRACKED_ACHIEVEMENT_UPDATE", "TRAINER_CLOSED", "TRAINER_SHOW", "UI_SCALE_CHANGED",
    "UNIT_QUEST_LOG_CHANGED", "UPDATE_ALL_UI_WIDGETS", "UPDATE_EXHAUSTION", "UPDATE_FACTION", "UPDATE_MOUSEOVER_UNIT",
    "WORLD_MAP_OPEN", "ZONE_CHANGED", "ZONE_CHANGED_INDOORS", "ZONE_CHANGED_NEW_AREA",
}

--- Tracked events that can carry such values, with arguments that hold them and what may be recorded of those.
---@type table<string, { args: table, recorded: table }>
local EVENTS_WITH_PERSONAL_ARGUMENTS = {
  QUEST_ACCEPT_CONFIRM = { args = { "Grimtotem", "Kaya's Alive", 672 }, recorded = { nil, "Kaya's Alive", 672 } },
  GROUP_JOINED = { args = { 1, "Party-0-000012345678" }, recorded = { 1, nil } },
  GROUP_LEFT = { args = { 1, "Party-0-000012345678" }, recorded = { 1, nil } },
  UI_INFO_MESSAGE = { args = { 216, "Grimtotem has accepted your quest." }, recorded = { 216, "<name> has accepted your quest." } },
}

--- The chat events share one argument shape; the Discord information is the 18th argument.
for _, event in ipairs({
  "CHAT_MSG_COMBAT_FACTION_CHANGE", "CHAT_MSG_COMBAT_XP_GAIN", "CHAT_MSG_LOOT", "CHAT_MSG_MONEY", "CHAT_MSG_SKILL", "CHAT_MSG_SYSTEM",
  "CHAT_MSG_TRADESKILLS",
}) do
  EVENTS_WITH_PERSONAL_ARGUMENTS[event] = {
    args = {
      "Quest accepted: Grimtotem's Test", "Grimtotem", "", "", "Grimtotem", "", 0, 0, "", 0, 7, "Player-1234-0053656F", 0, false, false, false, false,
      { globalName = "Grimtotem", lastOnlineName = "Grimtotem", userID = "1" },
    },
    recorded = { event == "CHAT_MSG_TRADESKILLS" and "<redacted>" or "Quest accepted: <name>'s Test", nil, "", "", nil, "", 0, 0, "", 0, 7, nil, 0, false,
      false, false, false, nil },
  }
end

local function TestEveryTrackedEventIsReviewedForPersonalArguments()
  local runtime = NewRuntime({})
  local reviewed = {}
  for _, event in ipairs(EVENTS_WITHOUT_PERSONAL_ARGUMENTS) do
    assert(not EVENTS_WITH_PERSONAL_ARGUMENTS[event], event .. " is in both lists")
    reviewed[event] = true
  end
  for event in pairs(EVENTS_WITH_PERSONAL_ARGUMENTS) do reviewed[event] = true end

  for _, category in ipairs(runtime.core.TRACKED_EVENT_CATEGORIES) do
    for _, event in ipairs(category.events) do
      assert(reviewed[event], event .. " is tracked: review its arguments for player names, GUIDs and free text, and add it to one of the two lists")
      reviewed[event] = nil
    end
  end
  assert(next(reviewed) == nil, tostring(next(reviewed)) .. " is reviewed but not tracked any more")
end

local function TestPersonalEventArgumentsAreNotRecorded()
  for event, case in pairs(EVENTS_WITH_PERSONAL_ARGUMENTS) do
    local runtime = NewRuntime({})
    runtime.env.UnitName = function(token) return token == "player" and "Grimtotem" or nil end
    runtime.env.ERR_QUEST_ACCEPTED_S = "Quest accepted: %s"
    runtime.core.StartCapture("personal arguments")
    local count = event:find("^CHAT_MSG") and 18 or #case.args
    SendEvent(runtime, event, unpack(case.args, 1, count))

    local recorded = Session(runtime).events[1]
    assert(recorded and recorded.e == event, event .. " is recorded")
    for index = 1, count do
      local expected = case.recorded[index]
      if expected ~= "<redacted>" then
        assert(recorded.a[index] == expected, string.format("%s argument %d: expected %s, recorded %s", event, index, tostring(expected),
          tostring(recorded.a[index])))
      end
    end
    local function AssertNoName(value)
      if type(value) == "table" then
        for _, inner in pairs(value) do AssertNoName(inner) end
      elseif type(value) == "string" then
        assert(not value:find("Grimtotem", 1, true) and not value:find("^Player%-") and not value:find("^Party%-"), event .. " recorded " .. value)
      end
    end
    AssertNoName(recorded.a)
  end
end

local function TestSecretInfoMessageIsNotRecorded()
  local runtime = NewRuntime({})
  local secret = "secret text"
  runtime.env.issecretvalue = function(value) return value == secret end
  runtime.core.StartCapture("secret message")
  SendEvent(runtime, "UI_INFO_MESSAGE", 216, secret)
  local recorded = Session(runtime).events[1]
  assert(recorded.a[1] == 216 and recorded.a[2] == nil, "A restricted message is dropped")
end

---@type table<string, any> One table, because a Lua chunk can have 200 local variables at most
local tooltipTests = { line = {} }

-- Tooltip lines as Forever's tooltip data has them. The client owns these tables, so a tracker that writes into
-- one fails the test.

---@param line table<string, any>
---@return table<string, any>
function tooltipTests.line.Any(line)
  return setmetatable({}, { __index = line, __newindex = function() error("tooltip data belongs to the client") end })
end

---@param text any
---@param lineType number?
---@return table<string, any>
function tooltipTests.line.Plain(text, lineType)
  return tooltipTests.line.Any({ type = lineType or 0, leftText = text })
end

---@param questID any
---@return table<string, any>
function tooltipTests.line.QuestTitle(questID)
  return tooltipTests.line.Any({ type = 17, id = questID, leftText = "Quest title" })
end

---@param text any
---@param have any?
---@param need any?
---@param completed any?
---@return table<string, any>
function tooltipTests.line.QuestObjective(text, have, need, completed)
  return tooltipTests.line.Any({ type = 8, leftText = text, completed = completed or false, numFulfilled = have, numRequired = need, wrapText = true })
end

---@param name string
---@param hasGUID boolean? false for a line without the player's GUID
---@return table<string, any>
function tooltipTests.line.QuestPlayer(name, hasGUID)
  return tooltipTests.line.Any({ type = 18, leftText = name, guid = hasGUID ~= false and "Player-1-" .. name or nil })
end

---@class TooltipTestRuntime : TestRuntime
---@field HoverUnit fun(guid: string, ...: table) Show the tooltip of the unit under the mouse, with these lines below its level
---@field HoverObject fun(name: string, guid: string?, ...: table) Show an object's tooltip, with these lines below its name
---@field HoverQuest fun(questID: any, ...: table) Show a quest link's tooltip
---@field HoverQuestProgress fun(questID: any, ...: table) Show the tooltip of a quest's group progress
---@field postCalls table<number, function[]> Registered TooltipDataProcessor post-calls by tooltip type
---@field members table<string, string> GUIDs by unit token

---All tooltip trackers on Forever's tooltip pipeline. Every hover takes place a second after the last one.
---@return TooltipTestRuntime
function tooltipTests.NewRuntime()
  local runtime = NewRuntime({ "Modules/Trackers/GameObject.lua", "Modules/Trackers/UnitState.lua", "Modules/Trackers/Tooltip.lua" }) --[[@as TooltipTestRuntime]]
  local env = runtime.env
  runtime.postCalls = {}
  env.TooltipDataProcessor = {
    AddTooltipPostCall = function(tooltipType, callback)
      runtime.postCalls[tooltipType] = runtime.postCalls[tooltipType] or {}
      table.insert(runtime.postCalls[tooltipType], callback)
    end,
  }
  env.Enum = {
    TooltipDataType = { Unit = 2, Object = 4, Quest = 23, QuestPartyProgress = 24, MinimapMouseover = 21 },
    TooltipDataLineType = { None = 0, UnitName = 2, QuestObjective = 8, UnitOwner = 16, QuestTitle = 17, QuestPlayer = 18, UnitLevel = 47 },
  }
  -- The client takes a number as text as well.
  local questLog = { [747] = true, [844] = true, [4402] = true }
  env.C_QuestLog = { IsOnQuest = function(questID) return questLog[tonumber(questID)] == true end }
  local mouseoverGUID
  env.UnitExists = function(token) return token == "mouseover" and mouseoverGUID ~= nil end
  env.UnitIsPlayer = function() return false end
  env.UnitPlayerControlled = function() return false end
  local members = { player = "Player-1-Cruxdruid" }
  env.UnitGUID = function(token)
    if token == "mouseover" then return mouseoverGUID end
    return members[token]
  end
  env.IsInGroup = function() return next(members, "player") ~= nil or members.party1 ~= nil end
  env.IsInRaid = function() return members.raid1 ~= nil end
  runtime.members = members

  -- The tooltip itself is passed as nil: a tracker that touches it fails the test.
  local function Show(tooltipType, data)
    AdvanceTo(runtime, runtime.now + 1)
    for _, callback in ipairs(runtime.postCalls[tooltipType] or {}) do callback(nil, data) end
  end

  function runtime.HoverUnit(guid, ...)
    mouseoverGUID = guid
    local name = tooltipTests.line.Any({ type = 2, leftText = "Plainstrider", unitToken = "mouseover" })
    local level = tooltipTests.line.Plain("Level 1")
    Show(2, { type = 2, guid = guid, healthGUID = guid, dataInstanceID = runtime.now, lines = { name, level, ... } })
  end

  function runtime.HoverObject(name, guid, ...)
    Show(4, { type = 4, guid = guid, dataInstanceID = runtime.now, lines = { tooltipTests.line.Plain(name), ... } })
  end

  function runtime.HoverQuest(questID, ...)
    Show(23, { type = 23, id = questID, dataInstanceID = runtime.now, lines = { ... } })
  end

  function runtime.HoverQuestProgress(questID, ...)
    Show(24, { type = 24, id = questID, dataInstanceID = runtime.now, lines = { ... } })
  end
  return runtime
end

---@param runtime TestRuntime
---@param kind string
---@param key string|number
---@return FunctionStreamEntry[] stream Empty without one
function tooltipTests.Stream(runtime, kind, key)
  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local entities = functions.Tooltip and functions.Tooltip[kind]
  return entities and entities[key] or {}
end

---A line as it is stored, without its absent fields.
---@param line table
---@return string
function tooltipTests.Describe(line)
  local parts = {}
  for _, field in ipairs({ "type", "text", "id", "onQuest", "who", "have", "need", "done", "hidden" }) do
    if line[field] ~= nil then parts[#parts + 1] = field .. "=" .. tostring(line[field]) end
  end
  return table.concat(parts, " ")
end

---@param runtime TestRuntime
---@param kind string
---@param key string|number
---@param version number
---@param expected string[]
function tooltipTests.AssertLines(runtime, kind, key, version, expected)
  local entry = tooltipTests.Stream(runtime, kind, key)[version]
  assert(entry, string.format("%s %s must have version %d", kind, tostring(key), version))
  local lines = {}
  for i, line in ipairs(entry.v.lines) do lines[i] = tooltipTests.Describe(line) end
  assert(table.concat(lines, "\n") == table.concat(expected, "\n"),
    string.format("%s %s version %d: expected\n%s\ngot\n%s", kind, tostring(key), version, table.concat(expected, "\n"), table.concat(lines, "\n")))
end

tooltipTests.PLAINSTRIDER = "Creature-0-5251-0-12-2955-000012345"
tooltipTests.PLAINSTRIDER_OTHER_SPAWN = "Creature-0-5251-0-12-2955-000067890"
tooltipTests.GREATER_PLAINSTRIDER = "Creature-0-5251-0-12-3244-000012345"

function tooltipTests.NpcTooltipIsRecordedWithItsQuests()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("npc tooltip")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER,
    tooltipTests.line.Plain("Beast"),
    tooltipTests.line.QuestTitle(747),
    tooltipTests.line.QuestObjective("2/7 Plainstrider Meat", 2, 7, false),
    tooltipTests.line.QuestObjective("7/7 Plainstrider Feather", 7, 7, true))

  tooltipTests.AssertLines(runtime, "unit", 2955, 1, {
    "type=2 text=Plainstrider", "type=0 text=Level 1", "type=0 text=Beast", "type=17 text=Quest title id=747 onQuest=true",
    "type=8 text=2/7 Plainstrider Meat have=2 need=7 done=false", "type=8 text=7/7 Plainstrider Feather have=7 need=7 done=true",
  })
  local entry = tooltipTests.Stream(runtime, "unit", 2955)[1]
  assert(entry.v.guid == tooltipTests.PLAINSTRIDER and entry.t == 1 and entry.tp == 1, "the entry must have the NPC's GUID and time")
end

function tooltipTests.UnchangedTooltipsAddNothing()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("unchanged tooltips")
  local title = tooltipTests.line.QuestTitle(747)
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 7))
  -- Refreshes, progress, other levels and spawns change numbers only.
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 7))
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, tooltipTests.line.QuestObjective("1/7 Plainstrider Meat", 1, 7))
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER_OTHER_SPAWN, title, tooltipTests.line.QuestObjective("6/7 Plainstrider Meat", 6, 7))
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, tooltipTests.line.QuestObjective("0/1,000 Plainstrider Meat", 0, 7))
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "numbers alone must add no version, got " .. #tooltipTests.Stream(runtime, "unit", 2955))

  -- Another NPC has its own entry.
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, title, tooltipTests.line.QuestObjective("6/7 Plainstrider Meat", 6, 7))
  assert(#tooltipTests.Stream(runtime, "unit", 3244) == 1, "another NPC must have its own tooltip")
end

function tooltipTests.ChangedTooltipsAddAVersion()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("changed tooltips")
  local objective = tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 7, false)
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER)
  -- One change at a time, so each of them has to be one.
  local changes = {
    { tooltipTests.line.QuestTitle(747), objective },                                                     -- a quest appears
    { tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 9, false) }, -- needs another number
    { tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 9, true) },  -- it is done
    { tooltipTests.line.QuestTitle(844), tooltipTests.line.QuestObjective("0/7 Plainstrider Meat", 0, 9, true) },  -- another quest
    { tooltipTests.line.QuestTitle(844), tooltipTests.line.QuestObjective("0/7 Plainstrider Beak", 0, 9, true) },  -- another objective
    { tooltipTests.line.Plain("Objective"), tooltipTests.line.QuestTitle(844) },                                  -- another type of line
    { tooltipTests.line.Any({ leftText = "hidden type" }), tooltipTests.line.QuestTitle(844) },                     -- a line of a hidden type
  }
  for i, lines in ipairs(changes) do
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, unpack(lines))
    assert(#tooltipTests.Stream(runtime, "unit", 2955) == i + 1, "change " .. i .. " must add a version, got " .. #tooltipTests.Stream(runtime, "unit", 2955))
  end
  local stream = tooltipTests.Stream(runtime, "unit", 2955)
  assert(#stream[1].v.lines == 2, "a tooltip without quests must be kept as one")
end

function tooltipTests.TooltipsThatDifferInOneThingAreApart()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  local line = tooltipTests.line
  local title = line.QuestTitle(747)
  -- Each pair differs only in one thing a text does not show.
  local pairs_ = {
    { "another type of line", { line.Plain("Same text", 0) }, { line.Plain("Same text", 1) } },
    { "a hidden line", { line.Any({ leftText = "Same text" }) }, { line.Any({ type = 0 }) } },
    { "another member", { title, line.QuestPlayer("Bobmember") }, { title, line.QuestPlayer("Strangername") } },
  }
  for i, pair in ipairs(pairs_) do
    runtime.core.StartCapture("pair " .. i)
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, unpack(pair[2]))
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, unpack(pair[3]))
    assert(#tooltipTests.Stream(runtime, "unit", 2955) == 2, pair[1] .. " must be another set of lines")
    runtime.core.StopCapture()
  end
  -- Percentages are progress as well.
  runtime.core.StartCapture("percentages")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, line.QuestObjective("Progress 43%", 43, 100))
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, title, line.QuestObjective("Progress 44%", 44, 100))
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "a percentage must not be another set of lines")
end

function tooltipTests.TooltipsThatFlipAreStoredOnceEach()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("flipping tooltips")
  local alive, dead = tooltipTests.line.Plain("Beast"), tooltipTests.line.Plain("Corpse")
  for _ = 1, 30 do
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, alive)
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, dead)
  end
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 2, "a set of lines must be stored once, got " .. #tooltipTests.Stream(runtime, "unit", 2955))
  -- The room is not used up by the flips, so what comes later is stored.
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, alive, tooltipTests.line.QuestTitle(747))
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 3, "a quest accepted later must be stored")
  assert(Session(runtime).functions.TooltipDropped == nil, "nothing was left out")

  -- A quest's progress tooltip comes in two shapes, from the objective tracker and the quest log.
  runtime.members.party1 = "Player-1-Bobmember"
  for _ = 1, 20 do
    runtime.HoverQuestProgress(747, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"))
    runtime.HoverQuestProgress(747, tooltipTests.line.QuestPlayer("Bobmember"))
  end
  assert(#tooltipTests.Stream(runtime, "questProgress", 747) == 2, "both shapes must be stored once")
end

function tooltipTests.ObjectivesThatDifferInOtherNumbersAreApart()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("objectives with numbers")
  local function Hover(nest, have)
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"),
      tooltipTests.line.QuestObjective(have .. "/1 Nest " .. nest .. " searched", have, 1))
  end
  Hover(1, 0)
  Hover(2, 0)
  Hover(1, 0)
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 2, "another nest must be another set of lines")
  local progress = Session(runtime).functions.TooltipPartyProgress[747].party1 --[[@as table<string, FunctionStreamEntry[]>]]
  assert(#progress["#/# Nest 1 searched"] == 1 and #progress["#/# Nest 2 searched"] == 1, "each objective must have its own progress")

  -- Objectives with the same text are told apart by their place.
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"),
    tooltipTests.line.QuestObjective("0/1 Beacon", 0, 1), tooltipTests.line.QuestObjective("1/1 Beacon", 1, 1))
  assert(progress["#/# Beacon"][1].v == 0 and progress["#/# Beacon (2)"][1].v == 1, "the second must have its own stream")
  -- One whose progress is hidden keeps its place, so the next is not taken for it.
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"),
    tooltipTests.line.QuestObjective("0/1 Beacon", nil, 1), tooltipTests.line.QuestObjective("1/1 Beacon", 1, 1))
  assert(#progress["#/# Beacon"] == 1 and #progress["#/# Beacon (2)"] == 1, "nothing changed, so nothing may be recorded")
  -- One whose text is hidden may be any of them, so the member's later ones are left out, the next member's are not.
  runtime.members.party2 = "Player-1-Kimmember"
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"),
    tooltipTests.line.QuestObjective(nil, 0, 1), tooltipTests.line.QuestObjective("1/1 Beacon", 1, 1),
    tooltipTests.line.QuestPlayer("Kimmember"), tooltipTests.line.QuestObjective("1/1 Beacon", 1, 1))
  assert(#progress["#/# Beacon"] == 1 and #progress["#/# Beacon (2)"] == 1, "the hidden objective must not be taken for another")
  assert(Session(runtime).functions.TooltipPartyProgress[747].party2["#/# Beacon"][1].v == 1, "the next member must still be recorded")
end

function tooltipTests.PartyProgressIsReadAgainAfterARosterChange()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("roster change")
  local function Hover()
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer(runtime.members.party1:match("Player%-1%-(.+)")),
      tooltipTests.line.QuestObjective("2/7 Meat", 2, 7))
  end
  Hover()
  runtime.members.party1 = "Player-1-Kimmember"
  SendEvent(runtime, "GROUP_ROSTER_UPDATE")
  Hover()
  Hover()
  assert(#Session(runtime).functions.TooltipPartyProgress[747].party1["#/# Meat"] == 2, "another member in the slot must have an entry of their own")
end

function tooltipTests.LaterQuestsOfAProgressTooltipKeepTheirQuest()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("default quest")
  runtime.HoverQuestProgress(91772,
    tooltipTests.line.Plain("Shhh! We're Hunting Kobolds"),
    tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("2/6 Followed Kobold Tracks", 2, 6),
    tooltipTests.line.Plain("", 1),
    tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("1/1 Kobold Tracking Kit", 1, 1))

  local progress = Session(runtime).functions.TooltipPartyProgress[91772].party1 --[[@as table<string, FunctionStreamEntry[]>]]
  assert(progress["#/# Followed Kobold Tracks"] and progress["#/# Kobold Tracking Kit"], "a title or blank line must not lose the tooltip's quest")
end

function tooltipTests.ProgressIsTheTitlesMembersAndQuests()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1, runtime.members.party4 = "Player-1-Bobmember", "Player-1-Kimmember"
  runtime.core.StartCapture("progress of several")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER,
    tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("1/7 Meat", 1, 7),
    -- Below a new title the last member's part is over.
    tooltipTests.line.QuestTitle(844), tooltipTests.line.QuestObjective("6/7 Feather", 6, 7),
    tooltipTests.line.QuestPlayer("Kimmember"), tooltipTests.line.QuestObjective("2/7 Feather", 2, 7))
  local progress = Session(runtime).functions.TooltipPartyProgress --[[@as table<number, any>]]
  assert(progress[747].party1["#/# Meat"][1].v == 1 and progress[844].party1 == nil, "the first member's progress must be theirs alone")
  -- The same text and number of another member or quest is another progress.
  local line = tooltipTests.line
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, line.QuestTitle(747), line.QuestPlayer("Kimmember"), line.QuestObjective("1/7 Meat", 1, 7),
    line.QuestTitle(845), line.QuestPlayer("Bobmember"), line.QuestObjective("1/7 Meat", 1, 7))
  assert(progress[747].party4["#/# Meat"][1].v == 1 and progress[845].party1["#/# Meat"][1].v == 1, "neither may be taken for the other")
  assert(progress[844].party4["#/# Feather"][1].v == 2, "the second quest's progress must be the second member's, got " ..
    tostring(progress[844].party4 and progress[844].party4["#/# Feather"] and progress[844].party4["#/# Feather"][1].v))
end

function tooltipTests.RaidMembersHaveASlotToo()
  local runtime = tooltipTests.NewRuntime()
  for i = 1, 40 do runtime.members["raid" .. i] = "Player-1-Raider" .. i end
  runtime.core.StartCapture("raid tooltip")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Raider40"), tooltipTests.line.QuestObjective("2/7 Meat", 2, 7))
  tooltipTests.AssertLines(runtime, "unit", 2955, 1, { "type=2 text=Plainstrider", "type=0 text=Level 1", "type=17 text=Quest title id=747 onQuest=true",
    "type=18 who=raid40", "type=8 text=2/7 Meat have=2 need=7 done=false" })
end

function tooltipTests.NothingIsMembersProgressOutsideAGroup()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.player = "Player-1-Cruxdruid"
  runtime.env.IsInGroup = function() return false end
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("not in a group")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("2/7 Meat", 2, 7))
  assert(Session(runtime).functions.TooltipPartyProgress == nil, "there are no members outside a group")
end

function tooltipTests.ProgressKeysAndValuesAreBoundedAndSanitized()
  local runtime = tooltipTests.NewRuntime()
  runtime.env.UnitName = function(token) return ({ player = "Cruxdruid", party1 = "Bobmember" })[token] end
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("progress limits")
  for have = 1, 60 do
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"),
      tooltipTests.line.QuestObjective(have .. "/60 Bobmember's task", have, 60))
  end
  local progress = Session(runtime).functions.TooltipPartyProgress[747].party1 --[[@as table<string, FunctionStreamEntry[]>]]
  assert(progress["#/# <name>'s task"] and #progress["#/# <name>'s task"] == 50, "50 values at most, with the name redacted, got " ..
    tostring(progress["#/# <name>'s task"] and #progress["#/# <name>'s task"]))
  assert(Session(runtime).functions.TooltipDropped[1].v == 10, "the values left out must be counted")
end

function tooltipTests.KindsAreKeptApart()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("kinds")
  runtime.HoverUnit("Creature-0-5251-0-12-747-000012345")
  -- The same lines as the object's: only the kind tells them apart.
  runtime.HoverQuest(747, tooltipTests.line.Plain("Object"))
  runtime.HoverObject("Object", "GameObject-0-5251-0-12-747-000012345")
  assert(#tooltipTests.Stream(runtime, "unit", 747) == 1 and #tooltipTests.Stream(runtime, "quest", 747) == 1 and #tooltipTests.Stream(runtime, "object", 747) == 1,
    "an NPC, a quest and an object with one number must each have their tooltip")
  assert(tooltipTests.Stream(runtime, "object", 747)[1].v.guid == "GameObject-0-5251-0-12-747-000012345", "an object's GUID must be kept")
end

function tooltipTests.OnlyQuestTitlesHaveAQuestID()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("ids")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.Any({ type = 0, leftText = "Other line", id = 747 }))
  tooltipTests.AssertLines(runtime, "unit", 2955, 1, { "type=2 text=Plainstrider", "type=0 text=Level 1", "type=0 text=Other line" })
end

function tooltipTests.TooltipsAreRecordedAgainInTheNextCapture()
  local runtime = tooltipTests.NewRuntime()
  for _ = 1, 2 do
    runtime.core.StartCapture("next capture")
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747))
    local stream = tooltipTests.Stream(runtime, "unit", 2955)
    assert(#stream == 1 and stream[1].t == 1, "times must be relative to the capture start")
    local session = Session(runtime)
    runtime.core.StopCapture()
    runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, tooltipTests.line.QuestTitle(747))
    assert(session.functions.Tooltip.unit[3244] == nil, "nothing must be recorded after the capture")
  end
  assert(#runtime.postCalls[2] == 2, "each tracker must hook unit tooltips once, whatever the number of captures")
end

function tooltipTests.GroupLinesNameASlotNotAPlayer()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1, runtime.members.party2 = "Player-1-Bobmember", "Player-1-Kimmember"
  runtime.core.StartCapture("group tooltip")
  local lines = {
    tooltipTests.line.QuestTitle(747),
    tooltipTests.line.QuestPlayer("Cruxdruid"),
    tooltipTests.line.QuestObjective("1/7 Own progress", 1, 7),
    tooltipTests.line.QuestPlayer("Bobmember"),
    tooltipTests.line.QuestObjective("2/7 Bob's progress", 2, 7),
    tooltipTests.line.QuestPlayer("Kimmember"),
    tooltipTests.line.QuestObjective("3/7 Kim's progress", 3, 7),
    tooltipTests.line.QuestPlayer("Strangername"),
    tooltipTests.line.QuestObjective("4/7 Progress of someone else", 4, 7),
    -- A quest only a member has.
    tooltipTests.line.QuestTitle(999),
    tooltipTests.line.QuestPlayer("Kimmember"),
    tooltipTests.line.QuestObjective("0/1 Quest of a member", 0, 1),
  }
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, unpack(lines))
  runtime.HoverObject("Plainstrider Nest", nil, unpack(lines))

  local expected = {
    "type=17 text=Quest title id=747 onQuest=true",
    "type=18 who=self", "type=8 text=1/7 Own progress have=1 need=7 done=false",
    "type=18 who=party1", "type=8 text=2/7 Bob's progress have=2 need=7 done=false",
    "type=18 who=party2", "type=8 text=3/7 Kim's progress have=3 need=7 done=false",
    "type=18 who=other", "type=8 text=4/7 Progress of someone else have=4 need=7 done=false",
    "type=17 text=Quest title id=999 onQuest=false",
    "type=18 who=party2", "type=8 text=0/1 Quest of a member have=0 need=1 done=false",
  }
  tooltipTests.AssertLines(runtime, "unit", 2955, 1, { "type=2 text=Plainstrider", "type=0 text=Level 1", unpack(expected) })
  tooltipTests.AssertLines(runtime, "object", "Plainstrider Nest", 1, { "type=0 text=Plainstrider Nest", unpack(expected) })
  for _, text in ipairs({ "Cruxdruid", "Bobmember", "Kimmember", "Strangername", "Player-1" }) do
    assert(not ContainsString(Session(runtime), text), "the session must not contain " .. text)
  end
end

function tooltipTests.GroupLinesWithoutAMatchingGuidAreNobodys()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = nil
  runtime.members.raid1 = "Player-1-Raider"
  runtime.core.StartCapture("guid matching")
  -- A missing GUID must not match a missing party member's.
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Cruxdruid", false),
    tooltipTests.line.QuestObjective("1/7 x", 1, 7), tooltipTests.line.QuestPlayer("Raider"), tooltipTests.line.QuestObjective("2/7 y", 2, 7))

  tooltipTests.AssertLines(runtime, "unit", 2955, 1, { "type=2 text=Plainstrider", "type=0 text=Level 1", "type=17 text=Quest title id=747 onQuest=true",
    "type=18 who=other", "type=8 text=1/7 x have=1 need=7 done=false", "type=18 who=raid1", "type=8 text=2/7 y have=2 need=7 done=false" })
end

function tooltipTests.PartyProgressIsRecordedWhenItChanges()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("party progress")
  local function Hover(have, objective)
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Cruxdruid"), tooltipTests.line.QuestObjective("5/7 " .. objective, 5, 7),
      tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective(have .. "/7 " .. objective, have, 7))
  end
  Hover(1, "Meat")
  Hover(1, "Meat")
  Hover(2, "Meat")
  -- The same progress shown by another NPC is no new progress.
  runtime.HoverUnit(tooltipTests.GREATER_PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("2/7 Meat", 2, 7))

  local functions = Session(runtime).functions --[[@as table<string, any>]]
  local progress = functions.TooltipPartyProgress[747]
  local values = {}
  for i, entry in ipairs(progress.party1["#/# Meat"]) do values[i] = entry.v end
  assert(table.concat(values, ",") == "1,2", "progress must be recorded when it changes, got " .. table.concat(values, ","))
  assert(progress.self == nil, "the player's own progress is recorded elsewhere")
  assert(progress.party1["#/# Meat"][2].t == 3, "progress must have its own time")
  -- A signature that ignores numbers must still keep one tooltip version.
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "progress must not add a tooltip version")
end

function tooltipTests.PartyProgressIsRecordedAgainInTheNextCapture()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  for _ = 1, 2 do
    runtime.core.StartCapture("next capture")
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("2/7 Meat", 2, 7))
    local progress = Session(runtime).functions.TooltipPartyProgress --[[@as table<string|number, any>]]
    assert(progress and progress[747].party1["#/# Meat"][1].v == 2, "a new capture must not rely on the last one's progress")
    runtime.core.StopCapture()
  end
end

function tooltipTests.ProgressOfStrangersAndUnnamedLinesIsNotRecorded()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("unattributed progress")
  local line = tooltipTests.line
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, line.QuestTitle(747), line.QuestObjective("1/7 x", 1, 7),
    line.QuestPlayer("Strangername"), line.QuestObjective("2/7 x", 2, 7),
    line.QuestTitle(844), line.QuestPlayer("Bobmember"), line.Any({ leftText = "hidden type" }), line.QuestObjective("3/7 x", 3, 7),
    -- An unknown line ends the quest, so a member below it belongs to none.
    line.QuestPlayer("Bobmember"), line.QuestObjective("4/7 x", 4, 7))
  -- In a quest's own progress tooltip the quest stays, but an unknown line ends the member's part.
  runtime.HoverQuestProgress(91772, line.QuestPlayer("Bobmember"), line.Plain("unknown"), line.QuestObjective("2/6 y", 2, 6))

  assert(Session(runtime).functions.TooltipPartyProgress == nil, "only progress of a known member may be recorded")
end

function tooltipTests.SecretValuesAreSkippedOneByOne()
  local runtime = tooltipTests.NewRuntime()
  local secrets = {}
  runtime.env.issecretvalue = function(value) return value ~= nil and secrets[value] == true end
  runtime.core.StartCapture("secret values")
  secrets["Secret text"], secrets[98321], secrets["Secret type"], secrets[3] = true, true, true, true
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER,
    tooltipTests.line.Plain("Secret text"),
    tooltipTests.line.QuestTitle(98321),
    tooltipTests.line.QuestObjective("2/7 Plainstrider Meat", 3, 7),
    tooltipTests.line.Any({ type = "Secret type", leftText = "Bobmember" }),
    tooltipTests.line.QuestObjective("2/7 Feather", 2, 7))

  -- The readable parts stay, a line whose type is hidden leaves only a mark.
  tooltipTests.AssertLines(runtime, "unit", 2955, 1, {
    "type=2 text=Plainstrider", "type=0 text=Level 1", "type=0", "type=17 text=Quest title",
    "type=8 text=2/7 Plainstrider Meat need=7 done=false", "hidden=true", "type=8 text=2/7 Feather have=2 need=7 done=false",
  })
  assert(not ContainsString(Session(runtime), "Bobmember"), "the text of a line whose type is hidden must not be stored")

  secrets[tooltipTests.PLAINSTRIDER_OTHER_SPAWN] = true
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER_OTHER_SPAWN, tooltipTests.line.QuestTitle(747))
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "a hidden GUID must record nothing")
end

function tooltipTests.TextsAreSanitizedAndOwnersLeftOut()
  local runtime = tooltipTests.NewRuntime()
  runtime.env.UnitName = function(token) return ({ player = "Cruxdruid", party1 = "Bobmember" })[token] end
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("sanitized tooltips")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.Plain("Cruxdruid follows Bobmember"), tooltipTests.line.Plain("Bobmember's Minion", 16),
    tooltipTests.line.QuestTitle(747), tooltipTests.line.QuestObjective("0/1 Cruxdruid's task", 0, 1))
  runtime.HoverObject("Bobmember's Nest", nil)

  tooltipTests.AssertLines(runtime, "unit", 2955, 1, {
    "type=2 text=Plainstrider", "type=0 text=Level 1", "type=0 text=<name> follows <name>", "type=16",
    "type=17 text=Quest title id=747 onQuest=true", "type=8 text=0/1 <name>'s task have=0 need=1 done=false",
  })
  tooltipTests.AssertLines(runtime, "object", "<name>'s Nest", 1, { "type=0 text=<name>'s Nest" })
end

function tooltipTests.PlayersPetsAndOtherUnitsAreNotRecorded()
  local runtime = tooltipTests.NewRuntime()
  local env = runtime.env
  runtime.core.StartCapture("tooltips of players and pets")
  local function Hover(guid) runtime.HoverUnit(guid, tooltipTests.line.QuestTitle(747)) end

  Hover("Player-1-00000001")
  Hover("Pet-0-5251-0-12-165189-0100000001")
  Hover("Corpse-0-5251-0-12-2955-000012345")
  Hover("Creature-2955") -- no NPC ID where GUIDs have it
  local secret = {}
  env.issecretvalue = function(value) return value == secret end
  local unit = {}
  env.UnitIsPlayer = function() return unit.player or false end
  env.UnitPlayerControlled = function() return unit.controlled or false end
  for _, case in ipairs({ { player = true }, { controlled = true }, { controlled = secret } }) do
    unit = case
    Hover(tooltipTests.PLAINSTRIDER)
  end
  unit = {}
  -- A tooltip of another unit than the one under the mouse, such as an addon's scanning tooltip.
  local mouseoverGUID = env.UnitGUID
  env.UnitGUID = function() return tooltipTests.GREATER_PLAINSTRIDER end
  Hover(tooltipTests.PLAINSTRIDER)
  assert(Session(runtime).functions.Tooltip == nil, "none of these may be recorded")

  env.UnitGUID = mouseoverGUID
  Hover(tooltipTests.PLAINSTRIDER)
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "the NPC under the mouse must be")
end

function tooltipTests.ObjectsAreKeptByIDOrName()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("object tooltips")
  local apple, sameApple = "GameObject-0-5251-0-12-171938-000012345", "GameObject-0-5251-0-12-171938-000067890"
  runtime.HoverObject("Cactus Apple", nil, tooltipTests.line.QuestTitle(4402))
  runtime.HoverObject("Cactus Apple", nil, tooltipTests.line.QuestTitle(4402))
  runtime.HoverObject("Cactus Apple", apple, tooltipTests.line.QuestTitle(4402))
  runtime.HoverObject("Cactus Apple", sameApple, tooltipTests.line.QuestTitle(4402))
  runtime.HoverObject("Cactus Apple", "Player-1-00000001", tooltipTests.line.QuestTitle(4402))
  runtime.HoverObject("Cactus Apple", "Creature-0-5251-0-12-99999-000012345", tooltipTests.line.QuestTitle(4402))
  -- A unit's tooltip handed to the object hook.
  runtime.postCalls[4][2](nil, { type = 2, lines = { tooltipTests.line.Plain("Someplayer"), tooltipTests.line.QuestTitle(4402) } })

  assert(#tooltipTests.Stream(runtime, "object", "Cactus Apple") == 1, "one name must have one entry")
  assert(#tooltipTests.Stream(runtime, "object", 171938) == 1, "a readable GUID must be used, once for all spawns")
  local objects = Session(runtime).functions.Tooltip.object --[[@as table<string|number, any>]]
  local count = 0
  for _ in pairs(objects) do count = count + 1 end
  assert(count == 2, "a player's GUID and a unit's tooltip must not name an object, got " .. count)
end

function tooltipTests.QuestTooltipsAreKeptByQuest()
  local runtime = tooltipTests.NewRuntime()
  runtime.members.party1 = "Player-1-Bobmember"
  runtime.core.StartCapture("quest tooltips")
  runtime.HoverQuest(786, tooltipTests.line.Plain("Thwarting Kolkar Aggression"), tooltipTests.line.Plain("Destroy the Attack Plans."))
  runtime.HoverQuest(nil, tooltipTests.line.Plain("No quest"))
  runtime.HoverQuestProgress(91772, tooltipTests.line.QuestPlayer("Bobmember"), tooltipTests.line.QuestObjective("2/6 Followed Kobold Tracks", 2, 6))

  tooltipTests.AssertLines(runtime, "quest", 786, 1, { "type=0 text=Thwarting Kolkar Aggression", "type=0 text=Destroy the Attack Plans." })
  tooltipTests.AssertLines(runtime, "questProgress", 91772, 1,
    { "type=18 who=party1", "type=8 text=2/6 Followed Kobold Tracks have=2 need=6 done=false" })
  -- The tooltip of a quest's progress can start without a title line: its own quest is then meant.
  assert(Session(runtime).functions.TooltipPartyProgress[91772].party1["#/# Followed Kobold Tracks"][1].v == 2,
    "progress must be the tooltip's quest")
end

-- The versions one NPC had in a recording, for one kill quest.
function tooltipTests.OneKillQuestLeavesRoomForTheNext()
  local runtime = tooltipTests.NewRuntime()
  local line = tooltipTests.line
  local threat = line.Any({ type = 7, leftText = "100% Threat" })
  runtime.core.StartCapture("kill quest")
  for _, objective in ipairs({ line.QuestObjective("0/3 Plainstrider slain", 0, 3), line.QuestObjective("3/3 Plainstrider slain", 3, 3, true) }) do
    for _, state in ipairs({ line.Plain("Beast"), line.Plain("Corpse") }) do
      runtime.HoverUnit(tooltipTests.PLAINSTRIDER, state, line.QuestTitle(747), objective)
      runtime.HoverUnit(tooltipTests.PLAINSTRIDER, state, line.QuestTitle(747), objective, threat)
    end
  end
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 8, "each must be a version, got " .. #tooltipTests.Stream(runtime, "unit", 2955))

  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, line.Plain("Beast"), line.QuestTitle(747), line.QuestTitle(748))
  local versions = tooltipTests.Stream(runtime, "unit", 2955)
  assert(#versions == 9 and versions[9].v.lines[5].id == 748, "a quest accepted later must be stored")
  assert(Session(runtime).functions.TooltipDropped == nil, "nothing was left out")
end

function tooltipTests.LimitsKeepTheSizeBounded()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("limits")
  for quest = 1, 30 do
    -- A refresh of a set of lines that was left out is not another one.
    for _ = 1, 5 do runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(quest)) end
  end
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 24, "one NPC must have at most 24 versions, got " .. #tooltipTests.Stream(runtime, "unit", 2955))
  local dropped = Session(runtime).functions.TooltipDropped
  assert(#dropped == 1 and dropped[1].v == 6, "what is left out must be counted in one entry, got " .. tostring(dropped[1] and dropped[1].v))

  for _ = 1, 2 do
    for npc = 1, 1005 do runtime.HoverUnit(string.format("Creature-0-5251-0-12-%d-000012345", 10000 + npc)) end
  end
  local count = 0
  for _ in pairs(Session(runtime).functions.Tooltip.unit) do count = count + 1 end
  assert(count == 1000, "1000 NPCs at most, got " .. count)
  assert(dropped[1].v == 6 + 6, "the NPCs left out must be counted, got " .. dropped[1].v)

  local lines = {}
  for i = 1, 60 do lines[i] = tooltipTests.line.Plain("Line " .. i, 0) end
  runtime.HoverObject("Many lines", nil, unpack(lines))
  assert(#tooltipTests.Stream(runtime, "object", "Many lines")[1].v.lines == 40, "one tooltip must have at most 40 lines")
  lines[50] = tooltipTests.line.Plain("A line past the limit", 0)
  runtime.HoverObject("Many lines", nil, unpack(lines))
  assert(#tooltipTests.Stream(runtime, "object", "Many lines") == 1, "a change past the limit must not be one")
end

function tooltipTests.ClientsWithoutTheApisCaptureAsBefore()
  for _, missing in ipairs({ "TooltipDataProcessor", "C_QuestLog" }) do
    local runtime = tooltipTests.NewRuntime()
    runtime.env[missing] = nil
    runtime.core.StartCapture("client without " .. missing)
    runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747))
    assert(runtime.core.GetCaptureState() == "running" and Session(runtime).functions.Tooltip == nil, "nothing must be recorded without " .. missing)
  end
  local runtime = tooltipTests.NewRuntime()
  runtime.env.Enum.TooltipDataType.Quest = nil
  runtime.core.StartCapture("client without quest tooltips")
  runtime.HoverUnit(tooltipTests.PLAINSTRIDER, tooltipTests.line.QuestTitle(747))
  assert(#tooltipTests.Stream(runtime, "unit", 2955) == 1, "a missing tooltip type must not stop the others")
end

function tooltipTests.TooltipsWithoutLinesAreSkipped()
  local runtime = tooltipTests.NewRuntime()
  runtime.core.StartCapture("no lines")
  runtime.HoverQuest(786)
  for _, lines in ipairs({ false, 42 }) do
    for _, callback in ipairs(runtime.postCalls[23]) do callback(nil, { type = 23, id = 786, lines = lines or nil }) end
  end
  for _, callback in ipairs(runtime.postCalls[23]) do callback(nil, nil) end
  assert(Session(runtime).functions.Tooltip == nil, "no tooltip must be recorded")
end

---@type { name: string, run: fun() }[]
local tests = {
  { name = "every tracked event is reviewed for personal arguments", run = TestEveryTrackedEventIsReviewedForPersonalArguments },
  { name = "personal event arguments are not recorded", run = TestPersonalEventArgumentsAreNotRecorded },
  { name = "export scrubs personal event arguments recorded by older versions", run = TestExportScrubsEventsOfOlderVersions },
  { name = "a restricted info message is not recorded", run = TestSecretInfoMessageIsNotRecorded },
  { name = "item counts follow carried items, events and throttled bag rescans", run = TestItemCountSnapshotAndChanges },
  { name = "quest log extras are stored by quest ID", run = TestQuestLogExtrasStoredByQuestID },
  { name = "quest log records its quest list at once and defers per-quest sampling", run = TestQuestLogDefersInitialSample },
  { name = "quest log records legacy timer slots raw", run = TestQuestLogRecordsLegacyTimerSlots },
  { name = "position records explored map overlays", run = TestPositionRecordsExploredMap },
  { name = "reset time records realm calendar time", run = TestResetTimeRecordsCalendarTime },
  { name = "player progress records experience, rested bonus and money", run = TestPlayerProgressRecordsExperienceAndMoney },
  { name = "item info records uncached items until their data arrives", run = TestItemInfoRecordsUncachedItemsUntilArrival },
  { name = "item info keeps only Questie's requests past 500 items", run = TestItemInfoKeepsOnlyQuestieRequestsPastTheCap },
  { name = "frame heartbeat records the first frame updates and gaps", run = TestFrameHeartbeatRecordsFirstFramesAndGaps },
  { name = "quest dialog records reward items per type and index", run = TestQuestDialogRecordsRewardItems },
  { name = "quest dialog records Mists reward currencies up to the maximum", run = TestQuestDialogRecordsMistsRewardCurrencies },
  { name = "quest dialog records Forever reward currency amounts", run = TestQuestDialogRecordsForeverRewardCurrencies },
  { name = "quest dialog skips failed and absent reward currency APIs", run = TestQuestDialogSkipsFailedRewardCurrencies },
  { name = "display records screen size and only allowlisted CVars", run = TestDisplayRecordsOnlyAllowlistedCVars },
  { name = "nameplates record only world creatures, change-only per token", run = TestNameplatesRecordOnlyWorldCreatures },
  { name = "restricted unit identity does not interrupt capture", run = TestRestrictedUnitIdentityDoesNotInterruptCapture },
  { name = "restricted loot source preserves other loot data", run = TestRestrictedLootSourcePreservesOtherLootData },
  { name = "greeting retries unsettled titles", run = function() TestGreetingRetry("stale") end },
  { name = "greeting retries failed calls", run = function() TestGreetingRetry("error") end },
  { name = "greeting close cancels delayed samples", run = TestGreetingClose },
  { name = "greeting capture restart resets probes", run = TestGreetingRestart },
  { name = "greeting records quest ids per index", run = TestGreetingQuestIDs },
  { name = "should record greeting quest levels per index", run = TestGreetingLevels },
  { name = "should record the level of another quest at the same greeting index", run = TestGreetingLevelOfAnotherQuestAtTheSameIndex },
  { name = "should record a greeting level once its quest id is read", run = TestGreetingLevelWaitsForTheQuestID },
  { name = "should record no greeting quest levels when the APIs are absent", run = TestGreetingLevelsWithoutApis },
  { name = "quest log flags are recorded only while on the quest", run = TestQuestLogFlagsOnlyWhileOnQuest },
  { name = "quest log flags append only on change", run = TestQuestLogFlagsChangeOnly },
  { name = "quest log flags skip failed and absent APIs", run = TestQuestLogFlagsFailedAndAbsentApis },
  { name = "quest flags sampled for detail, gossip and greeting quests", run = TestQuestFlagsSampledForDialogQuests },
  { name = "quest flags record real nil once and skip failed calls", run = TestQuestFlagsNilAndFailedCalls },
  { name = "quest flags append only on change, including tables", run = TestQuestFlagsChangeOnly },
  { name = "quest flags absent without their APIs", run = TestQuestFlagsAbsentWithoutApis },
  { name = "session contract preserves legacy saves", run = TestSessionContract },
  { name = "spellbook preserves observed tuple arity", run = TestSpellBookArity },
  { name = "export scrubs player identity", run = TestExportScrubsPlayerIdentity },
  { name = "export payload never exposes sourceSessions", run = TestExportPayloadNeverExposesSourceSessions },
  { name = "export excludes deleted (reported) sessions", run = TestExportPayloadExcludesDeletedSessions },
  { name = "export includes only new sessions after export", run = TestExportPayloadIncludesOnlyNewSessionsAfterExport },
  { name = "SaveCapture drops the sessions with the fewest events past the cap", run = TestSaveCaptureDropsSessionsWithFewestEventsPastCap },
  { name = "SaveCapture keeps long sessions through reloads", run = TestSaveCaptureKeepsLongSessionsThroughReloads },
  { name = "SaveCapture drops the oldest of equally short sessions", run = TestSaveCaptureDropsOldestOfEquallyShortSessions },
  { name = "SaveCapture prunes migrated plain sessions", run = TestSaveCapturePrunesMigratedPlainSessions },
  { name = "SaveCapture skips a session without events", run = TestSaveCaptureSkipsSessionWithoutEvents },
  { name = "SaveCapture returns a session that was not kept", run = TestSaveCaptureReturnsSessionThatWasNotKept },
  { name = "export deletes and restarts live session after report", run = TestExportPayloadLiveSessionDeletedAndRestarted },
  { name = "export serialization round-trips", run = TestExportSerializationRoundTrips },
  { name = "SaveCapture stores the session encoded", run = TestSaveCaptureStoresSessionEncoded },
  { name = "login encodes sessions saved as plain tables", run = TestLoginEncodesPlainSessions },
  { name = "login keeps plain sessions without codec support", run = TestLoginKeepsPlainSessionsWithoutCodec },
  { name = "login drops plain sessions that fail to encode", run = TestLoginDropsPlainSessionsThatFailToEncode },
  { name = "SaveCapture skips a session that cannot be encoded", run = TestSaveCaptureSkipsSessionThatCannotBeEncoded },
  { name = "currentSession linked on StartCapture", run = TestCurrentSessionLinkedOnStartCapture },
  { name = "SaveCapture clears currentSession", run = TestSaveCaptureClearsCurrentSession },
  { name = "API StartCapture before login does not block auto-start", run = TestApiStartCaptureBeforeLoginDoesNotBlockAutoStart },
  { name = "fresh character login initializes SavedVariables", run = TestLoginInitializesFreshCharacter },
  { name = "recover currentSession on login before auto-start", run = TestRecoverCurrentSessionOnLogin },
  { name = "recovered currentSession without events is dropped", run = TestRecoverCurrentSessionWithoutEventsIsDropped },
  { name = "recover currentSession discarded when consent declined", run = TestRecoverCurrentSessionDiscardedWhenConsentDeclined },
  { name = "recover currentSession discarded when consent undecided", run = TestRecoverCurrentSessionDiscardedWhenConsentUndecided },
  { name = "consent undecided shows prompt and does not auto-start", run = TestConsentUndecidedShowsPromptAndDoesNotAutoStart },
  { name = "consent declined blocks auto-start and manual start", run = TestConsentDeclinedBlocksEverything },
  { name = "consent accepted prints reminder and allows auto-start", run = TestConsentAcceptedPrintsReminderAndAllowsAutoStart },
  { name = "consent accept immediately starts capture", run = TestConsentAcceptImmediatelyStartsCapture },
  { name = "declining consent stops and discards an active capture", run = TestDecliningConsentStopsAndDiscardsActiveCapture },
  { name = "should register the settings panel on login", run = TestSettingsPanelIsRegisteredOnLoginAfterSavedVariables },
  { name = "consent prompt reopens without changing consent", run = TestConsentPromptReopensWithoutChangingConsent },
  { name = "accepting consent preserves an active capture", run = TestAcceptingConsentPreservesActiveCapture },
  { name = "dialog uses modern assets when available", run = TestDialogUsesModernAssetsWhenAvailable },
  { name = "dialog falls back when an atlas is missing", run = TestDialogFallsBackWhenAnAtlasIsMissing },
  { name = "dialog fits long labels and wrapped text", run = TestDialogFitsLongLabelsAndWrappedText },
  { name = "share reminder silent without saved sessions", run = TestShareReminderNotDueWithoutSavedSessions },
  { name = "share reminder paused by opening export", run = TestShareReminderSuppressedAfterExportOpened },
  { name = "inn reminder not due before 1 hour of play", run = TestInnReminderNotDueBeforeOneHour },
  { name = "inn reminder fires when entering inn after 1 hour", run = TestInnReminderFiresWhenEnteringInnAfterOneHour },
  { name = "inn reminder fires when entering inn before 1 hour and staying", run = TestInnReminderFiresWhenEnteringInnBeforeOneHourAndStaying },
  { name = "inn reminder fires on zone change to inn", run = TestInnReminderFiresOnZoneChangeToInn },
  { name = "inn reminder resets after firing", run = TestInnReminderResetsAfterFiring },
  { name = "inn reminder does not fire without shareable data", run = TestInnReminderDoesNotFireWithoutShareableData },
  { name = "inn reminder paused by export window", run = TestInnReminderPausedByExportWindow },
  { name = "inn reminder token invalidates stale callbacks", run = TestInnReminderTokenInvalidatesStaleCallbacks },
  { name = "inn reminder multiple reentries before timer", run = TestInnReminderMultipleReentriesBeforeTimer },
  { name = "inn reminder reentry after reminder uses lastReminderAt baseline", run = TestInnReminderReentryAfterReminderUsesLastReminderAtBaseline },
  { name = "inn reminder starts reminders when StartShareReminders called while in inn", run = TestInnReminderStartsWhenInInn },
  { name = "inn reminder timer re-arms after export window opened", run = TestInnReminderTimerRearmsAfterExportWindowOpened },
  { name = "fresh login resets sessionStart", run = TestFreshLoginResetsSessionStart },
  { name = "ParseGUIDKind classifies GUID prefixes", run = TestParseGUIDKindClassifiesPrefixes },
  { name = "SanitizeText redacts local player's own name", run = TestSanitizeTextRedactsLocalPlayerName },
  { name = "SanitizeText redacts group roster names", run = TestSanitizeTextRedactsGroupRosterNames },
  { name = "SanitizeText leaves unrelated text alone", run = TestSanitizeTextLeavesUnrelatedTextAlone },
  { name = "SanitizeChatMsgArgs strips names and player guid", run = TestSanitizeChatMsgArgsStripsNamesAndGuid },
  { name = "SanitizeChatMsgArgs preserves non-player guid", run = TestSanitizeChatMsgArgsPreservesNonPlayerGuid },
  { name = "CHAT_MSG_LOOT event is sanitized in session", run = TestChatMsgLootEventIsSanitizedInSession },
  { name = "UnitInteraction skips a player target's guid/name", run = TestUnitInteractionSkipsPlayerTarget },
  { name = "UnitInteraction still records an npc target's guid/name", run = TestUnitInteractionRecordsNpcTarget },
  { name = "tooltip: npc tooltip is recorded with its quests", run = tooltipTests.NpcTooltipIsRecordedWithItsQuests },
  { name = "tooltip: unchanged tooltips add nothing", run = tooltipTests.UnchangedTooltipsAddNothing },
  { name = "tooltip: changed tooltips add a version", run = tooltipTests.ChangedTooltipsAddAVersion },
  { name = "tooltip: tooltips that differ in one thing are apart", run = tooltipTests.TooltipsThatDifferInOneThingAreApart },
  { name = "tooltip: tooltips that flip are stored once each", run = tooltipTests.TooltipsThatFlipAreStoredOnceEach },
  { name = "tooltip: objectives that differ in other numbers are apart", run = tooltipTests.ObjectivesThatDifferInOtherNumbersAreApart },
  { name = "tooltip: party progress is read again after a roster change", run = tooltipTests.PartyProgressIsReadAgainAfterARosterChange },
  { name = "tooltip: a progress tooltip keeps its quest", run = tooltipTests.LaterQuestsOfAProgressTooltipKeepTheirQuest },
  { name = "tooltip: progress is the member's and the quest's it stands below", run = tooltipTests.ProgressIsTheTitlesMembersAndQuests },
  { name = "tooltip: raid members have a slot too", run = tooltipTests.RaidMembersHaveASlotToo },
  { name = "tooltip: nothing is a member's progress outside a group", run = tooltipTests.NothingIsMembersProgressOutsideAGroup },
  { name = "tooltip: progress keys and values are bounded and sanitized", run = tooltipTests.ProgressKeysAndValuesAreBoundedAndSanitized },
  { name = "tooltip: kinds are kept apart", run = tooltipTests.KindsAreKeptApart },
  { name = "tooltip: only quest titles have a quest ID", run = tooltipTests.OnlyQuestTitlesHaveAQuestID },
  { name = "tooltip: tooltips are recorded again in the next capture", run = tooltipTests.TooltipsAreRecordedAgainInTheNextCapture },
  { name = "tooltip: group lines name a slot not a player", run = tooltipTests.GroupLinesNameASlotNotAPlayer },
  { name = "tooltip: group lines without a matching guid are nobodys", run = tooltipTests.GroupLinesWithoutAMatchingGuidAreNobodys },
  { name = "tooltip: party progress is recorded when it changes", run = tooltipTests.PartyProgressIsRecordedWhenItChanges },
  { name = "tooltip: party progress is recorded again in the next capture", run = tooltipTests.PartyProgressIsRecordedAgainInTheNextCapture },
  { name = "tooltip: progress of strangers and unnamed lines is not recorded", run = tooltipTests.ProgressOfStrangersAndUnnamedLinesIsNotRecorded },
  { name = "tooltip: secret values are skipped one by one", run = tooltipTests.SecretValuesAreSkippedOneByOne },
  { name = "tooltip: texts are sanitized and owners left out", run = tooltipTests.TextsAreSanitizedAndOwnersLeftOut },
  { name = "tooltip: players pets and other units are not recorded", run = tooltipTests.PlayersPetsAndOtherUnitsAreNotRecorded },
  { name = "tooltip: objects are kept by ID or name", run = tooltipTests.ObjectsAreKeptByIDOrName },
  { name = "tooltip: quest tooltips are kept by quest", run = tooltipTests.QuestTooltipsAreKeptByQuest },
  { name = "tooltip: one kill quest leaves room for the next", run = tooltipTests.OneKillQuestLeavesRoomForTheNext },
  { name = "tooltip: limits keep the size bounded", run = tooltipTests.LimitsKeepTheSizeBounded },
  { name = "tooltip: clients without the apis capture as before", run = tooltipTests.ClientsWithoutTheApisCaptureAsBefore },
  { name = "tooltip: tooltips without lines are skipped", run = tooltipTests.TooltipsWithoutLinesAreSkipped },
  { name = "Loot skips a player-sourced loot guid", run = TestLootSkipsPlayerSourcedGuid },
  { name = "Loot still records an npc-sourced loot guid", run = TestLootRecordsNpcSourcedGuid },
  { name = "Loot retains repeated source and link probes for timestamp correlation", run = TestLootKeepsUnchangedCorrelatedSamples },
  { name = "Loot allows a multi-pair all-npc source tuple", run = TestLootAllowsMultiPairAllNpcSourceTuple },
  { name = "Loot skips a multi-pair source tuple with any player guid", run = TestLootSkipsMultiPairSourceTupleWithAnyPlayerGuid },
  { name = "Loot skips an unrecognized (non npc/object/item) guid kind", run = TestLootSkipsUnrecognizedGuidKind },
  { name = "ObjectCast records casts on objects", run = objectCastTests.CastsOnObjectsAreRecorded },
  { name = "ObjectCast never records casts on units", run = objectCastTests.CastsOnUnitsAreNeverRecorded },
  { name = "ObjectCast never records the casts of other units", run = objectCastTests.CastsOfOtherUnitsAreNeverRecorded },
  { name = "ObjectCast does not record the raw event", run = objectCastTests.TheRawEventIsNotRecorded },
  { name = "ObjectCast skips secret and unreadable casts", run = objectCastTests.SecretAndUnreadableCastsAreSkipped },
  { name = "ObjectCast redacts player names in targets", run = objectCastTests.PlayerNamesInTargetsAreRedacted },
  { name = "ObjectCast records nothing outside a capture", run = objectCastTests.NothingIsRecordedOutsideACapture },
  { name = "SoftInteract records objects with their name", run = softInteractTests.ObjectsAreRecordedWithTheirName },
  { name = "SoftInteract records the same object once", run = softInteractTests.TheSameObjectIsRecordedOnce },
  { name = "SoftInteract records an object again after another one", run = softInteractTests.AnObjectIsRecordedAgainAfterAnotherOne },
  { name = "SoftInteract never records units and players", run = softInteractTests.UnitsAndPlayersAreNeverRecorded },
  { name = "SoftInteract does not record the raw event", run = softInteractTests.TheRawEventIsNotRecorded },
  { name = "SoftInteract skips secret values", run = softInteractTests.SecretValuesAreSkipped },
  { name = "SoftInteract only reads the name of the same object", run = softInteractTests.TheNameIsOnlyReadFromTheSameObject },
  { name = "SoftInteract redacts player names in names", run = softInteractTests.PlayerNamesInNamesAreRedacted },
  { name = "SoftInteract adds a name that arrives late", run = softInteractTests.ANameThatArrivesLateIsAddedToTheEntry },
  { name = "SoftInteract asks for a name until the tries are used up", run = softInteractTests.ANameIsAskedForUntilTheTriesAreUsedUp },
  { name = "SoftInteract does not add a late name to another capture", run = softInteractTests.ALateNameIsNotAddedToAnotherCapture },
  { name = "SoftInteract records nothing outside a capture", run = softInteractTests.NothingIsRecordedOutsideACapture },
  { name = "Loot names a looted object by its GUID", run = lootNameTests.LootedObjectIsNamed },
  { name = "Loot reads a looted object's name once", run = lootNameTests.LootedObjectIsNamedOnce },
  { name = "Loot names a looted object again in the next capture", run = lootNameTests.LootedObjectIsNamedAgainInTheNextCapture },
  { name = "Loot only asks for the names of objects", run = lootNameTests.OnlyObjectsAreNamed },
  { name = "Loot names every object of a shared loot", run = lootNameTests.EveryObjectOfASharedLootIsNamed },
  { name = "Loot skips unreadable object names and reads them later", run = lootNameTests.UnreadableNamesAreSkippedAndReadLater },
  { name = "Loot redacts player names in object names", run = lootNameTests.PlayerNamesInObjectNamesAreRedacted },
  { name = "Loot records the same as before without UnitNameFromGUID", run = lootNameTests.ClientsWithoutTheApiRecordTheSameAsBefore },
  { name = "Loot survives an erroring UnitNameFromGUID", run = lootNameTests.AnErroringApiDoesNotLoseTheLoot },
  { name = "should name a looted npc by its ID after leaving the instance", run = npcLookupTests.NamesALootedNpcAfterLeavingTheInstance },
  { name = "should not look up npcs looted outside instances", run = npcLookupTests.IgnoresNpcsLootedOutsideInstances },
  { name = "should only look up creatures and vehicles", run = npcLookupTests.OnlyLooksUpCreaturesAndVehicles },
  { name = "should look up each npc once", run = npcLookupTests.LooksUpEachNpcOnce },
  { name = "should space the npc lookups", run = npcLookupTests.SpacesTheLookups },
  { name = "should ask again when the npc answer is empty or hidden", run = npcLookupTests.AsksAgainWhenTheAnswerIsEmptyOrHidden },
  { name = "should give up on an npc the client does not know", run = npcLookupTests.GivesUpOnAnNpcTheClientDoesNotKnow },
  { name = "should stop npc lookups when the capture stops", run = npcLookupTests.StopsWhenTheCaptureStops },
  { name = "should ignore a pending npc lookup of an earlier capture", run = npcLookupTests.IgnoresAPendingLookupOfAnEarlierCapture },
  { name = "should wait the full delay after every instance exit", run = npcLookupTests.WaitsAfterEveryExit },
  { name = "should redact player names in a looked up npc name", run = npcLookupTests.RedactsPlayerNamesInTheName },
  { name = "should record no npc names without C_TooltipInfo", run = npcLookupTests.ClientsWithoutTheApiRecordNothing },
  { name = "UnitInteraction skips an unrecognized guid kind", run = TestUnitInteractionSkipsUnrecognizedGuidKind },
  { name = "SanitizeText escapes pattern-magic characters in names", run = TestSanitizeTextEscapesSpecialCharactersInNames },
  { name = "CHAT_MSG_LOOT args dispatched to trackers are sanitized", run = TestChatMsgLootDispatchArgsAreSanitized },
  { name = "unit interaction mouseover records GUID and name", run = TestUnitInteractionMouseover },
  { name = "UnitInteraction skips a mouseover player's guid/name", run = TestUnitInteractionMouseoverPlayerIsSkipped },
  { name = "unit state tracker records level and classification", run = TestUnitStateTracker },
  { name = "should record whether the npc target is within ~28 yards", run = TestUnitStateRecordsTargetDistance },
  { name = "should record npc subname from unit tooltip", run = TestUnitStateRecordsSubNameFromTooltip },
  { name = "should record the npc guid together with each subname", run = TestUnitStateRecordsGuidWithSubName },
  { name = "should redact player names in npc subname", run = TestUnitStateSanitizesSubName },
  { name = "should detect level lines by line type when UnitLevel exists", run = TestUnitStateUsesUnitLevelLineTypeWhenAvailable },
  { name = "should detect level lines by text when the line type does not say so", run = TestUnitStateDetectsLevelLinesWithoutLevelLineType },
  { name = "should keep titles that only look like level lines", run = TestUnitStateKeepsTitlesThatLookLikeLevelLines },
  { name = "should not record subname for players, player pets or other units", run = TestUnitStateSkipsSubNameForPlayersPetsAndOtherUnits },
  { name = "should register every event a tracker listens to", run = TestEveryTrackerEventIsRegistered },
  { name = "should record and sample the mouseover unit on UPDATE_MOUSEOVER_UNIT", run = TestMouseoverEventIsRecordedAndSampled },
  { name = "should not record or sample UPDATE_MOUSEOVER_UNIT for players, pets and other units", run = TestMouseoverEventIsFilteredForPlayersPetsAndOtherUnits },
  { name = "should record leaving an npc once and clear the mouseover streams", run = TestMouseoverLeavingNpcIsRecordedOnce },
  { name = "interaction windows record their unit at show and hide", run = TestInteractionWindowsRecordTheirUnit },
  { name = "a trade partner is never recorded", run = TestTradePartnerIsNotRecorded },
  { name = "ghost state is recorded at capture start and when it changes", run = TestGhostStateIsRecorded },
  { name = "a failing ghost state call is reported and does not stop the capture", run = TestFailingGhostStateIsReported },
  { name = "the trivial quest range follows the level on Forever", run = TestTrivialRangeFollowsTheLevelOnForever },
  { name = "the green quest range is recorded on clients without a trivial range", run = TestQuestGreenRangeOnClassic },
  { name = "the level is recorded without a working quest range", run = TestLevelIsRecordedWithoutAWorkingRange },
  { name = "realm rules are recorded once", run = TestRealmRulesAreRecordedOnce },
  { name = "another addon's season stand-in is not recorded", run = TestAddonsSeasonStandInIsNotRecorded },
  { name = "a failing realm rule is reported and does not stop the capture", run = TestFailingRealmRuleIsReported },
  { name = "a hidden unit is told from no unit", run = TestHiddenUnitIsToldFromNoUnit },
  { name = "should record leaving an npc that was hovered at capture start", run = TestMouseoverLeavingNpcHoveredAtCaptureStartIsRecorded },
  { name = "Merchant classic API records items", run = TestMerchantClassicAPIRecordsItems },
  { name = "Merchant modern API records items", run = TestMerchantModernAPIRecordsItems },
  { name = "Merchant close probes known indices", run = TestMerchantCloseProbesKnownIndices },
  { name = "Merchant records changed items", run = TestMerchantRecordsChangedItems },
  { name = "Merchant empty vendor", run = TestMerchantEmptyVendor },
  { name = "Trainer services recorded per NPC", run = TestTrainerServicesRecordedPerNpc },
  { name = "Merchant updates are private triggers", run = TestMerchantUpdatesArePrivateTriggers },
  { name = "quest poi tracker records quest log pois", run = TestQuestPOTracker },
  { name = "quest poi tracker handles QUEST_POI_UPDATE", run = TestQuestPOTrackerQuestPOIUpdate },
  { name = "quest poi tracker samples a same-frame QUEST_POI_UPDATE on the next frame", run = TestQuestPOTrackerSameFrameQuestPOIUpdate },
  { name = "game object tracker records object name", run = TestGameObjectTrackerRecordsObjectName },
  { name = "game object tracker skips unreadable UnitName line", run = TestGameObjectTrackerSkipsUnreadableUnitNameLine },
  { name = "should record the first tooltip line as the object name without a UnitName line", run = TestGameObjectTrackerRecordsFirstLineWithoutUnitNameLine },
  { name = "should prefer the UnitName line and skip restricted GUIDs", run = TestGameObjectTrackerPrefersUnitNameLine },
  { name = "should record the object GUID together with the object name", run = TestGameObjectTrackerRecordsObjectGUID },
  { name = "should not record names from unit, player or pet tooltips", run = TestGameObjectTrackerSkipsNonObjectTooltips },
  { name = "should redact player names in object names", run = TestGameObjectTrackerRedactsPlayerNamesInObjectNames },
}

local failures = 0
for _, test in ipairs(tests) do
  local ok, err = pcall(test.run)
  print((ok and "PASS " or "FAIL ") .. test.name)
  if not ok then
    failures = failures + 1
    print(err)
  end
end
assert(failures == 0, failures .. " test(s) failed")
print(#tests .. " tests passed")
