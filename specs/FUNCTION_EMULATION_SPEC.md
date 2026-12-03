# Function Emulation Spec (v9)

How to reconstruct WoW API function outputs at a target time `t` from QuestieTrace saved data.

The observed-only raw API guarantee applies to sessions with
`recordingContractVersion = 1`. Unmarked sessions, including older schema v9
captures, have legacy/unknown semantics and may contain synthetic resets. Treat
unsupported contract versions as unknown; do not infer a marker from values.
Lookup mechanics remain the same, but a last observation is not proof of the
API's value at a later time, especially after a failed probe.

## 1) Generic lookup

Stored function streams use the same lookup algorithm: find the stream for an API/function key, follow any parameter maps in native argument order, find the latest entry at or before the target time, and unpack packed tuple values when returning them.

```lua
-- Multi-argument APIs use nested parameterized tables in native argument order.
function getStream(session, name, ...)
  local fn = session.functions[name]
  if not fn then return nil end
  for i = 1, select("#", ...) do
    local param = select(i, ...)
    if param ~= nil then
      fn = fn[param]
      if not fn then return nil end
    end
  end
  return fn
end

function valueAt(stream, target_t)
  local result = nil
  for i = 1, #stream do
    if stream[i].t > target_t then break end
    result = stream[i].v
  end
  return result
end

function emulate(v)
  if type(v) == "table" and v.n then
    return unpack(v, 1, v.n)
  end
  return v
end
```

Direct stream lookup does not need per-function logic. WoW-signature emulation for APIs whose native parameters differ from the stored key, such as `GetQuestLogTitle(index)` or `GetFactionInfo(index)`, requires derived lookup logic.

## 2) Parameterless vs parameterized detection

In Lua-shaped data, a table whose first child has `t` is a leaf stream array; otherwise it is a parameter map. Nested streams apply this rule recursively.

```lua
local fn = session.functions[name]
local firstKey = next(fn)
if type(fn[firstKey]) == "table" and fn[firstKey].t then
  -- flat stream array
else
  -- argument-keyed map; index/recurse by params
end
```

The TypeScript analyzer normalizes Lua tables first. Leaf streams become arrays and parameter maps remain objects keyed by parameter. Numeric Lua keys are normalized to strings by the loader, so analyzer lookup stringifies parameters while walking nested maps.

## 3) Function-to-stream mapping

Every stored function maps directly to `session.functions[key]`, `session.functions[key][param]`, or `session.functions[key][arg1][arg2]...`.

