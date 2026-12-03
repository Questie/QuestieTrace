---@type QuestieTraceCore
local Core = QuestieTraceCore
---@type fun(num: number?, decimals: number?): number?
local Round = Core.Round
---@type fun(...): PackedArgs
local PackArgs = Core.PackArgs
---@type fun(t1: any, t2: any, ignore_mt: boolean?, visited: table?): boolean
local DeepCompare = Core.DeepCompare

local C_After = C_Timer.After

---------------------------------------------------------------------------
-- WoW API return schemas (for trace analyzer display labels)
---------------------------------------------------------------------------
-- GetZoneText()    -> string text
-- GetSubZoneText() -> string text
-- GetRealZoneText() -> string text
--
-- C_Map.GetBestMapForUnit(unit)              -> number? uiMapID
-- C_Map.GetPlayerMapPosition(uiMapID, unit)  -> vector2? position  -- stored as {x, y},
--                                                thinned (see "Position thinning")
--
-- IsInInstance()    -> boolean inInstance,
--                      string  instanceType  -- "none"|"party"|"raid"|"pvp"|"arena"
--
-- GetInstanceInfo() -> string  name,
--                      string  instanceType,
--                      number  difficultyID,
--                      string  difficultyName,
--                      number  maxPlayers,
--                      number  dynamicDifficulty,
--                      boolean isDynamic,
--                      number  instanceID,
--                      number  instanceGroupSize,
--                      number  LfgDungeonID
--
-- IsIndoors()       -> boolean indoors  -- sampled with the position, so a step
--                                          into a building is caught even without
--                                          ZONE_CHANGED_INDOORS
--
-- IsPlayerMoving()  -> boolean moving   -- sampled with the position, so at once on
--                                          PLAYER_STARTED_MOVING/_STOPPED_MOVING. Tells
--                                          a straight run between two thinned position
--                                          samples from standing still
--
-- GetPlayerFacing() is not recorded: it is restricted in instances and would
-- add about as many entries as the position stream itself. Replay derives the
-- heading from consecutive C_Map.GetPlayerMapPosition samples.
--
-- C_MapExplorationInfo.GetExploredMapTextures(uiMapID) -> UiMapExplorationInfo[]?
--   Keyed by the player's best map ID. Sampled when that map changes and on
--   MAP_EXPLORATION_UPDATED, never on timer ticks alone. Maps without
--   exploration overlays (cities, instances) return nothing, stored as nil.
---------------------------------------------------------------------------

---@type number
local POSITION_DECIMALS = 4
---@type number
local TIMER_INTERVAL = 0.20
---@type number How far, per axis and in 0..1 map units, a dropped position sample may be from the line its kept
--- neighbours draw: one step of the recorded precision, plus room for floating-point error in the speeds.
local LINE_TOLERANCE = 10 ^ -POSITION_DECIMALS + 1e-9

-- Stream references (set during Init)
---@type FunctionStreamEntry[], FunctionStreamEntry[], FunctionStreamEntry[]
local streamZone, streamSubZone, streamRealZone
---@type FunctionStreamEntry[], FunctionStreamEntry[]
local streamMapID, streamPosition
---@type FunctionStreamEntry[], FunctionStreamEntry[], FunctionStreamEntry[]
local streamInstance, streamInstanceInfo, streamIndoors
---@type table<number, FunctionStreamEntry[]>? Nil when the client lacks C_MapExplorationInfo.
local exploredMapStreams
---@type FunctionStreamEntry[]? Nil when the client lacks IsPlayerMoving.
local streamMoving

