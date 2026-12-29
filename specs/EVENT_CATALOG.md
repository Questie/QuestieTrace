# Event Catalog (v9)

All events are recorded to `session.events` with full packed args, **except**
that every `CHAT_MSG_*` event is first passed through
`Core.SanitizeChatMsgArgs` (see the "Privacy" sections in AGENTS.md/CLAUDE.md
and the "Chat/system" section below) to strip player names and player GUIDs
before recording or dispatch. Events are also used to trigger tracker
sampling — each tracker registers which events it cares about via
`Core.RegisterTracker`.

---

## Events by tracker

### QuestLog tracker

Triggers quest log membership scan and per-quest function sampling.
Uses coalesced re-sampling (see Pattern 3 in TRACKER_SPEC.md).

- `QUEST_LOG_UPDATE`
- `QUEST_ACCEPTED`
- `QUEST_REMOVED`
- `QUEST_TURNED_IN`
- `QUEST_WATCH_UPDATE`
- `UNIT_QUEST_LOG_CHANGED`
- `QUEST_AUTOCOMPLETE`
- `QUEST_POI_UPDATE`
- `QUEST_ITEM_UPDATE`
- `QUEST_LOG_CRITERIA_UPDATE`
- `QUEST_DATA_LOAD_RESULT`
- `QUEST_WATCH_LIST_CHANGED`
- `QUESTLINE_UPDATE`
- `TASK_PROGRESS_UPDATE`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `SPELLS_CHANGED` *(login-time sampling)*

### CompletedQuests tracker

Triggers independent delta capture for `C_QuestLog.GetAllCompletedQuestIDs`
and the legacy `GetQuestsCompleted` global (whichever exist on the client --
never merged). Uses coalesced re-sampling (see Pattern 3 in TRACKER_SPEC.md).
An unchanged completed-quest count skips the full set comparison, except
while the follow-up chain started by `QUEST_TURNED_IN` or
`PLAYER_ENTERING_WORLD` is running; events during it restart the chain, and
full comparison ends with the restarted chain's last sample.

- `QUEST_LOG_UPDATE`
- `QUEST_REMOVED`
- `QUEST_TURNED_IN`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*

### QuestDialog tracker

Captures transient gossip, greeting, and current quest dialog APIs. Uses delayed
re-samples on open/update events to catch UI/server state settling. Close/finish
events cancel pending delayed reads and perform one observed API sample; raw
streams do not receive synthetic inactive values.

Privacy: free-text APIs that can embed the local player's own name (e.g.
`C_GossipInfo.GetText`'s "Greetings, <name>" pattern, `GetQuestText`,
`GetObjectiveText`, `GetProgressText`, `GetRewardText`, `GetGreetingText`) are
passed through `Core.SanitizeText` before being stored. Greeting titles
(`GetActiveTitle`, `GetAvailableTitle`) and the `questLineName`/`questName`
fields of `C_QuestLine.GetQuestLineInfo` are static game data and do not
contain player names, so they are stored raw.

- `QUEST_DETAIL`
- `QUEST_PROGRESS`
- `QUEST_COMPLETE`
- `QUEST_FINISHED`
- `QUEST_GREETING`
- `QUEST_ACCEPT_CONFIRM`
- `GOSSIP_SHOW`
- `GOSSIP_CLOSED`

### Loot tracker

Triggers loot function sampling on open and observed close-state sampling on close. `LOOT_CLOSED` probes known loot APIs and records only successful API returns.

Privacy: `GetLootSourceInfo` can return a player's GUID (e.g. a party member's
corpse/personal-loot roll). Any observed source tuple containing a GUID that
is a player's, or that does not classify as `"npc"`/`"object"`/`"item"` per
`Core.ParseGUIDKind`, is discarded entirely rather than stored. Names are read
with `UnitNameFromGUID` for `"object"` GUIDs only, and sanitized.

- `LOOT_READY`
- `LOOT_CLOSED`

### UnitLevel tracker

Triggers `UnitLevel("player")` and trivial quest range sampling.

- `PLAYER_LEVEL_UP`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `SPELLS_CHANGED` *(login-time sampling)*

### Position tracker