| WoW API call | Stream lookup |
|---|---|
| `GetZoneText()` | `functions["GetZoneText"]` |
| `GetSubZoneText()` | `functions["GetSubZoneText"]` |
| `GetRealZoneText()` | `functions["GetRealZoneText"]` |
| `IsInInstance()` | `functions["IsInInstance"]` |
| `GetInstanceInfo()` | `functions["GetInstanceInfo"]` |
| `GetNumLootItems()` | `functions["GetNumLootItems"]` |
| `IsInGroup()` | `functions["IsInGroup"]` |
| `GetNumGroupMembers()` | `functions["GetNumGroupMembers"]` |
| `GetNumSkillLines()` | `functions["GetNumSkillLines"]` (only present when this legacy global exists; no synthesized fallback) |
| `GetSkillLineInfo(index)` (legacy) | `functions["GetSkillLineInfo"][index]` (only present when `GetNumSkillLines` exists) |
| `C_SkillInfo.GetSkillLineInfoByID(skillID)` (Forever) | `functions["C_SkillInfo.GetSkillLineInfoByID"][skillID]` (`rank`, `maxRank`, `modifier` and `tempPoints` only) |
| `GetProfessions()` | `functions["GetProfessions"]` |
| `GetProfessionInfo(index)` | `functions["GetProfessionInfo"][index]` |
| `C_QuestLog.GetMaxNumQuestsCanAccept()` | `functions["C_QuestLog.GetMaxNumQuestsCanAccept"]` |
| `GetServerTime()` | `functions["GetServerTime"]` snapshot; derive continuous time if needed |
| `GetQuestResetTime()` (legacy) | `functions["GetQuestResetTime"]` snapshot; only present when this global exists |
| `C_DateAndTime.GetSecondsUntilDailyReset()` | `functions["C_DateAndTime.GetSecondsUntilDailyReset"]` snapshot; only present when this API exists |
| `C_GossipInfo.GetAvailableQuests()` | `functions["C_GossipInfo.GetAvailableQuests"]` |
| `C_GossipInfo.GetActiveQuests()` | `functions["C_GossipInfo.GetActiveQuests"]` |
| `C_GossipInfo.GetNumAvailableQuests()` | `functions["C_GossipInfo.GetNumAvailableQuests"]` |
| `C_GossipInfo.GetNumActiveQuests()` | `functions["C_GossipInfo.GetNumActiveQuests"]` |
| `C_GossipInfo.GetText()` | `functions["C_GossipInfo.GetText"]` |
| `C_GossipInfo.GetOptions()` | `functions["C_GossipInfo.GetOptions"]` |
| `GetNumGossipAvailableQuests()` | `functions["GetNumGossipAvailableQuests"]` |
| `GetNumGossipActiveQuests()` | `functions["GetNumGossipActiveQuests"]` |
| `GetGossipAvailableQuests()` | `functions["GetGossipAvailableQuests"]` |
| `GetGossipActiveQuests()` | `functions["GetGossipActiveQuests"]` |
| `GetGreetingText()` | `functions["GetGreetingText"]` |
| `GetNumActiveQuests()` | `functions["GetNumActiveQuests"]` |
| `GetActiveTitle(index)` | `functions["GetActiveTitle"][index]` |
| `GetNumAvailableQuests()` | `functions["GetNumAvailableQuests"]` |
| `GetAvailableTitle(index)` | `functions["GetAvailableTitle"][index]` |
| `GetAvailableQuestInfo(index)` | `functions["GetAvailableQuestInfo"][index]` |
| `GetActiveQuestID(index)` | `functions["GetActiveQuestID"][index]` |
| `GetQuestID()` | `functions["GetQuestID"]` |
| `GetTitleText()` | `functions["GetTitleText"]` |
| `GetQuestText()` | `functions["GetQuestText"]` |
| `GetObjectiveText()` | `functions["GetObjectiveText"]` |
| `GetProgressText()` | `functions["GetProgressText"]` |
| `GetRewardText()` | `functions["GetRewardText"]` |
| `GetRewardXP()` | `functions["GetRewardXP"]` |
| `IsQuestCompletable()` | `functions["IsQuestCompletable"]` |
| `GetNumQuestChoices()` | `functions["GetNumQuestChoices"]` |
| `GetNumQuestRewards()` | `functions["GetNumQuestRewards"]` |
| `GetNumQuestItems()` | `functions["GetNumQuestItems"]` |
| `GetNumQuestCurrencies()` | `functions["GetNumQuestCurrencies"]` |
| `GetQuestItemInfo(type, index)` | `functions["GetQuestItemInfo"][type][index]` |
| `GetQuestItemLink(type, index)` | `functions["GetQuestItemLink"][type][index]` |
| `GetRewardMoney()` | `functions["GetRewardMoney"]` |
| `GetQuestMoneyToGet()` | `functions["GetQuestMoneyToGet"]` |
| `GetRewardTitle()` | `functions["GetRewardTitle"]` |
| `GetRewardSkillPoints()` | `functions["GetRewardSkillPoints"]` |
| `GetSuggestedGroupSize()` | `functions["GetSuggestedGroupSize"]` |
| `QuestGetAutoAccept()` | `functions["QuestGetAutoAccept"]` |
| `GetQuestBackgroundMaterial()` | `functions["GetQuestBackgroundMaterial"]` |
| `GetNumRewardCurrencies()` / `GetMaxRewardCurrencies()` | `functions["GetNumRewardCurrencies"]` / `functions["GetMaxRewardCurrencies"]` (clients that have them, e.g. Mists) |
| `GetQuestCurrencyInfo("reward", index)` | `functions["GetQuestCurrencyInfo"]["reward"][index]` (same) |
| `GetQuestCurrencyID("reward", index)` | `functions["GetQuestCurrencyID"]["reward"][index]` (same) |
| `C_QuestOffer.GetQuestRewardCurrencyInfo("reward", index)` | `functions["C_QuestOffer.GetQuestRewardCurrencyInfo"]["reward"][index]` (Forever; `currencyID`, `baseRewardAmount` and `totalRewardAmount` only) |
| `C_Item.GetItemCount(itemID)` | `functions["C_Item.GetItemCount"][itemID]`; answers calls without `includeBank` only (trailing nil arguments are skipped by `getStream`) |
| `C_Item.IsItemDataCachedByID(itemID)` | `functions["C_Item.IsItemDataCachedByID"][itemID]`; see the item data note below |
| `IsIndoors()` | `functions["IsIndoors"]` |
| `IsPlayerMoving()` | `functions["IsPlayerMoving"]` (schema 23+) |
| `UnitXP("player")` / `UnitXPMax("player")` | `functions["UnitXP"]["player"]` / `functions["UnitXPMax"]["player"]` |
| `GetXPExhaustion()` | `functions["GetXPExhaustion"]` |
| `GetMoney()` | `functions["GetMoney"]` |
| `UnitGUID("nameplateN")` | `functions["UnitGUID"]["nameplateN"]`; see the nameplate note below |
| `GetPhysicalScreenSize()` | `functions["GetPhysicalScreenSize"]` |
| `UIParent:GetScale()` | `functions["UIParent:GetScale"]` |
| `GetScreenWidth()` / `GetScreenHeight()` | `functions["GetScreenWidth"]` / `functions["GetScreenHeight"]` |
| `GetCVar(name)`, `GetCVarBool(name)`, `C_CVar.GetCVar(name)` | `functions["GetCVar"][name:lower()]` (allowlisted CVars only; `GetCVarBool` is `value ~= nil and value ~= "0"`) |
| `C_MapExplorationInfo.GetExploredMapTextures(mapID)` | `functions["C_MapExplorationInfo.GetExploredMapTextures"][mapID]` |
| `C_QuestLog.GetQuestTimers()` | `functions["C_QuestLog.GetQuestTimers"]` |
| `C_QuestLog.GetRequiredMoney(questId)` | `functions["C_QuestLog.GetRequiredMoney"][questId]` |
| `GetQuestLogCompletionText(questLogIndex)` for active quest `questId` | `functions["GetQuestLogCompletionText"][questId]` |
| `GetQuestLogSpecialItemInfo(questLogIndex)` for active quest `questId` | `functions["GetQuestLogSpecialItemInfo"][questId]` |
| `C_DateAndTime.GetCurrentCalendarTime()` | `functions["C_DateAndTime.GetCurrentCalendarTime"]` snapshot; derive the realm's UTC offset against the `GetServerTime` sample at the same `t` |
| `UnitLevel("player")` | `functions["UnitLevel"]["player"]` |
| `C_QuestLog.GetTrivialRange()` / `GetQuestGreenRange()` | `functions["C_QuestLog.GetTrivialRange"]` / `functions["GetQuestGreenRange"]`; a trace has the one its client has |
| `C_GameRules.IsHardcoreActive()`, `C_Seasons.HasActiveSeason()`, `C_Seasons.GetActiveSeason()` | `functions["C_GameRules.IsHardcoreActive"]` etc.; a client without `C_Seasons` has no `C_Seasons` streams |
| `UnitIsGhost("player")` | `functions["UnitIsGhost"]["player"]` |
| `UnitRace("player")` | `functions["UnitRace"]["player"]` |
| `UnitClass("player")` | `functions["UnitClass"]["player"]` |
| `UnitClassBase("player")` | `functions["UnitClassBase"]["player"]` |
| `UnitSex("player")` | `functions["UnitSex"]["player"]` |
| `UnitFactionGroup("player")` | `functions["UnitFactionGroup"]["player"]` |
| `C_Map.GetBestMapForUnit("player")` | `functions["C_Map.GetBestMapForUnit"]["player"]` |
| `C_Map.GetPlayerMapPosition(map, "player")` | `functions["C_Map.GetPlayerMapPosition"]["player"]` |
| `UnitGUID(token)` | `functions["UnitGUID"][token]` |
| `UnitName(token)` | `functions["UnitName"][token]` |
| `C_Item.GetItemIDByGUID(itemGUID)` | `functions["C_Item.GetItemIDByGUID"][itemGUID]` (only item GUIDs that were a unit, e.g. a quest's starting item) |
| `issecretvalue(UnitGUID(token))` | `functions["UnitGUIDIsSecret"][token]`; see the hidden unit note below |
| `IsQuestComplete(questId)` | `functions["IsQuestComplete"][questId]` |
| `HaveQuestData(questId)` | `functions["HaveQuestData"][questId]` |
| `C_QuestLog.IsOnQuest(questId)` | `functions["C_QuestLog.IsOnQuest"][questId]` |
| `C_QuestLog.IsQuestFlaggedCompleted(questId)` | `functions["C_QuestLog.IsQuestFlaggedCompleted"][questId]` |
| `C_QuestLog.GetQuestObjectives(questId)` | `functions["C_QuestLog.GetQuestObjectives"][questId]` |
| `C_QuestLog.GetInfo(questLogIndex)` for active quest `questId` | `functions["C_QuestLog.GetInfo"][questId]` |
| `C_QuestLog.GetQuestTagInfo(questId)` | `functions["C_QuestLog.GetQuestTagInfo"][questId]` |
| `C_QuestLog.IsComplete(questId)` | `functions["C_QuestLog.IsComplete"][questId]` |
| `C_QuestLog.IsFailed(questId)` | `functions["C_QuestLog.IsFailed"][questId]` |
| `C_QuestLog.GetLogIndexForQuestID(questId)` | `functions["C_QuestLog.GetLogIndexForQuestID"][questId]` |
| `GetQuestLogTitle(questLogIndex)` (legacy) for active quest `questId` | `functions["GetQuestLogTitle"][questId]` (raw 17-value tuple; left out where it is another addon's and `C_QuestLog.GetInfo` is the client's own, see TRACKER_SPEC section 8; ignore it on Forever before schema 22) |
| `GetQuestLogIndexByID(questId)` (legacy) | `functions["GetQuestLogIndexByID"][questId]`; ignore it on Forever before schema 22 |
| `GetQuestLogQuestText(questLogIndex)` for active quest `questId` | `functions["GetQuestLogQuestText"][questId]` |
| Timed quest value for `questId` | `functions["GetQuestTimers"][questId]` |
| `GetQuestIndexForTimer(timerIndex)` (legacy) | `functions["GetQuestIndexForTimer"][timerIndex]` |
| `GetQuestTimers()` (legacy) | N = number of quests with a non-nil `GetQuestTimers[questId]`; for slots 1..N in order: the quest at log index `GetQuestIndexForTimer[slot]` (via `GetQuestLogIndexByID`/`C_QuestLog.GetLogIndexForQuestID`), then its `GetQuestTimers[questId]` seconds. Slot entries past N can be stale |
| Quest log time-left value for `questId` | `functions["GetQuestLogTimeLeft"][questId]` |
| `GetNumQuestLogRewards(questId)` | `functions["GetNumQuestLogRewards"][questId]` |
| `GetQuestLogRewardMoney(questId)` | `functions["GetQuestLogRewardMoney"][questId]` |
| `GetQuestLogRewardInfo(rewardIndex, questId)` | `functions["GetQuestLogRewardInfo"][rewardIndex][questId]` |
| `GetQuestTagInfo(questId)` | `functions["GetQuestTagInfo"][questId]` |
| `IsBreadcrumbQuest(questId)` | `functions["IsBreadcrumbQuest"][questId]` while `C_QuestLog.IsOnQuest(questId)` is true, else false |
| `IsQuestSequenced(questId)` | `functions["IsQuestSequenced"][questId]`; recorded only while on the quest |
| `C_QuestLine.GetQuestLineInfo(questId)` | `functions["C_QuestLine.GetQuestLineInfo"][questId]` (recorded without `uiMapID`/`displayableOnly`) |
| `C_QuestInfoSystem.GetQuestClassification(questId)` | `functions["C_QuestInfoSystem.GetQuestClassification"][questId]` |
| `GetLootSlotInfo(slot)` | `functions["GetLootSlotInfo"][slot]` |
| `GetLootSourceInfo(slot)` | `functions["GetLootSourceInfo"][slot]` |
| `UnitNameFromGUID(guid)` | `functions["UnitNameFromGUID"][guid]` (only looted game objects; without the realm) |
| `GetLootSlotLink(slot)` | `functions["GetLootSlotLink"][slot]` |
| `GetLootSlotType(slot)` | `functions["GetLootSlotType"][slot]` |
| `GetMerchantNumItems()` / `GetMerchantFilter()` | `functions["GetMerchantNumItems"]` / `functions["GetMerchantFilter"]` (the latter on clients that have it) |
| `GetMerchantItemInfo(index)` (legacy) / `C_MerchantFrame.GetItemInfo(index)` | `functions["GetMerchantItemInfo"][index]` / `functions["C_MerchantFrame.GetItemInfo"][index]` (its one table, packed; valid up to `GetMerchantNumItems()`) |
| `GetMerchantItemLink(index)` / `GetMerchantItemID(index)` | `functions["GetMerchantItemLink"][index]` / `functions["GetMerchantItemID"][index]` |
| `C_Trainer.GetTrainerType()` / `IsTradeskillTrainer()` | `functions["C_Trainer.GetTrainerType"]` (Forever) / `functions["IsTradeskillTrainer"]` (clients without it) |
| `GetTrainerServiceTypeFilter(type)` | `functions["GetTrainerServiceTypeFilter"][type]` |
| `GetFactionInfoByID(factionID)` (legacy) | `functions["GetFactionInfoByID"][factionID]` (raw tuple; left out where it is another addon's and `C_Reputation.GetFactionDataByID` is the client's own, see TRACKER_SPEC section 8; ignore it on Forever before schema 22) |
| `C_Reputation.GetFactionDataByID(factionID)` | `functions["C_Reputation.GetFactionDataByID"][factionID]` (raw table) |
| `GetProfessionInfo(index)` | `functions["GetProfessionInfo"][index]` |
| `GetSpellBookItemName(slot)` | `functions["GetSpellBookItemName"][slot]` |
| `GetSpellBookItemInfo(slot)` | `functions["GetSpellBookItemInfo"][slot]` |
| `IsPassiveSpell(slot)` | `functions["IsPassiveSpell"][slot]` |
| `C_SpellBook.IsSpellKnown(spellID)` (Forever) | `PlayerKnownSpells` holds `spellID` (spells in the book, riding spells and the recipes QuestieDB uses in `requiredSpell`) |

Notes:

- Raw questID API streams such as `C_QuestLog.IsQuestFlaggedCompleted`, `C_QuestLog.IsOnQuest`, `HaveQuestData`, objectives, reward count/money, `GetQuestTagInfo`, `C_QuestLog.GetInfo`, `C_QuestLog.GetQuestTagInfo`, `C_QuestLog.IsComplete`, and `C_QuestLog.IsFailed` store observed API returns. When a quest leaves `QuestLog`, the tracker runs post-invalidation probes and records only values returned by successful calls. `C_QuestLog.IsQuestFlaggedCompleted` is related to `GetQuestsCompleted`, but the raw stream is not derived from it.
- Quest-log title/tag/completion data is intentionally split across several independent raw streams (`C_QuestLog.GetInfo`, `C_QuestLog.GetQuestTagInfo`, `C_QuestLog.IsComplete`, `C_QuestLog.IsFailed`, legacy `GetQuestLogTitle`) rather than one normalized composite value. Consumers that want a single "quest log title" view must combine whichever of these streams are present themselves; a client that lacks one of the modern `C_QuestLog.*` APIs simply has no entries for that stream, it is never backfilled from another API.
- Nameplate `UnitGUID` entries are change-only per token. A nil entry means the token's unit was withheld (a player, a player's pet or minion, a game object, an unrecognized or restricted GUID, or a failed call), not that the client returned nil. `UnitName("nameplateN")` is not recorded: answer it from the NPC ID in the GUID (QuestieDB), or nil when the GUID is nil. Instances are sampled too (Forever's restricted instance GUIDs record nil). `NAME_PLATE_UNIT_REMOVED` writes no entry, so a token keeps its last value until its next add.
- Hidden units (schema 22+): while `UnitGUIDIsSecret[token]` is true, the token has a unit whose identity the client hides. Answer `UnitGUID(token)` and `UnitName(token)` with a value that `issecretvalue` reports as secret; their own streams keep the unit seen before. A token without this stream was never hidden.
- Session metadata: `session.buildInfo` (schema 15+) is the raw `GetBuildInfo()` tuple at capture start. Use it to choose the client flavor's API set and data; answer `GetBuildInfo()` with `unpack(buildInfo, 1, buildInfo.n)`. Sessions without it only have the interface version, in `functions["GetBuildInfo"]["player"]`.
- `C_Item.GetItemCount`: an item with no entry at `t=0` was not in the bags, keyring or equipment at capture start (count 0). Later entries come from `ITEM_COUNT_CHANGED` and from a rescan one second after bag changes, so a count can trail the real change by up to a second.
- Item data: `C_Item.IsItemDataCachedByID[itemID]` exists only for items some addon asked about (`C_Item.GetItemInfo`/`GetItemInfo`/`C_Item.RequestLoadItemDataByID`) before the client had their data. Its first entry, `false`, is the time of the first such request during the capture (the load may have started earlier, before capture start); `true` is when the data arrived, which is not recorded as an event. Replay can answer item info calls for such an item with nil until then, and at the switch fire the event matching the replayed request: `GET_ITEM_INFO_RECEIVED(itemID, true)` after `GetItemInfo`, `ITEM_DATA_LOAD_RESULT(itemID, true)` after `RequestLoadItemDataByID` (the Forever 1.60.1 client fired only the matching one). The first 500 streams come from any addon's requests, later ones only from Questie's, up to 1000. An item without a stream was cached when first asked about, never asked about, or asked about only by other addons after the first 500 streams, or by Questie only after three of their refused requests (a session with 500 streams or more reached that switch).
- `session.frameUpdates` (schema 15+) holds the client's addon frame updates at capture start and after gaps over one second; see SCHEMA_SPEC. Replay can use it to decide whether `OnUpdate` scripts and timers ran during a loading screen.
- `GetPlayerFacing()` is not recorded. Derive the heading from consecutive `C_Map.GetPlayerMapPosition["player"]` samples; it is wrong only while strafing, backpedaling or turning in place. From schema 23 the stream is thinned (SCHEMA_SPEC, "Thinned position"): while the player moves, two consecutive samples are the ends of a straight run, so their heading is that of the whole run.
- `C_Map.GetPlayerMapPosition` from schema 23: at the `t` of a recorded event or entry, `valueAt` gives the same position as from an unthinned stream. At other times, when the samples around the target time both have a position on the same map and `IsPlayerMoving` is true, interpolate linearly in `t` between them, as long as it stays true until the later sample; otherwise the player stands at the earlier sample (SCHEMA_SPEC, "Thinned position"). `valueAt` alone would hold the player at the start of a straight run until its end.
- `GetQuestLogIndexByID`/`C_QuestLog.GetLogIndexForQuestID`, `GetQuestLogQuestText`, `GetQuestLogCompletionText` and `GetQuestLogSpecialItemInfo` are sampled with the native quest-log index but stored by `questId`. Native index emulation should map index → questId via the `QuestLog` synthetic stream first. After a quest leaves the active log, there is no valid quest-log index to probe for these streams.
- `GetQuestTimers[questId]` and `GetQuestLogTimeLeft[questId]` are derived compatibility streams from `GetQuestTimers()` and `GetQuestIndexForTimer(timerIndex)`; they do not mutate quest-log selection. Their nil entries indicate derived timer mapping invalidation, not raw native API returns.
- `GetQuestLogRewardInfo` uses nested maps in native argument order `[rewardIndex][questId]`. Previously observed reward indices are probed again after counts shrink or quests leave the log; stored values are successful API returns, not invented inactive values.
- Legacy gossip globals are raw packed varargs; `GetGossipAvailableQuests` is repeated 7-tuples and `GetGossipActiveQuests` is repeated 6-tuples. Quest dialog close events cancel pending delayed open/update reads and perform one observed API sample; any empty string, nil, zero, or table value in these raw streams is an API return, not a synthetic reset.
- Loot, skill/profession, spellbook, and unit-token streams follow the same raw-observation rule. Close events or shrinking index ranges cause event-synchronous probes of the represented APIs; failed calls are skipped rather than represented by invented values.
- `GetFactionInfoByID`/`C_Reputation.GetFactionDataByID` are two independent raw streams for the same conceptual data, not one normalized value: whichever of them is recorded (see TRACKER_SPEC section 8) is stored under that API's own name.
- Only factions in `FactionOrder` (the player's reputation panel) are recorded. A faction outside it has had no reputation change yet, so answer it from a static per-faction-group table of starting values (e.g. a `C_Reputation.GetFactionDataByID` dump of a new Alliance and a new Horde character, minus their panels), answering `isWatched = false`.
- `GetNumSkillLines`/`GetSkillLineInfo` have no synthesized fallback: on clients lacking these legacy globals, those two streams simply have no entries; Forever has `C_SkillInfo.GetSkillLineInfoByID` in their place. `C_SkillInfo.GetNumSkillLines()` and `GetSkillLineInfo(index)` can be built from it: one row per skill with a value, in any order, with the names and headers of the client's skill line data. `GetProfessions`/`GetProfessionInfo` are tracked independently whenever they exist (not only as a fallback for the legacy skill-line APIs).

### Stored custom streams

| Stream | Meaning |
|---|---|
| `functions["QuestLog"]` | Array of active quest IDs in quest-log order |
| `functions["FactionOrder"]` | Ordered array of known faction IDs |
| `functions["SpellBook"]` | Ordered unique spell IDs discovered from spellbook slots |
| `functions["TrainerServices"][npcID][service]` | What a trainer teaches, by service; not by the list index of the `GetTrainerService*` APIs |

### Derived WoW APIs

| WoW API call | Derivation |
|---|---|
| `GetFactionInfo(index)` | `factionID = valueAt(functions["FactionOrder"], t)[index]` → `functions["GetFactionInfoByID"][factionID]` or `functions["C_Reputation.GetFactionDataByID"][factionID]`, whichever is present |
| `GetNumFactions()` | `#valueAt(functions["FactionOrder"], t)` |
| `GetQuestLogTitle(questLogIndex)` | `questId = valueAt(functions["QuestLog"], t)[questLogIndex]` → combine whichever of `functions["C_QuestLog.GetInfo"][questId]`, `functions["C_QuestLog.GetQuestTagInfo"][questId]`, `functions["C_QuestLog.IsComplete"][questId]`, `functions["C_QuestLog.IsFailed"][questId]`, or legacy `functions["GetQuestLogTitle"][questId]` are present |
| `GetQuestLogQuestText(questLogIndex)` | same index → questId map, then `functions["GetQuestLogQuestText"][questId]` |

## 4) Delta stream replay

`C_QuestLog.GetAllCompletedQuestIDs`, the legacy `GetQuestsCompleted`, and `PlayerKnownSpells` live in `functionsDelta`. The two completed-quest streams are fully independent -- check whichever is present:

```lua
function getDeltaSet(session, key, target_t)
  local data = session.functionsDelta[key]
  local set = {}
  for _, id in ipairs(data.initial) do set[id] = true end
  for _, delta in ipairs(data.delta) do
    if delta.t > target_t then break end
    if delta.add then for _, id in ipairs(delta.add) do set[id] = true end end
    if delta.remove then for _, id in ipairs(delta.remove) do set[id] = nil end end
  end
  return set
end
```

## 5) Event replay

Iterate `session.events` in order and fire events whose `t` lies in the requested range. Private sampling triggers are not recorded in the main event stream: Position movement transitions (`PLAYER_STARTED_MOVING`, `PLAYER_STOPPED_MOVING`), `BAG_UPDATE_DELAYED` (ItemCount), `CVAR_UPDATE` (Display), `GET_ITEM_INFO_RECEIVED` and `ITEM_DATA_LOAD_RESULT` (ItemInfo), `MERCHANT_UPDATE` and `MERCHANT_FILTER_ITEM_UPDATE` (Merchant, which also uses the item data events), and `TRAINER_UPDATE` and `TRAINER_SERVICE_INFO_NAME_UPDATE` (TrainerServices). Replay that needs `CVAR_UPDATE` can derive it from changes in the `GetCVar` streams, and the item data events from the switches to `true` in `C_Item.IsItemDataCachedByID`.

## 6) Known limits

- Only captured/listed functions can be emulated.
- Missing `v` means a stored nil value.
- `C_Map.GetPlayerMapPosition["player"]` is a derived compatibility stream, not a raw API stream. It uses the current map, rounds XY to 4 decimal places, and stores nil when the map or position is unavailable. A missing map produces nil without calling the position API; that nil is not a native API observation. From schema 23 it is thinned, see section 3.
- Skill line IDs are not normalized during capture.
- Reset-time streams are low-frequency snapshots; replay consumers derive continuously changing server time or countdown behavior.
