---@type QuestieTraceCore
local Core = QuestieTraceCore

-- Copy into fresh tables using only reviewed keys. AceDB contains character
-- names as keys, and even an ordinary setting may hold a custom media name.
local function Readable(value)
  return not (issecretvalue and issecretvalue(value))
end

local function Accessible(value)
  return Readable(value) and type(value) == "table" and (not canaccesstable or canaccesstable(value))
end

local function Boolean(value)
  if type(value) == "boolean" then return value end
end

local function Number(value)
  if type(value) == "number" and value > -math.huge and value < math.huge then return value end
end

local function Choice(...)
  local options = {}
  for _, name in ipairs({ ... }) do options[name] = name end
  return function(value)
    if type(value) == "string" then return options[value] end
  end
end

local function Object(fields)
  return function(source)
    if not Accessible(source) then return end
    local result = {}
    for key, copy in pairs(fields) do
      local value = rawget(source, key)
      if Readable(value) and value ~= nil then result[key] = copy(value) end
    end
    return result
  end
end

-- A partial anchor or RGBA array cannot be replayed with unpack.
local function Tuple(fields)
  local copy = Object(fields)
  return function(source)
    local result = copy(source)
    if not result then return end
    for i = 1, #fields do
      if result[i] == nil then return end
    end
    return result
  end
end

local function QuestID(value)
  if Number(value) and value > 0 and value <= 10000000 and value % 1 == 0 then return value end
end

local function ObjectiveKey(value)
  if type(value) ~= "string" then return end
  local id, index = value:match("^(%d+) (%d+)$")
  id, index = QuestID(tonumber(id)), tonumber(index)
  if id and index and index >= 1 and index <= 32 then return id .. " " .. index end
end

local function Flags(checkKey)
  return function(source)
    if not Accessible(source) then return end
    local result = {}
    for key, value in pairs(source) do
      if Readable(key) and Readable(value) and value == true then
        local id = checkKey(key)
        if id then result[id] = true end
      end
    end
    return result
  end
end

local QuestFlags = Flags(QuestID)
local Color = Tuple({ Number, Number, Number, Number })
local Anchor = Choice("TOPLEFT", "TOPRIGHT", "BOTTOMLEFT", "BOTTOMRIGHT")
local Shortcut = Choice("disabled", "left", "right", "shiftleft", "shiftright", "ctrlleft", "ctrlright", "altleft", "altright")
local Font = Choice("Friz Quadrata TT", "Arial Narrow", "Morpheus", "Skurri")
local IDs = Object({ tooltip = Boolean, journey = Boolean })
local Sound = Choice(
  "QuestDefault", "GameDefault", "Troll Male", "Troll Female", "Tauren Male", "Tauren Female", "Undead Male", "Undead Female",
  "Orc Male", "Orc Female", "Night Elf Male", "Night Elf Female", "Human Male", "Human Female", "Gnome Male", "Gnome Female",
  "Dwarf Male", "Dwarf Female", "Zug Zug", "Draenei Male", "Draenei Female", "Blood Elf Male", "Blood Elf Female", "Goblin Male",
  "Goblin Female", "Worgen Male", "Worgen Female", "Gilnean Male", "Gilnean Female", "Pandaren Male", "Pandaren Female",
  "ObjectiveDefault", "Map Ping", "Window Close", "Window Open", "Boat Docked", "Bell Toll Alliance", "Bell Toll Horde",
  "Explosion", "Shing!", "Wham!", "Simon Chime", "War Drums", "Humm", "Short Circuit", "ObjectiveProgress"
)

