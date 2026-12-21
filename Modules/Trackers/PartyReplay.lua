---@type QuestieTraceCore
local Core = QuestieTraceCore

local MAX_PER_SECOND, MAX_PER_CAPTURE = 128, 8192
local MAX_OBJECTIVES, MAX_QUESTS = 32, 100
---@type CaptureState?
local capture
local numberFor, roster, seenSnapshots
local window, inWindow, recorded

local function Secret(value)
  return issecretvalue and issecretvalue(value)
end

local function Integer(value, low, high)
  return not Secret(value) and type(value) == "number" and value >= low and value <= high and value % 1 == 0
end

local function Append(value)
  local stream = capture.session.functions.PartyReplay
  stream[#stream + 1] = {
    t = GetTime() - capture.startedAt, tp = GetTimePreciseSec() - capture.startedAtPrecise, v = value,
  }
end

local function IsPeer(token, group)
  if not UnitExists(token) then return false end
  if group == "party" then return true end
  local ok, isPlayer = pcall(UnitIsUnit, token, "player")
  return ok and not Secret(isPlayer) and isPlayer == false
end

-- Slots describe where to replay an update. A missing ID means the occupant
-- could not be identified. Never carry the previous slot's ID forward.
local function SampleRoster()
  if not capture then return end
  local group = IsInRaid() and "raid" or IsInGroup() and "party" or "solo"
  local members = {}
  local slots = group == "raid" and 40 or group == "party" and 4 or 0
  for slot = 1, slots do
    local token = group .. slot
    if IsPeer(token, group) then
      local member = { slot = slot, id = numberFor(token) }
      local online = UnitIsConnected(token)
      if not Secret(online) and type(online) == "boolean" then member.online = online end
      members[#members + 1] = member
    end
  end
  local state = { kind = "roster", group = group, members = members }
  if not Core.DeepCompare(roster, state) then
    roster = state
    Append(state)
  end
end

local function Drop()
  local functions = capture.session.functions
  local dropped = functions.PartyUpdatesDropped
  if not dropped then
    dropped = { { t = GetTime() - capture.startedAt, tp = GetTimePreciseSec() - capture.startedAtPrecise, v = 0 } }
    functions.PartyUpdatesDropped = dropped
  end
  dropped[1].v = dropped[1].v + 1
end

-- Recheck the live occupant even between roster events. A stale sender or
-- an ambiguous match is worse than a gap in replay.
local function Member(sender)
  if Secret(sender) or type(sender) ~= "string" then return end
  local found
  for _, member in ipairs(roster.members) do
    if member.id and numberFor(roster.group .. member.slot, sender) == member.id then
      if found then return end
      found = member
    end
  end
  return found
end

local function Progress(rows)
  if type(rows) ~= "table" then return end
  local copy = {}
  for index, row in pairs(rows) do
    if not Integer(index, 1, MAX_OBJECTIVES) or type(row) ~= "table"
        or not Integer(row.fulfilled, 0, 1000000) or not Integer(row.required, 0, 1000000)
        or Secret(row.finished) or type(row.finished) ~= "boolean" then return end
    copy[index] = { fulfilled = row.fulfilled, required = row.required, finished = row.finished }
  end
  return copy
end

local function Visibility(snapshot)
  local copy, count = {}, 0
  for questID, visible in pairs(snapshot) do
    count = count + 1
    if count > MAX_QUESTS or not Integer(questID, 1, 10000000) or Secret(visible) or type(visible) ~= "boolean" then return end
    copy[questID] = visible
  end
  return copy
end

local function Record(kind, sender, questID, payload)
  if not capture then return end
  local now = GetTime()
  if now - window >= 1 then window, inWindow = now, 0 end
  if recorded >= MAX_PER_CAPTURE or inWindow >= MAX_PER_SECOND then return Drop() end
  local member = Member(sender)
  if not member then
    -- Questie also removes every quest when a peer leaves. This is roster
    -- cleanup and must not consume the next group's update budget.
    if kind ~= "remove" then Drop() end
    return
  end
  inWindow = inWindow + 1

  local update = { kind = kind, slot = member.slot, id = member.id }
  if kind == "visibility" then
    update.visibility = Visibility(payload)
    if not update.visibility then return Drop() end
  else
    if not Integer(questID, 1, 10000000) then return Drop() end
    update.questID = questID
    if kind == "progress" then
      update.objectives = Progress(payload)
      if not update.objectives then return Drop() end
    end
  end
  recorded = recorded + 1
  Append(update)
end

-- Questie reaches these methods after accepting a group update. Both full
-- quest lists and single-quest messages pass through RegisterTooltip.
local attached, visibility
local function Attach()
  local loader = _G.QuestieLoader
  local modules = loader and loader._modules
  if attached or not modules then return end
  attached = true
  local data = modules.QuestieComms and modules.QuestieComms.data
  if data and type(data.RegisterTooltip) == "function" and type(data.RemoveQuestFromPlayer) == "function" then
    hooksecurefunc(data, "RegisterTooltip", function(_, questID, sender, rows)
      Record("progress", sender, questID, rows)
    end)
    hooksecurefunc(data, "RemoveQuestFromPlayer", function(_, questID, sender)
      Record("remove", sender, questID)
    end)
  end

  visibility = modules.CommsVisibility
  if visibility and type(visibility.OnCommReceived) == "function" then
    -- Questie atomically replaces the table on acceptance. Ignore the wire
    -- arguments and skip rejected messages that leave the same table in place.
    hooksecurefunc(visibility, "OnCommReceived", function(_, _, _, sender)
      if not capture or Secret(sender) or type(sender) ~= "string" then return end
      local snapshot = visibility.remoteQuestVisibility and visibility.remoteQuestVisibility[sender]
      if type(snapshot) ~= "table" or seenSnapshots[snapshot] then return end
      seenSnapshots[snapshot] = true
      Record("visibility", sender, nil, snapshot)
    end)
  end
end

-- AceComm retains the receiver function during Questie initialization.
-- Install the inert hook before login even when consent comes later.
local frame = CreateFrame("Frame")
frame:RegisterEvent("ADDON_LOADED")
frame:RegisterEvent("UNIT_CONNECTION")
frame:SetScript("OnEvent", function(_, event, addon)
  if event == "UNIT_CONNECTION" then
    SampleRoster()
  elseif addon == "Questie" or addon == "QuestieTrace" then
    Attach()
  end
end)

Core.RegisterTracker({
  events = { "GROUP_JOINED", "GROUP_LEFT", "GROUP_ROSTER_UPDATE", "PLAYER_ENTERING_WORLD" },
  Init = function(current)
    capture = current
    current.session.functions.PartyReplay = {}
    numberFor = Core.NewPartyNumbering()
    window, inWindow, recorded = GetTime(), 0, 0
    seenSnapshots = setmetatable({}, { __mode = "k" })
    Attach()
    -- A rejected message leaves the last accepted table in place, even
    -- when that table predates consent or belongs to the previous capture.
    if visibility and visibility.remoteQuestVisibility then
      for _, snapshot in pairs(visibility.remoteQuestVisibility) do
        if type(snapshot) == "table" then seenSnapshots[snapshot] = true end
      end
    end
    SampleRoster()
  end,
  OnEvent = SampleRoster,
  OnCaptureStopped = function()
    capture, numberFor, roster, seenSnapshots = nil, nil, nil, nil
  end,
})
