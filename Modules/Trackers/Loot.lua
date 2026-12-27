---@type QuestieTraceCore
local Core = QuestieTraceCore
---@type fun(...): PackedArgs
local PackArgs = Core.PackArgs
---@type fun(t1: any, t2: any, ignore_mt: boolean?, visited: table?): boolean
local DeepCompare = Core.DeepCompare

local C_After = C_Timer.After

---------------------------------------------------------------------------
-- WoW API return schemas (for trace analyzer display labels)
---------------------------------------------------------------------------
-- GetNumLootItems() -> number numLootItems
--
-- GetLootSlotInfo(slot) -> string  lootIcon,
--                          string  lootName,
--                          number  lootQuantity,
--                          number  currencyID,
--                          number  lootQuality,
--                          boolean locked,
--                          boolean isQuestItem,
--                          number  questID,
--                          boolean isActive
--
-- GetLootSourceInfo(slot) -> string guid,
--                            number quantity
--
-- GetLootSlotLink(index) -> string itemLink
--
-- GetLootSlotType(slotIndex) -> number slotType
--
-- UnitNameFromGUID(guid) -> string unitName, string unitServer (Forever only)
--   stored as functions[key][objectGUID] for each GameObject GUID in GetLootSourceInfo; see RecordObjectName.
--
-- C_TooltipInfo.GetHyperlink("unit:Creature-0-0-0-0-<npcID>-0000000000") -> TooltipData, line 1 is the NPC's name
--   stored as functions["NpcLookup"][npcID] = name (string), for each NPC looted while the client restricts
--   inside an instance (dungeons and raids, where every name of a unit is hidden). Looked up by ID once the player
--   has left it; see QueueNpcLookups. Not recorded if the capture stops before then, and an NPC the client
--   never answers for (MAX_LOOKUP_TRIES) gets no entry.
---------------------------------------------------------------------------

---@class LootSlotStreams
---@field info FunctionStreamEntry[]
---@field source FunctionStreamEntry[]
---@field link FunctionStreamEntry[]
---@field type FunctionStreamEntry[]

-- Stream references (set during Init)
---@type table<string, FunctionStream>
local functions
---@type table<number, LootSlotStreams>? [slot] -> { info=stream, source=stream, link=stream, type=stream }
local lootSlotStreams
---@type table<string, FunctionStreamEntry[]>? Keyed by object GUID; nil on clients without UnitNameFromGUID.
local objectNameStreams
---@type table<number, FunctionStreamEntry[]>? Keyed by NPC ID; nil on clients without C_TooltipInfo.GetHyperlink.
local npcLookupStreams
---@type CaptureState?
local activeCapture
---@type number[] NPC IDs still to look up
local npcQueue = {}
---@type table<number, number> Lookups done per NPC ID this capture; an ID is queued once
local npcTries = {}
---@type number Counts the scheduled lookup steps; only the latest one runs, so each instance exit restarts the delay
local npcLookupStep = 0

---@type number Seconds between two lookups: every one of an unknown NPC asks the server
local LOOKUP_INTERVAL = 0.5
---@type number Seconds to wait after a loading screen that ended outside an instance, so the client can settle
local LEAVE_DELAY = 3
---@type number An answer is often empty the first time, so an NPC is asked for this often
local MAX_LOOKUP_TRIES = 5

---Safely call a function and return the first result.
---@param fn function?
---@param ... any
---@return boolean ok
---@return any value
local function SafeScalarCall(fn, ...)
  if type(fn) ~= "function" then return false, nil end
  local ok, value = pcall(fn, ...)
  if not ok then return false, nil end
  return true, value
end

---Safely call a function and pack all returned values.
---@param fn function?
---@param ... any
---@return boolean ok
---@return PackedArgs? value
local function SafePackedCall(fn, ...)
  if type(fn) ~= "function" then return false, nil end
  local packed = PackArgs(pcall(fn, ...))
  if not packed[1] then return false, nil end

  local out = { n = packed.n - 1 }
  for i = 2, packed.n do
    out[i - 1] = packed[i]
  end
  return true, out
end