Triggers position function sampling (in addition to 0.2s timer), `IsIndoors`
included.
Also registers a private event frame for `PLAYER_STARTED_MOVING` and
`PLAYER_STOPPED_MOVING` so position is sampled immediately on movement
transitions. These movement events are intentionally not recorded in the main
event stream to avoid trace noise.

- `ZONE_CHANGED`
- `ZONE_CHANGED_NEW_AREA`
- `ZONE_CHANGED_INDOORS`
- `PLAYER_ENTERING_WORLD`
- `PLAYER_ALIVE`
- `MAP_EXPLORATION_UPDATED`
- `PLAYER_MAP_CHANGED`
- `AREA_POIS_UPDATED`
- `NEW_WMO_CHUNK`
- `SPELLS_CHANGED` *(login-time sampling)*

### Reputation tracker

Triggers faction detail sampling (`GetFactionInfoByID` or `C_Reputation.GetFactionDataByID`, whichever the client exposes) and faction discovery. On
`QUEST_TURNED_IN`, `CHAT_MSG_COMBAT_FACTION_CHANGE` and `UPDATE_FACTION`,
runs full collection, since any reputation change can reveal a new faction.
On the login-time sampling events, samples known factions only.

- `CHAT_MSG_COMBAT_FACTION_CHANGE`
- `UPDATE_FACTION`
- `QUEST_TURNED_IN`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `SPELLS_CHANGED` *(login-time sampling)*

### UnitInteraction tracker

Triggers observed `UnitGUID` and packed observed `UnitName` sampling for
`"target"`, `"npc"`, `"questnpc"`, and `"mouseover"` tokens. All eight streams
are sampled on every event without synthesizing `UnitName` from `UnitExists`.

Privacy: any of these tokens can resolve to another player character (e.g.
targeting a party member, or the trade partner on `npc`), not just an NPC.
`Core.ParseGUIDKind` classifies the observed `UnitGUID` before it is stored.
Players and their pets and minions are recorded as no unit, with an empty
name; for an unrecognized kind, neither the GUID nor the paired `UnitName`
observation is recorded. A `nil` GUID (no unit present) is still recorded,
since that reflects a state transition rather than PII.

An item that starts a quest is an `Item-` GUID on `"questnpc"`. Its item ID is
recorded as `C_Item.GetItemIDByGUID[itemGUID]` on clients that have that API
(Forever), where `QUEST_DETAIL` reports `questStartItemID` 0.

**From `player_state` (shared with other trackers):**
- `PLAYER_TARGET_CHANGED`
- `UPDATE_MOUSEOVER_UNIT`
- `LOOT_OPENED`

**From `quest_dialog` (shared with other trackers):**
- `QUEST_DETAIL`
- `QUEST_PROGRESS`
- `QUEST_COMPLETE`
- `QUEST_GREETING`
- `QUEST_FINISHED`
- `QUEST_ACCEPT_CONFIRM` *(without the name of the player who shares the quest)*
- `GOSSIP_SHOW`
- `GOSSIP_CLOSED`

**From `quest_state` (shared with other trackers):**
- `QUEST_ACCEPTED`
- `QUEST_TURNED_IN`

**From `npc_interaction` (new category):**
- `PLAYER_INTERACTION_MANAGER_FRAME_SHOW`, `PLAYER_INTERACTION_MANAGER_FRAME_HIDE`
  (schema 22+) -- the argument is an `Enum.PlayerInteractionType` number, e.g.
  1 trade, 3 gossip, 4 quest giver, 5 merchant, 14 tabard vendor, 17 mailbox,
  18 spirit healer, 20 innkeeper. They come in addition to a window's own
  events, and several types can follow each other with one NPC. Which types
  each client fires them for was not checked in a client.
