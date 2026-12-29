---@type QuestieTraceCore
local Core = QuestieTraceCore

---------------------------------------------------------------------------
-- Objects the player comes close to
---------------------------------------------------------------------------
-- The client picks the world object the player could interact with (the "softinteract" unit) and
-- sends PLAYER_SOFT_INTERACT_CHANGED with its GUID, which has the object's ID. That names objects
-- that are used with a click, without a loot window or a GUID in their tooltip, and does it with
-- their ID. It only runs when the player has "Enable Interact Key" on (CVar softTargetInteract,
-- recorded by the Display tracker): most players have it off.
--
-- SoftInteractObject (synthetic) -> { guid = string, name = string }: a GameObject GUID, and the
--   object's name, "" while the client has not given it. One entry per object the player comes
--   close to, not one per event: the client repeats the same target. The player's position is the
--   Position tracker's at the same time.
--
-- The first UnitName call for an object can answer nothing, as the client has not cached the name
-- yet. The call starts the lookup, so the name is asked for again, shortly after, until it is there.
-- It is put into the entry that already has the time and the GUID.
--
-- Privacy: soft interact also targets NPCs and players. Only GameObject GUIDs are kept, which
-- Core.ParseGUIDKind decides, and the name is only read while "softinteract" is that same GUID. The
-- event is not recorded itself, and the name goes through SanitizeText.
---------------------------------------------------------------------------

---Seconds after the previous try: the name is asked for until 3.5 seconds after the first sighting.
local NAME_RETRY_DELAYS = { 0.5, 1, 2 }

---@type CaptureState?
local captureRef
---@type FunctionStreamEntry[]?
local objectStream

---@param value any
---@return any value nil when it is restricted (secret) or not a string
local function ReadableString(value)
  if issecretvalue and issecretvalue(value) then return nil end
  return type(value) == "string" and value or nil
end

---@param guid string
---@return string? name nil when "softinteract" is another unit or has no name yet
local function ReadName(guid)
  if ReadableString(UnitGUID("softinteract")) ~= guid then return nil end
  local name = ReadableString(UnitName("softinteract"))
  if (not name) or name == "" then return nil end
  return Core.SanitizeText(name)
end

---Ask for the name of an entry again, until it has one or the delays are used up.
---@param capture CaptureState
---@param entry FunctionStreamEntry
---@param attempt number
local function RetryName(capture, entry, attempt)
  C_Timer.After(NAME_RETRY_DELAYS[attempt], function()
    if (captureRef ~= capture) or entry.v.name ~= "" then return end
    local name = ReadName(entry.v.guid)
    if name then
      entry.v.name = name
    elseif attempt < #NAME_RETRY_DELAYS then
      RetryName(capture, entry, attempt + 1)
    end
  end)
end

---@param newTarget any
local function RecordTarget(newTarget)
  local capture = captureRef
  if (not capture) or (not objectStream) then return end
  if Core.ParseGUIDKind(newTarget) ~= "object" then return end

  local last = objectStream[#objectStream]
  if last and last.v.guid == newTarget then
    -- The same object again: it may have its name by now.
    if last.v.name == "" then last.v.name = ReadName(newTarget) or "" end
    return
  end

  local entry = {
    t = GetTime() - capture.startedAt,
    tp = GetTimePreciseSec() - capture.startedAtPrecise,
    v = { guid = newTarget, name = ReadName(newTarget) or "" },
  }
  objectStream[#objectStream + 1] = entry
  if entry.v.name == "" then RetryName(capture, entry, 1) end
end

-- A private frame, as tracked events are recorded with their arguments.
---@type Frame
local softInteractFrame = CreateFrame("Frame")
softInteractFrame:SetScript("OnEvent", function(_, _, _, newTarget)
  RecordTarget(newTarget)
end)

Core.RegisterTracker({
  ---@param capture CaptureState
  Init = function(capture)
    objectStream = {}
    capture.session.functions["SoftInteractObject"] = objectStream
    captureRef = capture
    softInteractFrame:RegisterEvent("PLAYER_SOFT_INTERACT_CHANGED")
  end,

  OnCaptureStopped = function()
    captureRef, objectStream = nil, nil
    softInteractFrame:UnregisterEvent("PLAYER_SOFT_INTERACT_CHANGED")
  end,
})
