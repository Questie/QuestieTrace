//! The DB2 CSV exports the observers read, in `resources/` of this crate. A newer build means a
//! new file name: update the paths here (the build fails until then).
//!
//! The tables only a merge reads are `merge/resources.rs` of the `corrections` crate.

use crate::js;
use std::collections::HashMap;
use std::sync::LazyLock;

// Each by its whole name, from this file: the observer version hashes the files it finds named
// so (`build/observer_version.rs`), and refuses a name that is put together.
const AREA_TABLE: &str = include_str!("../resources/AreaTable.1.60.1.71427.csv");
const MAP: &str = include_str!("../resources/Map.1.60.1.71427.csv");
const FACTION: &str = include_str!("../resources/Faction.1.60.1.71139.csv");
const QUEST_SORT: &str = include_str!("../resources/QuestSort.1.60.1.70009.csv");
const UI_MAP: &str = include_str!("../resources/UiMap.1.60.1.70009.csv");

/// csv.ts `parseCsv`: the subset of CSV the DB2 exports use (quoted fields, "" escapes).
pub fn parse_csv(csv: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' && chars.peek() == Some(&'"') {
                field.push('"');
                chars.next();
            } else if c == '"' {
                in_quotes = false;
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' => in_quotes = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' => {}
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// The position of the column `name` in a table's header row.
pub fn column(header: &[String], name: &str) -> Option<usize> {
    header.iter().position(|column| column == name)
}

/// `name.trim().toLocaleLowerCase()`.
fn normalize_name(name: &str) -> String {
    js::trim(name).to_lowercase()
}

/// Display name -> id over `columns`, keeping the first or the lowest id per name.
fn ids_by_name(csv: &str, columns: &[&str], keep_lowest: bool) -> HashMap<String, f64> {
    let rows = parse_csv(csv);
    let Some(header) = rows.first() else { return HashMap::new() };
    let Some(id_index) = column(header, "ID") else { return HashMap::new() };
    let name_indexes: Vec<usize> = columns.iter().filter_map(|name| column(header, name)).collect();
    let mut by_name = HashMap::new();
    for row in &rows[1..] {
        let id = js::number(row.get(id_index).map_or("", String::as_str));
        if !id.is_finite() || id == 0.0 {
            continue;
        }
        for &index in &name_indexes {
            let Some(name) = row.get(index).filter(|name| !name.is_empty()) else {
                continue;
            };
            let entry = by_name.entry(normalize_name(name));
            match entry {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(id);
                }
                std::collections::hash_map::Entry::Occupied(mut slot) if keep_lowest && id < *slot.get() => {
                    slot.insert(id);
                }
                std::collections::hash_map::Entry::Occupied(_) => {}
            }
        }
    }
    by_name
}

/// faction.ts: Faction display name (trimmed, lowercased) -> Faction id, the first row of a name
/// winning.
static FACTION_ID_BY_NAME: LazyLock<HashMap<String, f64>> = LazyLock::new(|| {
    let rows = parse_csv(FACTION);
    let mut by_name = HashMap::new();
    let Some(header) = rows.first() else { return by_name };
    let (Some(id_index), Some(name_index)) = (column(header, "ID"), column(header, "Name_lang")) else {
        return by_name;
    };
    for row in &rows[1..] {
        let id = js::number(row.get(id_index).map_or("", String::as_str));
        let Some(name) = row.get(name_index).map(|name| normalize_name(name)).filter(|name| !name.is_empty()) else {
            continue;
        };
        if js::is_integer(id) {
            by_name.entry(name).or_insert(id);
        }
    }
    by_name
});

/// faction.ts `factionIdForName`: the Faction id of a display name, case-insensitively.
pub fn faction_id_for_name(name: &str) -> Option<f64> {
    FACTION_ID_BY_NAME.get(&normalize_name(name)).copied()
}