- `MERCHANT_SHOW` *(also Merchant)*
- `MERCHANT_CLOSED` *(also Merchant)*
- `TRAINER_SHOW` *(also TrainerServices)*
- `TRAINER_CLOSED` *(also TrainerServices)*
- `MAIL_SHOW`
- `MAIL_CLOSED` *(never seen on any client; `PLAYER_INTERACTION_MANAGER_FRAME_HIDE(17)` tells instead)*
- `AUCTION_HOUSE_SHOW`
- `AUCTION_HOUSE_CLOSED`
- `BANKFRAME_OPENED`
- `BANKFRAME_CLOSED`
- `TAXIMAP_OPENED`
- `TAXIMAP_CLOSED`
- `GUILD_REGISTRAR_SHOW`
- `GUILD_REGISTRAR_CLOSED`
- `PET_STABLE_SHOW`
- `PET_STABLE_CLOSED`
- `BATTLEFIELDS_SHOW`
- `BATTLEFIELDS_CLOSED`
- `PETITION_SHOW`
- `PETITION_CLOSED`
- `GUILDBANKFRAME_OPENED`
- `GUILDBANKFRAME_CLOSED`

**Login-time sampling:**
- `PLAYER_ENTERING_WORLD`
- `SPELLS_CHANGED`

**From `group_world` (shared, nameplate token only):**
- `NAME_PLATE_UNIT_ADDED` -- samples `UnitGUID` for the event's `nameplateN`
  token only. Only creature and vehicle GUIDs are stored; any other unit
  (players, player pets and minions, game objects, restricted GUIDs) records nil.
  See TRACKER_SPEC section 14.

### UnitState tracker

Triggers raw `UnitLevel` (scalar number; `-1` = "??"), `UnitClassification`
(scalar string), `UnitReaction("player", token)` (scalar number 1..8), and
`UnitAffectingCombat` (scalar boolean; restricted answers skipped)
sampling for the `"target"` and `"mouseover"` tokens. Streams are keyed by
API name and literal token; `UnitReaction` is nested in native argument
order: `functions["UnitReaction"]["player"][token]`.

`CheckInteractDistance("target", 4)` (scalar boolean: within ~28 yards) is
sampled for the `"target"` token only, at
`functions["CheckInteractDistance"]["target"][4]`. It records nil while the
player is in combat or when the answer is unavailable.

Privacy: sampling is guarded with `UnitExists(token)`, `not UnitIsPlayer(token)`
and `not UnitPlayerControlled(token)` (restricted answers count as
player-controlled), so only NPCs are sampled, never players or their pets. No names,
GUIDs, or free text are recorded by this sampling. Its tooltip streams are
not event-driven, and the Tooltip tracker's are not either; see TRACKER_SPEC section 21.

- `PLAYER_TARGET_CHANGED`
- `UPDATE_MOUSEOVER_UNIT`

### ObjectCast tracker

Records the name of the world object a spell was cast on. Forever only.

Privacy: the event's `target` is a player's name for a heal or buff, so the event
is never recorded itself, and the target only when the spell is in
`Core.OBJECT_SPELLS`. That list is generated from the client's spell data
(`tools/generate-object-spells.py`): its spells target game objects, or objects and
items, and no unit other than the player. The name is sanitized, restricted (secret) values are skipped.

- `UNIT_SPELLCAST_SENT` *(private trigger, not recorded)*

### SoftInteract tracker

Records the GUID and name of the world object the client offers for interaction. Forever only.
It only gets events when the player has the interact key on (`softTargetInteract` 2 or 3).

Privacy: soft interact also targets NPCs and players, and the event's arguments are their GUIDs.
The event is never recorded itself. Only `GameObject-` GUIDs are kept (`Core.ParseGUIDKind`), the name is only read
while `UnitGUID("softinteract")` is that GUID, and it is sanitized. Restricted (secret) values are skipped.

- `PLAYER_SOFT_INTERACT_CHANGED` *(private trigger, not recorded)*

### GroupState tracker

Triggers `IsInGroup` and `GetNumGroupMembers` sampling.

- `GROUP_JOINED`
- `GROUP_LEFT`
- `GROUP_ROSTER_UPDATE`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `SPELLS_CHANGED` *(login-time sampling)*

### GhostState tracker

Triggers `UnitIsGhost("player")` sampling. `PLAYER_DEAD` and `PLAYER_UNGHOST`
are recorded since schema 22; like `PLAYER_ALIVE` they have no arguments.

- `PLAYER_DEAD`
- `PLAYER_ALIVE` -- fires when the player releases the spirit, and when a
  resurrection is accepted before that