--- Get or create a parameterized function stream for a given function name and key.
---@param funcName string
---@param key string|number
---@return FunctionStreamEntry[]
local function GetOrCreateParamStream(funcName, key)
  if not functions[funcName] then
    functions[funcName] = {}
  end
  local streams = functions[funcName]
  ---@cast streams table<string|number, FunctionStreamEntry[]>
  if not streams[key] then
    streams[key] = {}
  end
  return streams[key]
end

---Append a scalar value to a stream if it changed.
---@param stream FunctionStreamEntry[]
---@param t number
---@param tp number
---@param value any
local function AppendScalarIfChanged(stream, t, tp, value)
  local prev = stream[#stream]
  if not prev or prev.v ~= value then
    stream[#stream + 1] = { t = t, tp = tp, v = value }
  end
end

---Append a packed value to a stream if it changed.
---@param stream FunctionStreamEntry[]
---@param t number
---@param tp number
---@param value PackedArgs
local function AppendPackedIfChanged(stream, t, tp, value)
  local prev = stream[#stream]
  if not prev or not DeepCompare(prev.v, value) then
    stream[#stream + 1] = { t = t, tp = tp, v = value }
  end
end

---Ensure stream references exist for a loot slot.
---@param slot number
---@return LootSlotStreams streams
local function GetOrCreateSlotStreams(slot)
  lootSlotStreams = lootSlotStreams or {}
  if not lootSlotStreams[slot] then
    lootSlotStreams[slot] = {
      info = GetOrCreateParamStream("GetLootSlotInfo", slot),
      source = GetOrCreateParamStream("GetLootSourceInfo", slot),
      link = GetOrCreateParamStream("GetLootSlotLink", slot),
      type = GetOrCreateParamStream("GetLootSlotType", slot),
    }
  end
  return lootSlotStreams[slot]
end

---Sample GetNumLootItems and append the observed API return.
---@param t number
---@param tp number
---@return number? itemCount
local function SampleLootCount(t, tp)
  local ok, itemCount = SafeScalarCall(GetNumLootItems)
  if not ok then return nil end

  local countStream = functions["GetNumLootItems"]
  ---@cast countStream FunctionStreamEntry[]
  AppendScalarIfChanged(countStream, t, tp, itemCount)

  if type(itemCount) == "number" then return itemCount end
  return nil
end

---Whether every GUID present in a packed GetLootSourceInfo tuple
---(guid1, qty1, guid2, qty2, ...) is safe to store. Mirrors the allow-list
---used by UnitInteraction.lua: only recognized non-player kinds are kept, so
---a player GUID *or* an unrecognized GUID kind causes the whole tuple to be
---discarded (see AGENTS.md/CLAUDE.md "Privacy": discard if "player" or
---unrecognized).
---@param source PackedArgs?
---@return boolean allowed
local function IsLootSourceAllowed(source)
  if type(source) ~= "table" then return true end
  for i = 1, source.n or 0, 2 do
    ---@type any
    local guid = source[i]
    if guid ~= nil then
      ---@type "player"|"npc"|"object"|"item"|nil
      local kind = Core.ParseGUIDKind(guid)
      if kind ~= "npc" and kind ~= "object" and kind ~= "item" then
        return false
      end
    end
  end
  return true
end

---Record the name of a looted game object. GetLootSourceInfo only gives its GUID, and Forever's object
---tooltips have no GUID, so nothing else tells which name belongs to which object ID. The stream is keyed by
---the GUID to join it with GetLootSourceInfo. A known name is not read again; an unreadable one is, at the
---next probe.
---
---Privacy: only called for GameObject GUIDs, so the client is never asked for a player's, pet's or NPC's name.
---The realm of the answer is not stored, a restricted (secret) name is dropped, and the rest is sanitized:
---player-made objects can carry their owner's name.
---@param t number
---@param tp number
---@param objectGUID string
local function RecordObjectName(t, tp, objectGUID)
  if not objectNameStreams or objectNameStreams[objectGUID] then return end

  local ok, returns = SafePackedCall(UnitNameFromGUID, objectGUID)
  if not ok or not returns then return end
  local name = returns[1]
  if issecretvalue and issecretvalue(name) then return end
  if type(name) ~= "string" or name == "" or name == UNKNOWNOBJECT then return end
  objectNameStreams[objectGUID] = { { t = t, tp = tp, v = { n = 1, Core.SanitizeText(name) } } }
end

---Record the names of the game objects among a slot's loot sources.
---@param t number
---@param tp number
---@param source PackedArgs An allowed GetLootSourceInfo tuple (guid1, qty1, guid2, qty2, ...)
local function RecordObjectNames(t, tp, source)
  for i = 1, source.n or 0, 2 do
    local guid = source[i]
    if Core.ParseGUIDKind(guid) == "object" then RecordObjectName(t, tp, guid) end
  end
end

---Whether the player is inside a dungeon, raid or other instance, where the client hides every unit's name.
---C_Secrets.HasSecretRestrictions is no stand-in: Forever answers true outside instances too.
---@return boolean
local function IsInsideInstance()
  if type(IsInInstance) ~= "function" then return false end
  local ok, inInstance = pcall(IsInInstance)
  return ok and inInstance == true
end

---The name the client gives an NPC ID: the first line of its unit tooltip.
---@param npcID number
---@return string? name Nil while the client has no answer or hides it
local function LookupNpcName(npcID)
  local ok, data = pcall(C_TooltipInfo.GetHyperlink, "unit:Creature-0-0-0-0-" .. npcID .. "-0000000000")
  if (not ok) or type(data) ~= "table" or (issecretvalue and issecretvalue(data)) then return nil end
  local lines = data.lines
  local line = type(lines) == "table" and lines[1]
  local name = type(line) == "table" and line.leftText
  if issecretvalue and issecretvalue(name) then return nil end
  if type(name) ~= "string" or name == "" then return nil end
  return Core.SanitizeText(name)
end

local ScheduleNpcLookup

---Look up the next queued NPC. Back inside an instance, the queue waits for the next loading screen.
---@param capture CaptureState
---@param token number The capture.token the step was scheduled in; a restarted capture reuses the capture table
---@param step number
local function LookupNextNpc(capture, token, step)
  if activeCapture ~= capture or capture.token ~= token or npcLookupStep ~= step then return end
  if #npcQueue == 0 or IsInsideInstance() then return end

  local npcID = table.remove(npcQueue, 1)
  local name = LookupNpcName(npcID)
  if name then
    npcLookupStreams[npcID] = {
      {
        t = GetTime() - capture.startedAt,
        tp = GetTimePreciseSec() - capture.startedAtPrecise,
        v = name,
      },
    }
  else
    npcTries[npcID] = npcTries[npcID] + 1
    if npcTries[npcID] < MAX_LOOKUP_TRIES then npcQueue[#npcQueue + 1] = npcID end
  end
  ScheduleNpcLookup(capture, LOOKUP_INTERVAL)
end

---@param capture CaptureState
---@param delay number
ScheduleNpcLookup = function(capture, delay)
  if #npcQueue == 0 then return end
  npcLookupStep = npcLookupStep + 1
  local token, step = capture.token, npcLookupStep
  C_After(delay, function() LookupNextNpc(capture, token, step) end)
end

---Queue the NPCs among a slot's loot sources for a lookup by ID, when the player is in an instance.
---Inside a dungeon the loot source GUID is readable but no unit name is, so the names are asked for after leaving:
---nothing runs while the player is inside, and the loading screen that leaves starts the lookups.
---
---Privacy: only Creature and Vehicle GUIDs are queued, and only their NPC ID is used: no unit is asked for its
---name, so a player's, pet's or minion's cannot come back. The name is sanitized.
---@param source PackedArgs An allowed GetLootSourceInfo tuple (guid1, qty1, guid2, qty2, ...)
local function QueueNpcLookups(source)
  if (not npcLookupStreams) or (not activeCapture) or (not IsInsideInstance()) then return end
  for i = 1, source.n or 0, 2 do
    local guid = source[i]
    if Core.ParseGUIDKind(guid) == "npc" and (guid:find("^Creature%-") or guid:find("^Vehicle%-")) then
      local npcID = tonumber(guid:match("%-(%d+)%-%x+$"))
      if npcID and not npcTries[npcID] then
        npcTries[npcID] = 0
        npcQueue[#npcQueue + 1] = npcID
      end
    end
  end
end

---Start the lookups of the queued NPCs once a loading screen has ended outside an instance.
local function StartNpcLookups()
  if (not activeCapture) or IsInsideInstance() then return end
  ScheduleNpcLookup(activeCapture, LEAVE_DELAY)
end

-- Not a recorded event: PLAYER_ENTERING_WORLD only says when to look names up.
local loadingScreenFrame = CreateFrame("Frame")
loadingScreenFrame:RegisterEvent("PLAYER_ENTERING_WORLD")
loadingScreenFrame:SetScript("OnEvent", StartNpcLookups)

---Probe one loot slot and append successful observed API returns.
---@param t number
---@param tp number
---@param slot number
local function ProbeLootSlot(t, tp, slot)
  local streams = GetOrCreateSlotStreams(slot)

  local infoOk, info = SafePackedCall(GetLootSlotInfo, slot)
  if infoOk and info then
    AppendPackedIfChanged(streams.info, t, tp, info)
  end

  -- Privacy: never record a loot source GUID that belongs to a player, or
  -- to an unrecognized GUID kind.
  local sourceOk, source = SafePackedCall(GetLootSourceInfo, slot)
  if sourceOk and source and IsLootSourceAllowed(source) then
    -- Keep every successful source sample: link and source streams are
    -- correlated by exact timestamp, so an unchanged source must still be
    -- present when the link changes (and vice versa).
    streams.source[#streams.source + 1] = { t = t, tp = tp, v = source }
    RecordObjectNames(t, tp, source)
    QueueNpcLookups(source)
  end

  local linkOk, link = SafeScalarCall(GetLootSlotLink, slot)
  if linkOk then
    -- Likewise preserve every successful link sample for exact-time matching.
    streams.link[#streams.link + 1] = { t = t, tp = tp, v = link }
  end

  local typeOk, slotType = SafeScalarCall(GetLootSlotType, slot)
  if typeOk then
    AppendScalarIfChanged(streams.type, t, tp, slotType)
  end
end

---Sample current loot slots by calling raw APIs.
---@param capture CaptureState
local function SampleLootOpen(capture)
  local t = GetTime() - capture.startedAt
  local tp = GetTimePreciseSec() - capture.startedAtPrecise
  local itemCount = SampleLootCount(t, tp)
  if not itemCount or itemCount < 1 then return end

  for slot = 1, itemCount do
    ProbeLootSlot(t, tp, slot)
  end
end

---Sample loot APIs at close without inventing inactive values.
---Known slot indices are probed because close is the causal event where raw
---loot APIs may naturally change to nil/zero/error states.
---@param capture CaptureState
local function SampleLootClose(capture)
  local t = GetTime() - capture.startedAt
  local tp = GetTimePreciseSec() - capture.startedAtPrecise
  SampleLootCount(t, tp)

  if lootSlotStreams then
    for slot in pairs(lootSlotStreams) do
      ProbeLootSlot(t, tp, slot)
    end
  end
end

Core.RegisterTracker({
  events = { "LOOT_READY", "LOOT_CLOSED" },

  ---@param capture CaptureState
  Init = function(capture)
    functions = capture.session.functions
    functions["GetNumLootItems"] = {}
    lootSlotStreams = nil
    objectNameStreams = type(UnitNameFromGUID) == "function" and {} or nil
    functions["UnitNameFromGUID"] = objectNameStreams
    activeCapture = capture
    npcQueue = {}
    npcTries = {}
    npcLookupStep = npcLookupStep + 1
    npcLookupStreams = (C_TooltipInfo and C_TooltipInfo.GetHyperlink) and {} or nil
    functions["NpcLookup"] = npcLookupStreams

    -- Initial sample stores the observed API return, if the API is available.
    SampleLootCount(0, 0)
  end,

  OnCaptureStopped = function()
    activeCapture = nil
  end,

  ---@param capture CaptureState
  ---@param event string
  OnEvent = function(capture, event)
    if event == "LOOT_READY" then
      SampleLootOpen(capture)
    elseif event == "LOOT_CLOSED" then
      SampleLootClose(capture)
    end
  end,
})