/// uiMapID -> AreaTable areaID: rows describe the same map when their display names match;
/// for duplicate area names the lowest areaID wins (ui-map-to-area.ts).
static AREA_ID_BY_UI_MAP_ID: LazyLock<HashMap<u64, f64>> = LazyLock::new(|| {
    let area_by_name = ids_by_name(AREA_TABLE, &["AreaName_lang"], true);
    let ui_map_by_name = ids_by_name(UI_MAP, &["Name_lang"], false);
    ui_map_by_name
        .iter()
        .filter_map(|(name, &ui_map_id)| area_by_name.get(name).map(|&area_id| (ui_map_id.to_bits(), area_id)))
        .collect()
});

/// ui-map-to-area.ts `areaIdForUiMapId`: the AreaTable areaID of a uiMapID, as Questie keys
/// zones; None for maps without an area (continents, dungeons, unknown ids).
pub fn area_id_for_ui_map_id(ui_map_id: Option<f64>) -> Option<f64> {
    let id = ui_map_id.filter(|id| id.is_finite())?;
    AREA_ID_BY_UI_MAP_ID.get(&(id + 0.0).to_bits()).copied()
}

/// Map.InstanceType of a dungeon and of a raid.
const DUNGEON_INSTANCE_TYPE: &str = "1";
const RAID_INSTANCE_TYPE: &str = "2";

