---@type QuestieTraceCore
local Core = QuestieTraceCore

-- Never mix a replacement count (which can report zero) with native watch slots.
local function WatchReader()
  local legacyCount, count = Core.GetClientFunctions("GetNumQuestWatches", C_QuestLog, "GetNumQuestWatches")
  local index, id = Core.GetClientFunctions("GetQuestIndexForWatch", C_QuestLog, "GetQuestIDForQuestWatchIndex")
  if count and id and issecurevariable(C_QuestLog, "GetNumQuestWatches")
      and issecurevariable(C_QuestLog, "GetQuestIDForQuestWatchIndex") then
    return count, id
  end

  local title = Core.GetClientFunctions("GetQuestLogTitle", C_QuestLog, "GetInfo")
  if legacyCount and index and title and issecurevariable(_G, "GetNumQuestWatches")
      and issecurevariable(_G, "GetQuestIndexForWatch") and issecurevariable(_G, "GetQuestLogTitle") then
    return legacyCount, function(slot)
      local row = index(slot)
      if row then return select(8, title(row)) end
    end
  end
end

local getCount, getID

-- A slot can exist before its log row does. Wait for a complete read.
local function ReadWatches()
  local count = getCount()
  if (issecretvalue and issecretvalue(count)) or type(count) ~= "number" or count < 0 or count > 100 or count % 1 ~= 0 then return end
  local watches = {}
  for slot = 1, count do
    local id = getID(slot)
    if (issecretvalue and issecretvalue(id)) or type(id) ~= "number" or id <= 0 or id % 1 ~= 0 then return end
    watches[slot] = id
  end
  return watches
end

---@param capture CaptureState
local function Sample(capture)
  if not getCount then return end
  local ok, watches = pcall(ReadWatches)
  if ok and watches then Core.RecordChange(capture, "QuestWatches", watches) end
end

Core.RegisterTracker({
  events = { "QUEST_WATCH_LIST_CHANGED", "QUEST_WATCH_UPDATE", "QUEST_LOG_UPDATE", "PLAYER_ENTERING_WORLD" },
  Init = function(capture)
    getCount, getID = WatchReader()
    Sample(capture)
  end,
  OnEvent = Sample,
})
