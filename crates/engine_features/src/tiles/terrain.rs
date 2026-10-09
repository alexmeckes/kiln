//! Stateless neighbor resolution over semantic map cells. Rules select frames;
//! collision, tags and authored cell names remain owned by the named definitions.
use super::{LevelMap, TileDefinition, TileDiagnostic, error, name_valid, validate_level_map};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerrainMode {
    Cardinal,
    Blob,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TerrainRule {
    pub group: String,
    pub mode: TerrainMode,
    #[serde(deserialize_with = "deserialize_frames")]
    pub frames: BTreeMap<u8, u32>,
}

/// Map integer keys must retain one exact spelling. A plain BTreeMap<u8, _>
/// deserializer can merge distinct JSON keys such as "1" and "01".
fn deserialize_frames<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<u8, u32>, D::Error> {
    struct FramesVisitor;
    impl<'de> de::Visitor<'de> for FramesVisitor {
        type Value = BTreeMap<u8, u32>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(
                "an object of unique canonical decimal mask keys 0..255 and frame indices",
            )
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut frames = BTreeMap::new();
            while let Some((key, frame)) = map.next_entry::<String, u32>()? {
                let mask = key.parse::<u8>().map_err(|_| {
                    de::Error::custom("Terrain frame keys must be canonical decimal masks 0..255")
                })?;
                if key != mask.to_string() {
                    return Err(de::Error::custom(
                        "Terrain frame keys must use canonical decimal spelling",
                    ));
                }
                if frames.insert(mask, frame).is_some() {
                    return Err(de::Error::custom("Duplicate terrain frame mask"));
                }
            }
            Ok(frames)
        }
    }
    deserializer.deserialize_map(FramesVisitor)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedTerrainCell {
    pub group: String,
    pub mode: TerrainMode,
    pub mask: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedTileCell {
    pub cell: [u32; 2],
    pub tile: Option<String>,
    pub frame: Option<u32>,
    pub solid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terrain: Option<ResolvedTerrainCell>,
}

/// Counts are bounded by the map's4096 cells and256 named definitions. Group
/// entries count occupied terrain cells, not a second copy of their coordinates.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TerrainSummary {
    pub terrain_definitions: usize,
    pub terrain_cells: usize,
    pub manual_cells: usize,
    pub empty_cells: usize,
    pub cardinal_cells: usize,
    pub blob_cells: usize,
    pub groups: BTreeMap<String, usize>,
}

fn gate_diagonals(mut mask: u8) -> u8 {
    for (diagonal, adjacent) in [(16, 1 | 2), (32, 2 | 4), (64, 4 | 8), (128, 8 | 1)] {
        if mask & adjacent != adjacent {
            mask &= !diagonal;
        }
    }
    mask
}

/// Cardinal bits are N1/E2/S4/W8. Blob adds NE16/SE32/SW64/NW128, retaining a
/// diagonal only when both adjacent cardinal bits exist. This yields47 masks.
pub fn legal_terrain_masks(mode: TerrainMode) -> Vec<u8> {
    match mode {
        TerrainMode::Cardinal => (0..16).collect(),
        TerrainMode::Blob => (0..=255)
            .filter(|mask| gate_diagonals(*mask) == *mask)
            .collect(),
    }
}

pub(super) fn validate_rule(
    rule: &TerrainRule,
    atlas_frames: u32,
    path: &str,
) -> Result<(), TileDiagnostic> {
    if !name_valid(&rule.group) {
        return Err(error(
            "tiles_terrain_group",
            format!("{path}/group"),
            "Terrain group must use 1..64 ASCII letters, digits, '.', '_' or '-'",
            None,
        ));
    }
    let masks = legal_terrain_masks(rule.mode);
    if rule.frames.len() != masks.len() || !rule.frames.keys().copied().eq(masks) {
        return Err(error(
            "tiles_terrain_masks",
            format!("{path}/frames"),
            "Terrain frames must cover exactly all16 cardinal or47 gated blob masks; missing and impossible masks have no fallback",
            None,
        ));
    }
    for (mask, frame) in &rule.frames {
        if *frame >= atlas_frames {
            return Err(error(
                "tiles_terrain_frame",
                format!("{path}/frames/{mask}"),
                "Every terrain frame must be inside the tileset atlas, including unused rules",
                None,
            ));
        }
    }
    Ok(())
}

fn connects(map: &LevelMap, x: i32, y: i32, group: &str) -> bool {
    if x < 0 || y < 0 || x >= map.size[0] as i32 || y >= map.size[1] as i32 {
        return false;
    }
    map.cells[(y as u32 * map.size[0] + x as u32) as usize]
        .as_ref()
        .and_then(|name| map.tileset.tiles[name].terrain.as_ref())
        .is_some_and(|rule| rule.group == group)
}

fn mask_at(map: &LevelMap, cell: [u32; 2], rule: &TerrainRule) -> u8 {
    let [x, y] = cell.map(|value| value as i32);
    // Map rows increase downward, so north is the previous row.
    let neighbors = [
        (0, -1, 1),
        (1, 0, 2),
        (0, 1, 4),
        (-1, 0, 8),
        (1, -1, 16),
        (1, 1, 32),
        (-1, 1, 64),
        (-1, -1, 128),
    ];
    let count = if rule.mode == TerrainMode::Cardinal {
        4
    } else {
        8
    };
    let mut mask = 0;
    for (dx, dy, bit) in neighbors.into_iter().take(count) {
        if connects(map, x + dx, y + dy, &rule.group) {
            mask |= bit;
        }
    }
    gate_diagonals(mask)
}

fn resolved_frame(map: &LevelMap, cell: [u32; 2], tile: &TileDefinition) -> (u32, Option<u8>) {
    match &tile.terrain {
        Some(rule) => {
            let mask = mask_at(map, cell, rule);
            (rule.frames[&mask], Some(mask))
        }
        None => (tile.frame, None),
    }
}

/// Repeated scene validation needs only frame indices. Explanation strings are
/// allocated exclusively by the public inspector, never the runtime projection.
pub(super) fn frames_validated(map: &LevelMap) -> Vec<Option<u32>> {
    map.cells
        .iter()
        .enumerate()
        .map(|(index, name)| {
            name.as_ref().map(|name| {
                let cell = [index as u32 % map.size[0], index as u32 / map.size[0]];
                resolved_frame(map, cell, &map.tileset.tiles[name]).0
            })
        })
        .collect()
}

fn resolve_validated(map: &LevelMap) -> Vec<ResolvedTileCell> {
    map.cells
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let cell = [index as u32 % map.size[0], index as u32 / map.size[0]];
            let Some(name) = name else {
                return ResolvedTileCell {
                    cell,
                    tile: None,
                    frame: None,
                    solid: false,
                    terrain: None,
                };
            };
            let tile = &map.tileset.tiles[name];
            let (frame, mask) = resolved_frame(map, cell, tile);
            let terrain = match (&tile.terrain, mask) {
                (Some(rule), Some(mask)) => Some(ResolvedTerrainCell {
                    group: rule.group.clone(),
                    mode: rule.mode,
                    mask,
                }),
                _ => None,
            };
            ResolvedTileCell {
                cell,
                tile: Some(name.clone()),
                frame: Some(frame),
                solid: tile.solid,
                terrain,
            }
        })
        .collect()
}

