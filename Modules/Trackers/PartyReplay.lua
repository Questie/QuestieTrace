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
        or Secret(row.finished) or (row.finished ~= nil and type(row.finished) ~= "boolean") then return end
    -- QuestieSerializer omits false fields on single updates. Questie treats
    -- an absent flag as unfinished even if the counters happen to match.
    copy[index] = { fulfilled = row.fulfilled, required = row.required, finished = row.finished == true }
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

local function BeginUpdate(kind, sender)
  if not capture then return end
  local now = GetTime()
  if now - window >= 1 then window, inWindow = now, 0 end
  if recorded >= MAX_PER_CAPTURE or inWindow >= MAX_PER_SECOND then return Drop() end
  local member = Member(sender)
  if not member then
    -- Questie also removes every quest when a peer leaves. This is roster
    -- cleanup and must not consume the next group's update budget.
    if kind ~= "remove" and kind ~= "rejected" then Drop() end
    return
  end
  inWindow = inWindow + 1
  recorded = recorded + 1
  return member
end

-- Protocol and reason are always our own constants. Only the length of a
-- reassembled message is useful here. Never copy a packet or error text.
local function Rejection(member, protocol, reason, message)
  local size
  if not Secret(message) and type(message) == "string" then size = #message end
  Append({ kind = "rejected", id = member.id, slot = member.slot, protocol = protocol, reason = reason, payloadSize = size })
end

local function RejectedMessage(protocol, reason, message, sender)
  local member = BeginUpdate("rejected", sender)
  if member then Rejection(member, protocol, reason, message) end
end

local function Record(kind, sender, questID, payload)
  local member = BeginUpdate(kind, sender)
  if not member then return end
  local update = { kind = kind, slot = member.slot, id = member.id }
  if kind == "visibility" then
    update.visibility = Visibility(payload)
    if not update.visibility then
      Drop()
      return Rejection(member, "QuestieV1", "invalid_snapshot")
    end
  else
    if not Integer(questID, 1, 10000000) then
      Drop()
      -- The removal reader also sees redundant removals. Report both there.
      if kind == "remove" then return end
      return Rejection(member, "questie", "invalid_quest")
    end
    update.questID = questID
    if kind == "progress" then
      update.objectives = Progress(payload)
      if not update.objectives then
        Drop()
        return Rejection(member, "questie", "invalid_objectives")
      end
    end
  end
  Append(update)
end

local function GroupChannel(distribution)
  return not Secret(distribution) and (distribution == "PARTY" or distribution == "RAID"
    or distribution == "INSTANCE_CHAT" or distribution == "WHISPER")
end

-- InsertQuestDataPacketV2 can silently stop at a missing objective. Check
-- the declared layout without decoding a second time or keeping any values.
local function CompleteLog(block)
  if type(block) ~= "table" or not Integer(block[1], 0, MAX_QUESTS) then return false end
  local offset = 2
  for _ = 1, block[1] do
    local count = block[offset + 1]
    if not Integer(count, 0, MAX_OBJECTIVES) then return false end
    offset = offset + 2 + count * 4 -- quest ID and count, then id/type/fulfilled/required per objective
  end
  return offset == #block + 1
end

-- Questie dispatches synchronously inside a pcall. A successful read can
-- leave state unchanged (requests, redundant removals, empty logs). Observe
-- dispatch itself instead of inferring failure from a lack of changes.
local function ObserveLegacy(receiver)
  if not receiver or type(receiver.OnCommReceived) ~= "function" or type(receiver.OnCommReceived_unsafe) ~= "function"
      or type(receiver.packets) ~= "table" or not next(receiver.packets) then return end
  for _, handler in pairs(receiver.packets) do
    if type(handler) ~= "table" or type(handler.read) ~= "function" then return end
  end

  -- Only a status crosses the nested post-hooks. The outer receiver always
  -- returns, including when its protected decoder or handler threw an error.
  local outcome
  for messageID, handler in pairs(receiver.packets) do
    hooksecurefunc(handler, "read", function(packet)
      if not capture then return end
      outcome = true
      -- Missing fields can make an update or removal a silent no-op.
      if messageID == receiver.QC_ID_BROADCAST_QUEST_UPDATE then
        local quest = packet.quest
        if type(quest) ~= "table" or not quest.id then
          outcome = "invalid_quest"
        elseif not quest.objectives then
          outcome = "invalid_objectives"
        end
      elseif messageID == receiver.QC_ID_BROADCAST_QUEST_REMOVE and not Integer(packet.id, 1, 10000000) then
        outcome = "invalid_quest"
      elseif messageID == receiver.QC_ID_BROADCAST_FULL_QUESTLIST and not CompleteLog(packet[1]) then
        outcome = "invalid_log"
      end
    end)
  end
  hooksecurefunc(receiver, "OnCommReceived_unsafe", function()
    -- This path includes unknown message types and incompatible versions.
    if capture and not outcome then outcome = "unhandled_packet" end
  end)
  hooksecurefunc(receiver, "OnCommReceived", function(prefix, message, distribution, sender)
    local result = outcome
    outcome = nil
    if not capture or result == true or Secret(prefix) or prefix ~= "questie" or not GroupChannel(distribution) then return end
    RejectedMessage("questie", result or "receiver_error", message, sender)
  end)
end

-- Questie reaches these methods after accepting a group update. Both full
-- quest lists and single-quest messages pass through RegisterTooltip.
local attached, visibility
local function Attach()
  local loader = _G.QuestieLoader
  local modules = loader and loader._modules
  if attached or not modules then return end
  attached = true
  ObserveLegacy(modules.QuestieComms and modules.QuestieComms.private)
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
    -- A valid snapshot always replaces the table, even when it is empty
    -- or identical. A failed decode or validation leaves the old one intact.
    hooksecurefunc(visibility, "OnCommReceived", function(prefix, message, distribution, sender)
      if not capture or Secret(prefix) or prefix ~= "QuestieV1" or not GroupChannel(distribution) then return end
      if Secret(sender) or type(sender) ~= "string" or type(visibility.remoteQuestVisibility) ~= "table" then return end
      local snapshot = visibility.remoteQuestVisibility[sender]
      if type(snapshot) ~= "table" or seenSnapshots[snapshot] then
        return RejectedMessage("QuestieV1", "invalid_snapshot", message, sender)
      end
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