- `PLAYER_UNGHOST`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*

### SkillLines tracker

Triggers skill window and profession-tab sampling.
Expands all skill headers before sampling so hidden child rows are visible
to `GetSkillLineInfo(index)` when that legacy global exists (no synthesized
fallback when it doesn't). On Forever the skills are read through
`C_SkillInfo` instead; headers that are collapsed are opened for the read and
collapsed again.

Opening and closing a header fires `SKILL_LINES_CHANGED` during the call. The
tracker does not sample for those, but they are in the event stream.

The events come in bursts and one sample reads every skill, so at most one
sample every 0.1 seconds is taken: the first event samples at once, later ones
together 0.1 seconds after that sample. A sample still waiting when the
capture stops is taken then.

- `SKILL_LINES_CHANGED`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `SPELLS_CHANGED` *(login-time sampling)*

### QuestPOI tracker

Triggers quest POI (map marker) sampling for the player's current map.
Captures regular quest POIs via `C_QuestLog.GetQuestsOnMap` when that API
exists on the client. Uses coalesced re-sampling (see Pattern 3 in TRACKER_SPEC.md).

- `QUEST_POI_UPDATE`
- `QUEST_LOG_UPDATE`
- `ZONE_CHANGED_NEW_AREA`
- `PLAYER_ENTERING_WORLD`

### SpellBook tracker

Triggers raw player-spellbook sampling and `PlayerKnownSpells` delta
updates. Enumerates spellbook slots starting at 1 until
`GetSpellBookItemName(slot, "spell")` returns nil, which includes
profession tabs in Classic Era. On Forever the slots are read through
`C_SpellBook.GetSpellBookItemType` instead.

- `SPELLS_CHANGED`
- `PLAYER_ENTERING_WORLD` *(login-time sampling)*

### ResetTime tracker

Captures low-frequency server/reset time and realm calendar time snapshots.

- `PLAYER_LOGIN`
- `PLAYER_ENTERING_WORLD`
- `PLAYER_LOGOUT`

### ItemCount tracker

Samples `C_Item.GetItemCount` for the event's item ID (after a capture-start
snapshot of every carried item).

- `ITEM_COUNT_CHANGED`
- `BAG_UPDATE_DELAYED` *(private trigger, not recorded)* -- schedules one
  rescan of carried items a second later; see TRACKER_SPEC section 15.

### Display tracker

Samples screen geometry, UI scale and the allowlisted UI CVars.

- `PLAYER_ENTERING_WORLD` *(login-time sampling)*
- `UI_SCALE_CHANGED`
- `DISPLAY_SIZE_CHANGED`
- `CVAR_UPDATE` *(private trigger, not recorded)* -- re-reads the allowlisted
  CVars. It fires for every CVar, some of which hold account or realm
  identifiers, so the event itself never reaches the event stream.

### PlayerProgress tracker

Samples `UnitXP("player")`, `UnitXPMax("player")`, `GetXPExhaustion()` and
`GetMoney()`.

- `PLAYER_ENTERING_WORLD`
- `PLAYER_XP_UPDATE`
- `PLAYER_LEVEL_UP`
- `UPDATE_EXHAUSTION`
- `PLAYER_MONEY`

### ItemInfo tracker

Post-hooks `C_Item.GetItemInfo`, the `GetItemInfo` global where it exists, and
`C_Item.RequestLoadItemDataByID` to see addons' item data requests; see
TRACKER_SPEC section 17.

- `GET_ITEM_INFO_RECEIVED` *(private trigger, not recorded)* -- re-reads
  `C_Item.IsItemDataCachedByID` for items that already have a stream. It fires
  for every item any addon or tooltip loads, so recording it would be unbounded.
- `ITEM_DATA_LOAD_RESULT` *(private trigger, not recorded)* -- the same, for
  loads requested through `C_Item.RequestLoadItemDataByID`, which do not fire
  `GET_ITEM_INFO_RECEIVED` (Forever 1.60.1).

### Merchant tracker

Samples the open merchant's slots; see TRACKER_SPEC section 19.

- `MERCHANT_SHOW`
- `MERCHANT_CLOSED`
- `MERCHANT_UPDATE`, `MERCHANT_FILTER_ITEM_UPDATE` *(private triggers, not
  recorded)* -- sample an open window again when item data arrives.
