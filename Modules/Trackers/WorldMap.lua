---@type QuestieTraceCore
local Core = QuestieTraceCore
---@type CaptureState?
local capture
local hookedMap
local loader = CreateFrame("Frame")

local function Sample()
  if not capture or not capture.active then return end
  -- GetMapID() falls back to the player's map before a destination is set.
  local mapID = hookedMap and hookedMap.mapID
  local state = { visible = hookedMap and hookedMap:IsVisible() == true or false }
  if not (issecretvalue and issecretvalue(mapID)) and type(mapID) == "number" and mapID > 0 and mapID % 1 == 0 then
    state.mapID = mapID
  end
  Core.RecordChange(capture, "WorldMap", state)
end

local function Attach()
  if not WorldMapFrame then
    loader:RegisterEvent("ADDON_LOADED")
  elseif WorldMapFrame ~= hookedMap then
    loader:UnregisterEvent("ADDON_LOADED")
    hookedMap = WorldMapFrame
    hookedMap:HookScript("OnShow", Sample)
    hookedMap:HookScript("OnHide", Sample)
    hooksecurefunc(hookedMap, "OnMapChanged", Sample)
  end
  Sample()
end

-- Some clients load the map on demand. Never load it just to observe it.
loader:SetScript("OnEvent", function(_, _, addon)
  if addon == "Blizzard_WorldMap" then Attach() end
end)

Core.RegisterTracker({
  Init = function(current)
    capture = current
    Attach()
  end,
  OnCaptureStopped = function()
    capture = nil
    loader:UnregisterEvent("ADDON_LOADED")
  end,
})