-- Keep built-in icon overrides. Never accept arbitrary directories or files.
local iconRoot = "Interface\\Addons\\Questie\\Icons\\"
local IconFile = Choice(
  "slay.blp", "loot.blp", "event.blp", "object.blp", "chatbubblegossipicon.blp", "available.blp", "available_gray.blp",
  "complete.blp", "incomplete.blp", "interact.blp", "mount_up.blp", "glow.blp", "repeatable.blp", "repeatable_complete.blp",
  "eventquest.blp", "eventquest_complete.blp", "pvpquest.blp", "pvpquest_complete.blp", "node.tga", "fav.tga", "hand.blp",
  "icon_alliance.tga", "icon_horde.tga", "loot_mono.tga", "node_cut.tga", "object_mono.tga", "route.tga", "slay_mono.tga",
  "sod_rune.tga", "startend.tga", "startendstart.tga", "tracker_clean.tga", "tracker_close.tga", "tracker_database.tga",
  "tracker_giver.tga", "tracker_quests.tga", "tracker_search.tga", "tracker_settings.tga", "node_fish.blp", "node_herb.blp",
  "node_ore.blp", "chest.blp", "petbattle.png"
)
local BlizzardIcon = Choice("Interface\\WorldMap\\WorldMapPartyIcon", "Interface\\RaidFrame\\ReadyCheck-Ready", "Interface\\RaidFrame\\ReadyCheck-NotReady")
local function Icon(value)
  if type(value) ~= "string" then return end
  if value:sub(1, #iconRoot) ~= iconRoot then return BlizzardIcon(value) end
  local file = IconFile(value:sub(#iconRoot + 1))
  if file then return iconRoot .. file end
end

-- QuestieOptionsDefaults 12.21.0 plus saved layout and tracking choices.
-- Tests/check-questie-settings.lua checks the exclusions against a Questie checkout.
local Profile = Object({
  objectiveFilterDistance = Number,
  partyObjectiveFilterDistance = Number,
  partyIconLimit = Number,
  spawnFilterDistance = Number,
  availableIconLimit = Number,
  enableIconLimit = Boolean,
  iconLimit = Number,
  availableScale = Number,
  eventScale = Number,
  lootScale = Number,
  iconFadeLevel = Number,
  waypointMapEnabled = Boolean,
  waypointMinimapEnabled = Boolean,
  waypointWidth = Number,
  waypointOpacity = Number,
  waypointColor = Color,
  waypointHostileColor = Color,
  waypointHighlight = Boolean,
  waypointHighlightColor = Color,
  waypointSmoothing = Number,
  waypointDebugHover = Boolean,
  trackerLocked = Boolean,
  monsterScale = Number,
  objectScale = Number,
  globalScale = Number,
  globalMiniMapScale = Number,
  globalTownsfolkScale = Number,
  globalMiniMapTownsfolkScale = Number,
  fadeLevel = Number,
  fadeOverPlayer = Boolean,
  floatIconsOnMinimapEdge = Boolean,
  fadeOverPlayerLevel = Number,
  fadeOverPlayerDistance = Number,
  nameplateX = Number,
  nameplateY = Number,
  nameplateScale = Number,
  nameplateEnabled = Boolean,
  minimapCoordinatesEnabled = Boolean,
  mapCoordinatesEnabled = Boolean,
  mapCoordinatePrecision = Number,
  dbmHUDEnable = Boolean,
  dbmHUDShowAlert = Boolean,
  DBMHUDRefresh = Number,
  DBMHUDZoom = Number,
  dbmHUDRadius = Number,
  dbmHUDShowQuest = Boolean,
  dbmHUDShowSlay = Boolean,
  dbmHUDShowLoot = Boolean,
  dbmHUDShowInteract = Boolean,
  mapShowHideEnabled = Boolean,
  nameplateTargetFrameEnabled = Boolean,
  nameplateTargetFrameX = Number,
  nameplateTargetFrameY = Number,
  nameplateTargetFrameScale = Number,
  alwaysGlowMap = Boolean,
  alwaysGlowMinimap = Boolean,
  questObjectiveColors = Boolean,
  questMinimapObjectiveColors = Boolean,
  enableObjectives = Boolean,
  enableTurnins = Boolean,
  enableAvailable = Boolean,
  showAvailableQuests = Boolean,
  enableAvailableItems = Boolean,
  enableTooltips = Boolean,
  enableTooltipsBreadcrumbQuests = Boolean,
  enableTooltipsQuestLevel = Boolean,
  showQuestIDs = Object({ tooltip = Boolean, journey = Boolean, tracker = Boolean }),
  showNPCIDs = IDs,
  showObjectIDs = IDs,
  showItemIDs = IDs,
  showSpellIDs = Object({ tooltip = Boolean }),
  showQuestXpAtMaxLevel = Boolean,
  enableTooltipsNextInChain = Boolean,
  enableTooltipsNextInChainOnActiveQuests = Boolean,
  enableTooltipDroprates = Boolean,
  enableMapIcons = Boolean,
  enableMiniMapIcons = Boolean,
  questieShutUp = Boolean,
  bugWorkarounds = Boolean,
  hideIconsOnContinents = Boolean,
  autoTrackQuests = Boolean,
  trackerShowCompleteQuests = Boolean,
  trackerShowQuestLevel = Boolean,
  trackerShowOnlyCurrentZoneQuests = Boolean,
  collapseCompletedQuests = Boolean,
  trackerShowQuestFocusButtons = Boolean,
  trackerShowPlayButtons = Boolean,
  hideCompletedQuestObjectives = Boolean,
  hideBlizzardCompletionText = Boolean,
  hideCompletedAchieveObjectives = Boolean,
  trackerHeaderEnabled = Boolean,
  moveHeaderToBottom = Boolean,
  stickyDurabilityFrame = Boolean,
  minimizeTrackerInCombat = Boolean,
  minimizeTrackerInInstances = Boolean,
  hideTrackerInCombat = Boolean,
  hideTrackerInInstances = Boolean,
  hideTrackerInPetBattles = Boolean,
  trackerFadeMinMaxButtons = Boolean,
  trackerFadeQuestItemButtons = Boolean,
  trackerFadeQuestFocusButtons = Boolean,
  trackerFollowSuperTracking = Boolean,
  trackerDisableHoverFade = Boolean,
  trackerBackdropEnabled = Boolean,
  currentBackdropEnabled = Boolean,
  trackerBorderEnabled = Boolean,
  currentBorderEnabled = Boolean,
  trackerBackdropFader = Boolean,
  currentBackdropFader = Boolean,
  trackerFadeTracker = Boolean,
  sizerHidden = Boolean,
  listAchievementsFirst = Boolean,
  stickyVoiceOverFrame = Boolean,
  alwaysShowTracker = Boolean,
  trackerColorObjectives = Choice("white", "whiteToGreen", "whiteAndGreen", "redToGreen", "minimal"),
  trackerZoneSort = Choice("none", "alphabetical", "level", "proximity"),
  trackerZoneSortReversed = Boolean,
  trackerQuestSort = Choice("level", "complete", "latest", "proximity"),
  trackerQuestSortReversed = Boolean,
  trackerbindSetTomTom = Shortcut,
  trackerbindOpenQuestLog = Shortcut,
  trackerbindUntrack = Shortcut,
  trackerbindShareQuest = Shortcut,
  trackerSetpoint = Anchor,
  trackerFontSizeHeader = Number,
  trackerFontHeader = Font,
  trackerFontSizeZone = Number,
  trackerFontZone = Font,
  trackerFontSizeQuest = Number,
  trackerFontQuest = Font,
  trackerFontSizeObjective = Number,
  trackerFontObjective = Font,
  trackerQuestPadding = Number,
  trackerFontOutline = Choice("", "OUTLINE", "OUTLINE, SLUG", "THICKOUTLINE, SLUG"),
  trackerBackdropColor = Object({ r = Number, g = Number, b = Number, a = Number }),
  trackerHeightRatio = Number,
  trackerWidthRatio = Number,
  lowLevelStyle = Number,
  manualLevelOffset = Number,
  minLevelFilter = Number,
  maxLevelFilter = Number,
  enabled = Boolean,
  autocomplete = Boolean,
  autoModifier = Choice("ctrl", "alt", "shift", "disabled"),
  autoAccept = Object({
    enabled = Boolean, trivial = Boolean, repeatable = Boolean, pvp = Boolean, dungeon = Boolean,
    rejectSharedInBattleground = Boolean, abandonBreadcrumbFollowup = Boolean,
  }),
  questAnnounceChannel = Choice("disabled", "party", "raid", "both"),
  questAnnounceItems = Boolean,
  questAnnounceAccepted = Boolean,
  questAnnounceAbandoned = Boolean,
  questAnnounceObjectives = Boolean,
  questAnnounceCompleted = Boolean,
  questAnnounceIncompleteBreadcrumb = Boolean,
  questAnnounceLocally = Boolean,
  showPartyQuestObjectives = Boolean,
  hideUnexploredMapIcons = Boolean,
  hideUntrackedQuestsMapIcons = Boolean,
  hideUnfocusedQuestObjectiveIcons = Boolean,
  showUntrackedTurnInIcons = Boolean,
  showRepeatableQuests = Boolean,
  showEventQuests = Boolean,
  showDungeonQuests = Boolean,
  showRaidQuests = Boolean,
  showPvPQuests = Boolean,
  showAQWarEffortQuests = Boolean,
  showSoDRunes = Boolean,
  showRunesOfPhase = Object({ phase1 = Boolean, phase2 = Boolean, phase3 = Boolean, phase4 = Boolean }),
  showQuestsInNpcTooltip = Boolean,
  trackerEnabled = Boolean,
  ldbDisplayText = Choice("Questie"),
  enableQuestFrameIcons = Boolean,
  loadCustomSounds = Boolean,
  soundDelay = Number,
  soundOnQuestComplete = Boolean,
  questCompleteSoundChoiceName = Sound,
  soundOnObjectiveComplete = Boolean,
  objectiveCompleteSoundChoiceName = Sound,
  soundOnObjectiveProgress = Boolean,
  objectiveProgressSoundChoiceName = Sound,
  soundOnQuestItemLooted = Boolean,
  questItemLootedSoundChoiceName = Sound,
  soundChannel = Choice("Master", "Music", "SFX", "Ambience", "Dialog"),
  iconTheme = Choice("questie", "pfquest", "blizzard", "custom"),
  minimap = Object({ hide = Boolean, showInCompartment = Boolean, minimapPos = Number, lock = Boolean }),
  TrackerWidth = Number,
  TrackerHeight = Number,
  townsfolkKnownProfessions = Boolean,
  townsfolkConfig = Object({
    ["Repair"] = Boolean,
    ["Innkeeper"] = Boolean,
    ["Class Trainer"] = Boolean,
    ["Banker"] = Boolean,
    ["Spirit Healer"] = Boolean,
    ["Flight Master"] = Boolean,
    ["Battlemaster"] = Boolean,
    ["Weapon Master"] = Boolean,
    ["Mailbox"] = Boolean,
    ["Auctioneer"] = Boolean,
    ["Meeting Stones"] = Boolean,
    ["Reagents"] = Boolean,
    ["Poisons"] = Boolean,
    ["Transmogrifier"] = Boolean,
    ["Arcane Reforger"] = Boolean,
    ["Barber"] = Boolean,
  }),
  hideStartupWarnings = Boolean,
  debugEnabled = Boolean,
  debugLevel = Number,
  isIsleOfQuelDanasPhaseReminderDisabled = Boolean,
  -- Older profiles used separate tooltip toggles and a single sort option.
  enableTooltipsItemID = Boolean,
  enableTooltipsNPCID = Boolean,
  enableTooltipsObjectID = Boolean,
  enableTooltipsSpellID = Boolean,
  enableTooltipsQuestID = Boolean,
  debugEnabledPrint = Boolean,
  isleOfQuelDanasPhase = Number,
  trackerSortObjectives = Choice(
    "byZone", "byZonePlayerProximity", "byZonePlayerProximityReversed", "byLevel", "byLevelReversed", "byComplete",
    "byCompleteReversed", "byLatest", "byLatestReversed", "byProximity", "byProximityReversed"
  ),

  -- Options with no default in the profile.
  manualScale = Number,
  onlyPartyShared = Boolean,
  autoaccept_npc_normal = Boolean,
  autoaccept_npc_event = Boolean,
  autoaccept_player_normal = Boolean,
  autoaccept_player_repeatable = Boolean,
  autoaccept_player_dungeon = Boolean,
  autoaccept_player_pvp = Boolean,
  autoaccept_player_trivial = Boolean,
  autoaccept_player_event = Boolean,
  autoreject_nonfriend = Boolean,
  ICON_SLAY = Icon, ICON_LOOT = Icon, ICON_EVENT = Icon, ICON_OBJECT = Icon, ICON_TALK = Icon, ICON_INTERACT = Icon,
  ICON_AVAILABLE = Icon, ICON_AVAILABLE_GRAY = Icon, ICON_COMPLETE = Icon, ICON_INCOMPLETE = Icon, ICON_GLOW = Icon,
  ICON_REPEATABLE = Icon, ICON_REPEATABLE_COMPLETE = Icon, ICON_EVENTQUEST = Icon, ICON_EVENTQUEST_COMPLETE = Icon,
  ICON_PVPQUEST = Icon, ICON_PVPQUEST_COMPLETE = Icon, ICON_TYPE_PET_BATTLE = Icon,
  TrackerLocation = Tuple({ Anchor, Choice("UIParent"), Choice("CENTER", "TOPLEFT", "TOPRIGHT", "BOTTOMLEFT", "BOTTOMRIGHT"), Number, Number }),
})

local Character = Object({
  isTrackerExpanded = Boolean,
  TrackerFocus = QuestID,
  TrackedQuests = QuestFlags,
  AutoUntrackedQuests = QuestFlags,
  hidden = QuestFlags,
  TrackerHiddenQuests = QuestFlags,
  TrackerHiddenObjectives = Flags(ObjectiveKey),
  collapsedQuests = QuestFlags,
})

local Global = Object({
  questieLocale = Choice("enUS", "enGB", "deDE", "esES", "esMX", "frFR", "itIT", "koKR", "ptBR", "ruRU", "zhCN", "zhTW"),
  questieLocaleDiff = Boolean,
  isleOfQuelDanasPhase = Number,
  journeyKeybindDefaultApplied = Boolean,
  tutorialObjectiveTypeChosen = Boolean,
})

local function Version()
  local metadata = C_AddOns and C_AddOns.GetAddOnMetadata or GetAddOnMetadata
  if type(metadata) ~= "function" then return end
  local ok, version = pcall(metadata, "Questie", "Version")
  if ok and Readable(version) and type(version) == "string" and version:match("^v?%d+%.%d+%.%d+$") then return version end
end

local function Snapshot(final)
  local isLoaded = C_AddOns and C_AddOns.IsAddOnLoaded or IsAddOnLoaded
  if type(isLoaded) ~= "function" then return end
  -- The modern API also returns true in the first position while loading.
  local present, loaded = isLoaded("Questie")
  if not present or loaded == false then return end
  local questie = _G.Questie
  local db = Accessible(questie) and rawget(questie, "db")
  if not Accessible(db) then return nil, true end

  -- Avoid AceDB's lazy __index, which can create sections and fire callbacks.
  if not final and rawget(db, "keys") and (not rawget(db, "char") or not rawget(db, "global")) then
    return nil, true
  end
  local profile = Profile(rawget(db, "profile"))
  if not profile or not next(profile) then return nil, true end
  return {
    version = Version(),
    profile = profile,
    char = Character(rawget(db, "char")),
    global = Global(rawget(db, "global")),
  }
end

local loader = CreateFrame("Frame")
---@type CaptureState?
local pending
local delays = { 0.1, 0.5, 1, 3 }
local attempt, scheduled

local function Sample()
  if not pending or not pending.active then return end
  local delay = delays[attempt]
  local ok, snapshot, retry = pcall(Snapshot, not delay)
  if not ok then return end
  if not snapshot then
    if retry and delay and not scheduled then
      local token = pending.token
      scheduled = true
      C_Timer.After(delay, function()
        if not pending or pending.token ~= token then return end
        scheduled, attempt = false, attempt + 1
        Sample()
      end)
    end
    return
  end
  Core.RecordChange(pending, "QuestieSettings", snapshot)
  pending = nil
  loader:UnregisterEvent("ADDON_LOADED")
end

-- The optional addon may finish its own ADDON_LOADED handler after ours.
loader:SetScript("OnEvent", function(_, _, addon)
  if addon ~= "Questie" or not pending then return end
  local token = pending.token
  C_Timer.After(0, function()
    if pending and pending.token == token then Sample() end
  end)
end)

Core.RegisterTracker({
  events = { "PLAYER_ENTERING_WORLD" },
  Init = function(capture)
    pending, attempt, scheduled = capture, 1, false
    loader:RegisterEvent("ADDON_LOADED")
    Sample()
  end,
  OnEvent = Sample,
  OnCaptureStopped = function()
    pending = nil
    loader:UnregisterEvent("ADDON_LOADED")
  end,
})