- `ITEM_DATA_LOAD_RESULT`, `GET_ITEM_INFO_RECEIVED` *(private triggers, not
  recorded)* -- the same, registered only while an item of the open window is
  missing, and only for that item.

### TrainerServices tracker

Samples the open trainer's services; see TRACKER_SPEC section 20.

- `TRAINER_SHOW`
- `TRAINER_CLOSED`
- `TRAINER_UPDATE`, `TRAINER_SERVICE_INFO_NAME_UPDATE` *(private triggers, not
  recorded)* -- sample an open window again when its list changes.

### FrameHeartbeat tracker

No events. An `OnUpdate` frame, shown only while capturing, writes
`session.frameUpdates`; see TRACKER_SPEC section 18.

### PlayerIdentity tracker

No events. Sampled once at capture start (`t=0`).

---

## Additional recorded event categories

### Initialization

Events related to addon loading, login, and logout. `ADDON_LOADED` is
registered, but never recorded: only the addon's own passes the filter, and it
fires before the capture starts at `PLAYER_LOGIN`.

- `PLAYER_LOGOUT` *(also ResetTime + auto-save handling)*
- `PLAYER_LEAVING_WORLD`
- `LOADING_SCREEN_ENABLED` -- Questie's quest log cache treats objective
  regressions after it as stale data, so replay needs both ends of a loading
  screen. The login loading screen starts before capture start, so only its end
  is recorded.
- `LOADING_SCREEN_DISABLED`

These events are captured in the event stream for replay/analysis. Some also
trigger lifecycle trackers such as ResetTime or auto-start/auto-save handling.

Note: `SPELLS_CHANGED` was previously in this section but is now routed
to trackers for login-time data sampling (see tracker sections above).

### Player state

- `PLAYER_LOGIN` *(also ResetTime + auto-start handling)*
- `PLAYER_XP_UPDATE`, `UPDATE_EXHAUSTION`, `PLAYER_MONEY` *(also PlayerProgress)*
- `DUEL_FINISHED` -- no arguments. `DUEL_REQUESTED` is not recorded: its
  argument is the challenger's name.
- `MODIFIER_STATE_CHANGED`
- `PLAYER_REGEN_DISABLED`
- `PLAYER_REGEN_ENABLED`
- `UPDATE_MOUSEOVER_UNIT` *(also UnitInteraction + UnitState)* -- only recorded and dispatched
  while the mouseover unit is a world NPC (`Core.IsNpcUnit`); hovering players, pets, player
  controlled units, objects or party frames is dropped by the event filter.
- `PLAYER_EQUIPMENT_CHANGED`
- `SKILL_LINES_CHANGED`
- `NEW_RECIPE_LEARNED`
- `UI_INFO_MESSAGE` *(names redacted)*
- `CURRENCY_DISPLAY_UPDATE`

### Map/zone (not used by position tracker)

- `WORLD_MAP_OPEN`
- `UPDATE_ALL_UI_WIDGETS`

### Chat/system

- `CHAT_MSG_SYSTEM`
- `CHAT_MSG_LOOT`
- `CHAT_MSG_MONEY`
- `CHAT_MSG_SKILL`
- `CHAT_MSG_TRADESKILLS`
- `CHAT_MSG_COMBAT_FACTION_CHANGE`
- `CHAT_MSG_COMBAT_XP_GAIN`

All of the above share the same argument shape (`text, playerName,
languageName, channelName, playerName2, specialFlags, zoneChannelID,
channelIndex, channelBaseName, languageID, lineID, guid, bnSenderID,
isMobile, isSubtitle, hideSenderInLetterbox, supressRaidIcons`) and are
routed through `Core.SanitizeChatMsgArgs` before being recorded or
dispatched: `playerName`/`playerName2` are stripped, any literal occurrence
of those names (or the local player, guild and party/raid roster) in `text` is
replaced with `<name>`, and `guid` is dropped if it identifies a player.