/// A name as AreaTable and Map spell it, without the case, the punctuation and a leading "the".
fn instance_name_key(name: &str) -> String {
    let lowered = name.to_lowercase();
    let name = lowered.strip_prefix("the ").unwrap_or(&lowered);
    name.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Map id -> the AreaTable areaID of the dungeon or raid on it. Map.AreaTableID names it where the
/// client does; else the top-level area of the map that is called like the map (a dungeon map can
/// hold the area of the zone around its entrance too); else the map's first top-level area.
static INSTANCE_AREA_ID_BY_MAP_ID: LazyLock<HashMap<i64, f64>> = LazyLock::new(|| {
    let area_rows = parse_csv(AREA_TABLE);
    let mut top_level_areas: HashMap<i64, Vec<(f64, String)>> = HashMap::new();
    if let Some(header) = area_rows.first() {
        let columns = ["ID", "AreaName_lang", "ContinentID", "ParentAreaID"].map(|name| column(header, name));
        if let [Some(id), Some(name), Some(map), Some(parent)] = columns {
            for row in &area_rows[1..] {
                let cell = |index: usize| row.get(index).map_or("", String::as_str);
                if js::number(cell(parent)) == 0.0 {
                    top_level_areas
                        .entry(js::number(cell(map)) as i64)
                        .or_default()
                        .push((js::number(cell(id)), instance_name_key(cell(name))));
                }
            }
        }
    }

    let map_rows = parse_csv(MAP);
    let mut areas = HashMap::new();
    let Some(header) = map_rows.first() else { return areas };
    let columns = ["ID", "MapName_lang", "InstanceType", "AreaTableID"].map(|name| column(header, name));
    let [Some(id), Some(name), Some(instance_type), Some(area_table_id)] = columns else {
        return areas;
    };
    for row in &map_rows[1..] {
        let cell = |index: usize| row.get(index).map_or("", String::as_str);
        if cell(instance_type) != DUNGEON_INSTANCE_TYPE && cell(instance_type) != RAID_INSTANCE_TYPE {
            continue;
        }
        let map_id = js::number(cell(id)) as i64;
        let named = js::number(cell(area_table_id));
        let on_map = top_level_areas.get(&map_id).map(Vec::as_slice).unwrap_or_default();
        let called_like_the_map = on_map.iter().find(|(_, area_name)| *area_name == instance_name_key(cell(name)));
        if let Some(area) = (named != 0.0)
            .then_some(named)
            .or(called_like_the_map.or(on_map.first()).map(|&(area, _)| area))
        {
            areas.insert(map_id, area);
        }
    }
    areas
});

/// The AreaTable areaID of the dungeon or raid whose instance map is `map_id` (the map id inside
/// an NPC GUID); None for any other map.
pub fn instance_area_id(map_id: i64) -> Option<f64> {
    INSTANCE_AREA_ID_BY_MAP_ID.get(&map_id).copied()
}

/// zone-or-sort.ts: quest-log header title -> signed zoneOrSort (AreaTable ids positive,
/// QuestSort ids negative). The first match of a name wins; areas before sorts.
static ZONE_OR_SORT_BY_NAME: LazyLock<HashMap<String, f64>> = LazyLock::new(|| {
    let mut lookup = HashMap::new();
    // Row by row, both name columns of a row before the next row, as addNames does.
    for (csv, columns, sign) in [
        (AREA_TABLE, &["AreaName_lang", "ZoneName"][..], 1.0),
        (QUEST_SORT, &["SortName_lang"][..], -1.0),
    ] {
        let rows = parse_csv(csv);
        let Some(header) = rows.first() else { continue };
        let Some(id_index) = column(header, "ID") else { continue };
        let name_indexes: Vec<usize> = columns.iter().filter_map(|name| column(header, name)).collect();
        for row in &rows[1..] {
            let id = js::number(row.get(id_index).map_or("", String::as_str));
            if !id.is_finite() || id == 0.0 {
                continue;
            }
            for &index in &name_indexes {
                let Some(name) = row.get(index).filter(|name| !name.is_empty()) else {
                    continue;
                };
                lookup.entry(normalize_name(name)).or_insert(sign * id);
            }
        }
    }
    lookup
});

/// zone-or-sort.ts `zoneOrSortIdForName`.
pub fn zone_or_sort_id_for_name(name: &str) -> Option<f64> {
    ZONE_OR_SORT_BY_NAME.get(&normalize_name(name)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_a_faction_name_case_insensitively() {
        assert_eq!(faction_id_for_name("magram clan centaur"), Some(93.0));
        assert_eq!(faction_id_for_name(" Magram Clan Centaur "), Some(93.0));
        assert_eq!(faction_id_for_name("Not A Faction"), None);
    }

    #[test]
    fn elwynn_forest_maps_from_its_ui_map_to_its_area() {
        // ui-map-to-area.test.ts: Elwynn Forest is uiMapID 1429, areaID 12.
        assert_eq!(area_id_for_ui_map_id(Some(1429.0)), Some(12.0));
        assert_eq!(area_id_for_ui_map_id(Some(947.0)), None, "Azeroth has no area");
        assert_eq!(area_id_for_ui_map_id(None), None);
    }

    #[test]
    fn zone_names_are_positive_and_sort_names_negative() {
        assert_eq!(zone_or_sort_id_for_name(" dun morogh "), Some(1.0));
        assert_eq!(zone_or_sort_id_for_name("Epic"), Some(-1.0));
        assert_eq!(zone_or_sort_id_for_name("No Such Zone"), None);
    }

    #[test]
    fn instance_maps_resolve_to_the_area_questie_knows_the_instance_by() {
        assert_eq!(instance_area_id(36), Some(1581.0), "The Deadmines, not the Westfall area on its map");
        assert_eq!(instance_area_id(230), Some(1584.0), "Blackrock Depths, named by Map.AreaTableID");
        assert_eq!(instance_area_id(3001), Some(16667.0), "The Shaper's Terrace, not Excavation Site - Bael Modan");
        assert_eq!(instance_area_id(3052), Some(16871.0), "The Barrow Deeps");
        assert_eq!(instance_area_id(2981), Some(16597.0), "Hyjal Summit");
    }

    #[test]
    fn maps_that_are_no_dungeon_or_raid_have_no_instance_area() {
        assert_eq!(instance_area_id(0), None, "Eastern Kingdoms");
        assert_eq!(instance_area_id(30), None, "Alterac Valley is a battleground");
        assert_eq!(instance_area_id(-1), None);
    }
}