--- Sample the explored overlays of one map, change-only per map ID.
---@param t number
---@param tp number
---@param mapID number
local function SampleExploredMap(t, tp, mapID)
  if not exploredMapStreams then return end

  local ok, textures = pcall(C_MapExplorationInfo.GetExploredMapTextures, mapID)
  if not ok then return end

  local stream = exploredMapStreams[mapID]
  if not stream then
    stream = {}
    exploredMapStreams[mapID] = stream
  end
  local previous = stream[#stream]
  if not previous or not DeepCompare(textures, previous.v) then
    stream[#stream + 1] = { t = t, tp = tp, v = textures }
    Core.lastRecordAt = t
  end
end

---------------------------------------------------------------------------
-- Position thinning
--
-- Most position samples lie on straight runs at constant speed. The stream keeps only those consumers need:
-- - corners, where the direction or the speed changes, so the heading and the speed between two kept samples are,
--   within LINE_TOLERANCE, those of every sample dropped between them;
-- - the sample in effect whenever anything else is recorded, because consumers read the position at or before the
--   `t` of other entries (Core.lastRecordAt);
-- - every sample taken while IsPlayerMoving is false. Momentum after a stop (a jump, a fall, a knockback) still moves
--   the player, and consumers read a gap while not moving as standing still, so none of it may be dropped.
-- Each dropped sample lies within LINE_TOLERANCE, per axis, of the line between its kept neighbours at its time.
--
-- The newest sample is always the last entry, so stopping, saving or exporting a capture never loses it. While that
-- entry is provisional, a next sample on the same line overwrites it instead of being appended: a straight run
-- allocates no table per tick.
---------------------------------------------------------------------------

---@type boolean Whether the next sample on its line may overwrite the last position entry.
local lastIsProvisional = false
---@type number? The map of the last position entry. Coordinates on two maps never share a line.
local lastMapID
---@type number, number, number The kept entry before the provisional one, where its line starts.
local lineStartT, lineStartX, lineStartY = 0, 0, 0
---@type number, number Speeds along x, in map units per second from the line's start, whose line passes within
--- LINE_TOLERANCE of every sample since the start.
local minSpeedX, maxSpeedX = 0, 0
---@type number, number The same along y.
local minSpeedY, maxSpeedY = 0, 0

--- Narrow the speed ranges to the lines that also pass within LINE_TOLERANCE of (x, y), dt after the line's start.
---@param dt number Seconds since the line's start, above 0.
---@param x number
---@param y number
local function NarrowSpeeds(dt, x, y)
  local low, high = (x - LINE_TOLERANCE - lineStartX) / dt, (x + LINE_TOLERANCE - lineStartX) / dt
  if low > minSpeedX then minSpeedX = low end
  if high < maxSpeedX then maxSpeedX = high end
  low, high = (y - LINE_TOLERANCE - lineStartY) / dt, (y + LINE_TOLERANCE - lineStartY) / dt
  if low > minSpeedY then minSpeedY = low end
  if high < maxSpeedY then maxSpeedY = high end
end

--- Record a position sample that differs from the last entry.
---@param t number
---@param tp number
---@param mapID number The map the coordinates are on
---@param x number
---@param y number
---@param moving boolean IsPlayerMoving when the sample was taken; true on a client without it, where thinning cannot
--- depend on it.
local function RecordPosition(t, tp, mapID, x, y, moving)
  local last = streamPosition[#streamPosition]
  if lastIsProvisional then
    -- Anything recorded at or after the provisional entry's time reads it as the position then.
    if Core.lastRecordAt < last.t and mapID == lastMapID then
      local dt = t - lineStartT
      local speedX, speedY = (x - lineStartX) / dt, (y - lineStartY) / dt
      if speedX >= minSpeedX and speedX <= maxSpeedX and speedY >= minSpeedY and speedY <= maxSpeedY then
        -- The line from the start through this sample passes every sample since the start: it replaces the last.
        NarrowSpeeds(dt, x, y)
        local position = last.v
        last.t, last.tp, position.x, position.y = t, tp, x, y
        return
      end
    end
    -- A corner, or the position of another record: it stays.
    lastIsProvisional = false
  end

  streamPosition[#streamPosition + 1] = { t = t, tp = tp, v = { x = x, y = y } }

  -- The new entry is provisional on the line from the entry before it, unless the player is not moving, or that entry
  -- has no position, is on another map or is from the same frame, which leaves no time to take a speed over. A sample
  -- taken while not moving is therefore never replaced; the first one may replace the run's last sample, as any
  -- sample on its line does, and the stop recorded in the same frame then keeps it.
  local start = last and last.v
  if moving and start and t > last.t and mapID == lastMapID then
    lastIsProvisional = true
    lineStartT, lineStartX, lineStartY = last.t, start.x, start.y
    minSpeedX, maxSpeedX, minSpeedY, maxSpeedY = -math.huge, math.huge, -math.huge, math.huge
    NarrowSpeeds(t - lineStartT, x, y)
  end
  lastMapID = mapID
end

--- Sample all position-related data and append changed entries to streams.
---@param capture CaptureState
---@param refreshExploredMap boolean? Re-read the current map's explored overlays even if the map is unchanged.
local function SampleAll(capture, refreshExploredMap)
  ---@type number
  local t  = GetTime() - capture.startedAt
  ---@type number
  local tp = GetTimePreciseSec() - capture.startedAtPrecise

  -- Zone texts (parameterless)
  ---@type string
  local zone = GetZoneText()
  if not streamZone[#streamZone] or streamZone[#streamZone].v ~= zone then
    streamZone[#streamZone + 1] = { t = t, tp = tp, v = zone }
    Core.lastRecordAt = t
  end

  ---@type string
  local subZone = GetSubZoneText()
  if not streamSubZone[#streamSubZone] or streamSubZone[#streamSubZone].v ~= subZone then
    streamSubZone[#streamSubZone + 1] = { t = t, tp = tp, v = subZone }
    Core.lastRecordAt = t
  end

  ---@type string
  local realZone = GetRealZoneText()
  if not streamRealZone[#streamRealZone] or streamRealZone[#streamRealZone].v ~= realZone then
    streamRealZone[#streamRealZone + 1] = { t = t, tp = tp, v = realZone }
    Core.lastRecordAt = t
  end

  -- Map ID (parameterized by "player")
  ---@type number?
  local mapID = C_Map.GetBestMapForUnit("player")
  ---@type FunctionStreamEntry?
  local prevMap = streamMapID[#streamMapID]
  local mapChanged = not prevMap or prevMap.v ~= mapID
  if mapChanged then
    streamMapID[#streamMapID + 1] = { t = t, tp = tp, v = mapID }
    -- Like any record, this keeps the position in effect on the old map.
    Core.lastRecordAt = t
  end

  -- Explored overlays of the player's map: on arrival, and when exploration changes
  if mapID and (mapChanged or refreshExploredMap) then
    SampleExploredMap(t, tp, mapID)
  end

  -- Moving state, read once: it decides whether the position may be thinned, and is recorded below.
  ---@type boolean?
  local moving = nil
  if streamMoving then moving = IsPlayerMoving() end

  -- Position (parameterized by "player")
  ---@type number?, number?
  local x, y = nil, nil
  if mapID then
    local pos = C_Map.GetPlayerMapPosition(mapID, "player")
    if pos then
      x, y = pos:GetXY()
      x = Round(x, POSITION_DECIMALS)
      y = Round(y, POSITION_DECIMALS)
    end
  end

  ---@type FunctionStreamEntry?
  local prevPos = streamPosition[#streamPosition]
  ---@type {x: number, y: number}?
  local prevValue = prevPos and prevPos.v
  if mapID and x and y then
    if not prevValue or prevValue.x ~= x or prevValue.y ~= y then
      RecordPosition(t, tp, mapID, x, y, moving ~= false)
    end
  elseif not prevPos or prevValue then
    -- No position: this also keeps the last one, as its line ends here.
    streamPosition[#streamPosition + 1] = { t = t, tp = tp, v = nil }
    lastIsProvisional = false
    lastMapID = nil
  end

  -- Instance state (parameterless tuples)
  ---@type PackedArgs
  local instanceData = PackArgs(IsInInstance())
  if not streamInstance[#streamInstance] or not DeepCompare(streamInstance[#streamInstance].v, instanceData) then
    streamInstance[#streamInstance + 1] = { t = t, tp = tp, v = instanceData }
    Core.lastRecordAt = t
  end

  ---@type PackedArgs
  local instanceInfo = PackArgs(GetInstanceInfo())
  if not streamInstanceInfo[#streamInstanceInfo] or not DeepCompare(streamInstanceInfo[#streamInstanceInfo].v, instanceInfo) then
    streamInstanceInfo[#streamInstanceInfo + 1] = { t = t, tp = tp, v = instanceInfo }
    Core.lastRecordAt = t
  end

  -- Indoors (the minimap uses smaller radii indoors)
  ---@type boolean
  local indoors = IsIndoors()
  if not streamIndoors[#streamIndoors] or streamIndoors[#streamIndoors].v ~= indoors then
    streamIndoors[#streamIndoors + 1] = { t = t, tp = tp, v = indoors }
    Core.lastRecordAt = t
  end

  -- Moving: also a record, so a stop keeps the position in effect when it happened
  if streamMoving then
    if not streamMoving[#streamMoving] or streamMoving[#streamMoving].v ~= moving then
      streamMoving[#streamMoving + 1] = { t = t, tp = tp, v = moving }
      Core.lastRecordAt = t
    end
  end
end

--- Schedule a repeating timer to sample position data.
---@param capture CaptureState
local function ScheduleTimer(capture)
  ---@type number
  local token = capture.token
  C_After(TIMER_INTERVAL, function()
    if not capture.active or capture.token ~= token then return end
    SampleAll(capture)
    ScheduleTimer(capture)
  end)
end

---------------------------------------------------------------------------
-- Private movement event frame
-- PLAYER_STARTED_MOVING / PLAYER_STOPPED_MOVING are private sampling triggers.
-- They intentionally stay out of the main event stream to avoid trace noise,
-- while still sampling position and IsPlayerMoving immediately on movement
-- transitions.
---------------------------------------------------------------------------

---@type CaptureState?
local captureRef

---@type Frame
local movementFrame = CreateFrame("Frame")
movementFrame:RegisterEvent("PLAYER_STARTED_MOVING")
movementFrame:RegisterEvent("PLAYER_STOPPED_MOVING")
movementFrame:SetScript("OnEvent", function()
  if not captureRef or not captureRef.active then return end
  SampleAll(captureRef)
end)

Core.RegisterTracker({
  events = {
    "ZONE_CHANGED",
    "ZONE_CHANGED_NEW_AREA",
    "ZONE_CHANGED_INDOORS",
    "PLAYER_ENTERING_WORLD",
    "PLAYER_ALIVE",
    "MAP_EXPLORATION_UPDATED",
    "PLAYER_MAP_CHANGED",
    "AREA_POIS_UPDATED",
    "NEW_WMO_CHUNK",
    "SPELLS_CHANGED",
  },

  ---@param capture CaptureState
  Init = function(capture)
    captureRef = capture

    ---@type table<string, FunctionStreamEntry[]|table<string|number, FunctionStreamEntry[]>>
    local functions = capture.session.functions

    functions["GetZoneText"]    = {}
    functions["GetSubZoneText"] = {}
    functions["GetRealZoneText"] = {}
    functions["C_Map.GetBestMapForUnit"]    = { ["player"] = {} }
    functions["C_Map.GetPlayerMapPosition"] = { ["player"] = {} }
    functions["IsInInstance"]   = {}
    functions["GetInstanceInfo"] = {}
    functions["IsIndoors"]      = {}

    streamZone     = functions["GetZoneText"]
    streamSubZone  = functions["GetSubZoneText"]
    streamRealZone = functions["GetRealZoneText"]
    streamMapID    = functions["C_Map.GetBestMapForUnit"]["player"]
    streamPosition = functions["C_Map.GetPlayerMapPosition"]["player"]
    streamInstance     = functions["IsInInstance"]
    streamInstanceInfo = functions["GetInstanceInfo"]
    streamIndoors      = functions["IsIndoors"]

    exploredMapStreams = nil
    if type(C_MapExplorationInfo) == "table" and type(C_MapExplorationInfo.GetExploredMapTextures) == "function" then
      exploredMapStreams = {}
      functions["C_MapExplorationInfo.GetExploredMapTextures"] = exploredMapStreams
    end

    -- Classic Era and Forever both have it; a client without it records no stream.
    streamMoving = nil
    if type(IsPlayerMoving) == "function" then
      streamMoving = {}
      functions["IsPlayerMoving"] = streamMoving
    end

    -- Initial sample at t=0, kept: no line starts before it
    lastIsProvisional = false
    lastMapID = nil
    SampleAll(capture)

    -- Start repeating timer
    ScheduleTimer(capture)
  end,

  ---@param capture CaptureState
  ---@param event string
  OnEvent = function(capture, event)
    SampleAll(capture, event == "MAP_EXPLORATION_UPDATED")
  end,

  ---@param capture CaptureState
  OnCaptureStopped = function(capture)
    SampleAll(capture)
    captureRef = nil
  end,
})