`CHAT_MSG_SYSTEM` additionally goes through an allowlist filter
(`Core.IsAllowedSystemMessage` in `Modules/Privacy.lua`) *before* any of the
above sanitization runs. This event type carries many unrelated message
kinds -- several of which embed a player or guild name with no reliable
structural way to separate the name from the rest of the sentence (guild
join/leave/invite/promote, online/offline notices, ...). Rather than trying
to detect and scrub every possible name-leaking shape, only messages
matching a reviewed allowlist of Blizzard's own global format strings (see
`Documentation/GlobalStrings.1.60.1.69913.csv`) are kept; anything else is
dropped and never recorded or dispatched to trackers.

### Group/world

- `GROUP_JOINED` *(without the party GUID)*
- `GROUP_LEFT` *(without the party GUID)*
- `GROUP_ROSTER_UPDATE`
- `NAME_PLATE_UNIT_ADDED` *(also UnitInteraction nameplate sampling)*
- `NAME_PLATE_UNIT_REMOVED`
- `ACHIEVEMENT_EARNED`
- `TRACKED_ACHIEVEMENT_LIST_CHANGED`
- `TRACKED_ACHIEVEMENT_UPDATE`
- `CRITERIA_UPDATE`

### Inventory

- `ITEM_PUSH`
- `ITEM_LOCK_CHANGED`
- `ITEM_COUNT_CHANGED` *(also ItemCount)*

### Display

- `UI_SCALE_CHANGED`
- `DISPLAY_SIZE_CHANGED`

---

## Notes

- All events are registered at addon load via `pcall`. Unsupported events
  are silently skipped at runtime.
- Event categories (quest_state, player_state, etc.) are organizational
  only — they are not persisted in SavedVariables.
- Some events are routed to trackers AND recorded in the event stream.
  For example, `QUEST_TURNED_IN` appears in both the event stream and
  triggers the QuestLog, CompletedQuests, Reputation, and UnitInteraction
  trackers. Quest dialog events now also route to QuestDialog and UnitInteraction.
  Private sampling triggers are registered on a tracker's own frame and are
  never recorded in the main event stream: Position's movement transitions
  (`PLAYER_STARTED_MOVING`, `PLAYER_STOPPED_MOVING`), ItemCount's
  `BAG_UPDATE_DELAYED`, Display's `CVAR_UPDATE`, ItemInfo's
  `GET_ITEM_INFO_RECEIVED` and `ITEM_DATA_LOAD_RESULT`, Merchant's
  `MERCHANT_UPDATE` and `MERCHANT_FILTER_ITEM_UPDATE`, plus, while an item of
  the open window is missing, the two item data events, and TrainerServices'
  `TRAINER_UPDATE` and `TRAINER_SERVICE_INFO_NAME_UPDATE`.
- `LOOT_OPENED` and `LOOT_READY` are different events. The Loot tracker
  uses `LOOT_READY` (fires when loot data is available), not `LOOT_OPENED`
  (fires when the loot UI opens, data may not be ready).
- `ADDON_LOADED` fires for every addon. An event filter in `OnEvent`
  skips it unless `addonName == "QuestieTrace"`. The addon's own load
  comes before capture start, so none appears in the event stream.
- `PLAYER_LOGIN` triggers auto-start (if consent is granted and no
  capture is active). Auto-start runs before `ProcessTrackedEvent` so
  `PLAYER_LOGIN` is recorded as the first event in the session.
- `PLAYER_LOGOUT` triggers auto-save (if a capture is active).
  `ProcessTrackedEvent` runs first so the event is recorded in the
  session before saving.
- `PLAYER_ENTERING_WORLD` and `SPELLS_CHANGED` are used for login-time
  data sampling. With auto-start capture on `PLAYER_LOGIN`, the tracker
  `Init` runs at t=0 but WoW API data may not be fully populated yet.
- `SKILL_LINES_CHANGED` is both recorded in the event stream and routed
  to the SkillLines tracker. Chat-based skill messages remain recorded
  as raw events only; they are not used as the primary source of truth.
  These events fire later in the login sequence (`PLAYER_ENTERING_WORLD`
  fires after `PLAYER_LOGIN`; `SPELLS_CHANGED` fires when the spellbook
  populates) and trigger re-samples that capture the "data settling"
  transitions as each API starts returning valid data.
