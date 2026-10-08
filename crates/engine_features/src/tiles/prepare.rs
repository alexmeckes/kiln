//! Pure atomic level edits. Each candidate is bounded before work starts; failure
//! returns a diagnostic without changing the caller's original source.
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum TileEdit {
    Paint {
        cell: [u32; 2],
        tile: Option<String>,
    },
    Rectangle {
        origin: [u32; 2],
        size: [u32; 2],
        tile: Option<String>,
    },
    Fill {
        cell: [u32; 2],
        tile: Option<String>,
    },
    Stamp {
        origin: [u32; 2],
        stamp: String,
        #[serde(default = "transparent_default")]
        transparent: bool,
    },
}
fn transparent_default() -> bool {
    true
}
fn index(map: &LevelMap, cell: [u32; 2], path: &str) -> Result<usize, TileDiagnostic> {
    if cell[0] >= map.size[0] || cell[1] >= map.size[1] {
        Err(error(
            "tiles_cell_bounds",
            path,
            "Cell lies outside the map; edits never silently clip",
            Some(cell),
        ))
    } else {
        Ok((cell[1] * map.size[0] + cell[0]) as usize)
    }
}
fn check_tile(map: &LevelMap, tile: &Option<String>, path: &str) -> Result<(), TileDiagnostic> {
    if tile
        .as_ref()
        .is_some_and(|name| !map.tileset.tiles.contains_key(name))
    {
        Err(error(
            "tiles_unknown_tile",
            path,
            "Painted tile is not defined in the tileset",
            None,
        ))
    } else {
        Ok(())
    }
}
fn rectangle(
    map: &LevelMap,
    origin: [u32; 2],
    size: [u32; 2],
    path: &str,
) -> Result<(), TileDiagnostic> {
    index(map, origin, path)?;
    if size.contains(&0)
        || origin[0]
            .checked_add(size[0])
            .is_none_or(|n| n > map.size[0])
        || origin[1]
            .checked_add(size[1])
            .is_none_or(|n| n > map.size[1])
    {
        return Err(error(
            "tiles_rectangle_bounds",
            path,
            "Nonempty rectangle/stamp must fit completely inside the map",
            Some(origin),
        ));
    }
    Ok(())
}
pub fn prepare_level_map(
    source: &LevelMap,
    edits: &[TileEdit],
) -> Result<LevelMap, TileDiagnostic> {
    validate_level_map(source)?;
    if edits.len() > 256 {
        return Err(error(
            "tiles_edit_capacity",
            "/edits",
            "At most256 edits per preparation",
            None,
        ));
    }
    let mut map = source.clone();
    for (edit_index, edit) in edits.iter().enumerate() {
        let path = format!("/edits/{edit_index}");
        match edit {
            TileEdit::Paint { cell, tile } => {
                check_tile(&map, tile, &format!("{path}/tile"))?;
                let target = index(&map, *cell, &format!("{path}/cell"))?;
                map.cells[target] = tile.clone();
            }
            TileEdit::Rectangle { origin, size, tile } => {
                check_tile(&map, tile, &format!("{path}/tile"))?;
                rectangle(&map, *origin, *size, &path)?;
                for y in origin[1]..origin[1] + size[1] {
                    for x in origin[0]..origin[0] + size[0] {
                        map.cells[(y * map.size[0] + x) as usize] = tile.clone();
                    }
                }
            }
            TileEdit::Fill { cell, tile } => {
                check_tile(&map, tile, &format!("{path}/tile"))?;
                let start = index(&map, *cell, &format!("{path}/cell"))?;
                let original = map.cells[start].clone();
                if original == *tile {
                    continue;
                }
                let mut queue = VecDeque::from([*cell]);
                map.cells[start] = tile.clone();
                while let Some([x, y]) = queue.pop_front() {
                    let neighbors = [
                        x.checked_sub(1).map(|x| [x, y]),
                        y.checked_sub(1).map(|y| [x, y]),
                        x.checked_add(1).map(|x| [x, y]),
                        y.checked_add(1).map(|y| [x, y]),
                    ];
                    for neighbor in neighbors.into_iter().flatten() {
                        if let Ok(i) = index(&map, neighbor, &path)
                            && map.cells[i] == original
                        {
                            map.cells[i] = tile.clone();
                            queue.push_back(neighbor);
                        }
                    }
                }
            }
            TileEdit::Stamp {
                origin,
                stamp,
                transparent,
            } => {
                let stamp = map
                    .stamps
                    .get(stamp)
                    .ok_or_else(|| {
                        error(
                            "tiles_stamp_missing",
                            format!("{path}/stamp"),
                            "Stamp is not defined in this map",
                            None,
                        )
                    })?
                    .clone();
                rectangle(&map, *origin, stamp.size, &path)?;
                for (i, tile) in stamp.cells.iter().enumerate() {
                    if *transparent && tile.is_none() {
                        continue;
                    }
                    let x = origin[0] + i as u32 % stamp.size[0];
                    let y = origin[1] + i as u32 / stamp.size[0];
                    map.cells[(y * map.size[0] + x) as usize] = tile.clone();
                }
            }
        }
    }
    Ok(map)
}