/// Resolve all row-major cells, including null entries, after checking the entire
/// tileset. Invalid dormant rules cannot become delayed failures after painting.
pub fn resolve_level_map(map: &LevelMap) -> Result<Vec<ResolvedTileCell>, TileDiagnostic> {
    validate_level_map(map)?;
    Ok(resolve_validated(map))
}

pub fn level_map_terrain_summary(map: &LevelMap) -> Result<TerrainSummary, TileDiagnostic> {
    validate_level_map(map)?;
    let mut summary = TerrainSummary {
        terrain_definitions: map
            .tileset
            .tiles
            .values()
            .filter(|tile| tile.terrain.is_some())
            .count(),
        ..Default::default()
    };
    for name in &map.cells {
        let tile = name.as_ref().map(|name| &map.tileset.tiles[name]);
        if let Some(terrain) = tile.and_then(|tile| tile.terrain.as_ref()) {
            summary.terrain_cells += 1;
            match terrain.mode {
                TerrainMode::Cardinal => summary.cardinal_cells += 1,
                TerrainMode::Blob => summary.blob_cells += 1,
            }
            *summary.groups.entry(terrain.group.clone()).or_default() += 1;
        } else if tile.is_some() {
            summary.manual_cells += 1;
        } else {
            summary.empty_cells += 1;
        }
    }
    Ok(summary)
}
