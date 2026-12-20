//! Explicit sampled grid carving. Derived cells never overwrite authored weights.
use super::*;
use engine_core::{ClockFields, MAX_TICK, Transform};
use engine_features::{GridMap, NavigationGrid2d, navigation_grid2d_source_hash};
use std::collections::BTreeMap;
pub const NAVIGATION_OBSTACLE2D: &str = "engine.navigation_obstacle2d@1";
pub const NAVIGATION_CARVING2D: &str = "engine.navigation_carving2d@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacle2d {
    pub grid: String,
    pub half_extents: [f32; 2],
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacleSample2d {
    pub entity: String,
    pub bounds: [[f32; 2]; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarvedGrid2d {
    pub map: GridMap,
    pub frame: NavigationGrid2d,
    pub source_hash: String,
    pub obstacles: Vec<NavigationObstacleSample2d>,
    pub excluded_cells: BTreeSet<GridCell>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarving2d {
    pub tick: Option<u64>,
    pub grids: BTreeMap<String, NavigationCarvedGrid2d>,
}
fn source(s: &NavigationObstacle2d) -> Result<(), String> {
    if !validation::canonical_id(&s.grid)
        || s.half_extents
            .iter()
            .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
    {
        return Err("Invalid navigation obstacle grid or half extents".into());
    }
    Ok(())
}
fn bounds(matrix: glam::Mat4, half: [f32; 2]) -> Result<[[f32; 2]; 2], String> {
    let mut min = glam::Vec2::splat(f32::INFINITY);
    let mut max = glam::Vec2::splat(f32::NEG_INFINITY);
    for x in [-half[0], half[0]] {
        for y in [-half[1], half[1]] {
            let p = matrix
                .transform_point3(glam::Vec3::new(x, y, 0.))
                .truncate();
            if !p.is_finite() || p.abs().max_element() > 100000. {
                return Err("Navigation obstacle exceeds world bounds".into());
            }
            min = min.min(p);
            max = max.max(p);
        }
    }
    if (max - min).min_element() < 0.001 {
        return Err("Navigation obstacle collapses in world XY".into());
    }
    Ok([min.to_array(), max.to_array()])
}
fn scene_matrix(scene: &engine_model::Scene, id: &str) -> Result<glam::Mat4, String> {
    let mut chain = Vec::new();
    let mut next = Some(id);
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if chain.len() >= 256 || !seen.insert(id) {
            return Err("Invalid obstacle ancestry".into());
        }
        let entity = scene.entities.get(id).ok_or("Missing obstacle ancestor")?;
        if let Some(t) = entity.components.get("engine.transform3d@1") {
            let t = Transform::deserialize(t).map_err(|e| e.to_string())?;
            chain.push(glam::Mat4::from_scale_rotation_translation(
                glam::Vec3::from_array(t.scale),
                glam::Quat::from_array(t.rotation),
                glam::Vec3::from_array(t.translation),
            ));
        }
        next = entity.parent.as_deref();
    }
    Ok(chain.iter().rev().fold(glam::Mat4::IDENTITY, |m, t| m * *t))
}
fn cells(g: &NavigationCarvedGrid2d) -> Result<BTreeSet<GridCell>, String> {
    engine_features::validate_navigation_source2d(&g.map, &g.frame)?;
    let mut out = BTreeSet::new();
    for obstacle in &g.obstacles {
        let [min, max] = obstacle.bounds;
        if !validation::canonical_id(&obstacle.entity)
            || min
                .iter()
                .chain(max.iter())
                .any(|v| !v.is_finite() || v.abs() > 100000.)
            || (0..2).any(|i| max[i] - min[i] < 0.001)
        {
            return Err("Invalid recorded obstacle bounds".into());
        }
        // Positive-area intersection closes the complete cell; normal profile
        // clearance subsequently expands these closures by radius plus skin.
        let lo: [u16; 2] = std::array::from_fn(|i| {
            ((f64::from(min[i]) - f64::from(g.frame.origin[i])) / f64::from(g.frame.cell_size[i]))
                .floor()
                .max(0.)
                .min(f64::from(if i == 0 { g.map.width } else { g.map.height })) as u16
        });
        let hi: [u16; 2] = std::array::from_fn(|i| {
            ((f64::from(max[i]) - f64::from(g.frame.origin[i])) / f64::from(g.frame.cell_size[i]))
                .ceil()
                .max(0.)
                .min(f64::from(if i == 0 { g.map.width } else { g.map.height })) as u16
        });
        for y in lo[1]..hi[1] {
            for x in lo[0]..hi[0] {
                out.insert([x, y]);
            }
        }
    }
    Ok(out)
}
fn validate(s: &NavigationCarving2d) -> Result<(), String> {
    if s.tick.is_some_and(|v| v > MAX_TICK)
        || s.grids.len() > 16
        || (s.tick.is_none() && !s.grids.is_empty())
        || s.grids.values().map(|g| g.obstacles.len()).sum::<usize>() > 128
        || s.grids.values().map(|g| g.map.costs.len()).sum::<usize>() > 16384
    {
        return Err("Navigation carving sample capacity/clock invalid".into());
    }
    let mut owners = BTreeSet::new();
    for (id, g) in &s.grids {
        if !validation::canonical_id(id)
            || g.obstacles.windows(2).any(|p| p[0].entity >= p[1].entity)
            || g.obstacles.iter().any(|o| !owners.insert(&o.entity))
            || g.source_hash != navigation_grid2d_source_hash(&g.map, &g.frame)?
            || g.excluded_cells != cells(g)?
        {
            return Err("Navigation carving sample is not canonical".into());
        }
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<NavigationObstacle2d>(NAVIGATION_OBSTACLE2D,json!({"requires":["engine.transform3d@1"],"entity_references":["/grid"],"description":"Explicit local XY obstacle rectangle projected into a sampled world AABB. Closes intersected grid cells before following; does not edit authored GridMap or imply physical collision. Up to128 obstacles,16 grids/16384 cells.","fields":{"grid":{"type":"entity_id","requires":[engine_features::GRID_MAP,engine_features::NAVIGATION_GRID2D]},"half_extents":"float2 0.001..1000","enabled":"boolean"}}),source)?;
    b.model_registry_mut().register_context_scene_validator(
        "engine.navigation_obstacle2d.scene@1",
        |context| {
            if !context.has_component(NAVIGATION_OBSTACLE2D) {
                return Vec::new();
            }
            let scene = context.scene();
            let mut errors = Vec::new();
            let mut count = 0;
            for (id, e) in &scene.entities {
                if let Some(v) = e.components.get(NAVIGATION_OBSTACLE2D) {
                    count += 1;
                    let result: Result<(), String> = (|| {
                        let s = NavigationObstacle2d::deserialize(v).map_err(|e| e.to_string())?;
                        source(&s)?;
                        bounds(scene_matrix(scene, id)?, s.half_extents)?;
                        let grid = scene.entities.get(&s.grid).ok_or("Missing obstacle grid")?;
                        if !grid.components.contains_key(engine_features::GRID_MAP)
                            || !grid
                                .components
                                .contains_key(engine_features::NAVIGATION_GRID2D)
                        {
                            return Err("Obstacle requires framed GridMap".into());
                        }
                        Ok(())
                    })();
                    if let Err(e) = result {
                        errors.push(engine_model::Diagnostic::new(
                            "navigation_obstacle2d",
                            format!("/entities/{id}"),
                            e,
                        ));
                    }
                }
            }
            if count > 128 {
                errors.push(engine_model::Diagnostic::new(
                    "navigation_obstacle2d",
                    "/entities",
                    "At most128 obstacles",
                ));
            }
            errors
        },
    )?;
    Ok(())
}
pub(super) fn install(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        NAVIGATION_CARVING2D,
        NavigationCarving2d::default(),
        validate,
    )?;
    b.register_resource_clock_fields::<NavigationCarving2d>(
        NAVIGATION_CARVING2D,
        ClockFields::new(&["/tick"]),
    )?;
    b.add_restore_validator(|w| {
        let s = w
            .resource::<NavigationCarving2d>()
            .ok_or("Missing carving frame")?;
        validate(s)?;
        if s.tick.is_some_and(|t| t >= w.tick()) {
            return Err("Carving must retain a completed pre-step observation".into());
        }
        Ok(())
    });
    Ok(())
}
pub(super) fn sample(w: &mut EngineWorld, tick: u64) -> Result<(), String> {
    if tick > MAX_TICK {
        return Err("Navigation carving sample capacity/clock invalid".into());
    }
    if !w.has_component_type::<NavigationObstacle2d>() {
        let carving = w
            .resource_mut::<NavigationCarving2d>()
            .ok_or("Missing carving resource")?;
        carving.tick = Some(tick);
        if !carving.grids.is_empty() {
            carving.grids.clear();
        }
        return Ok(());
    }
    let mut s = NavigationCarving2d {
        tick: Some(tick),
        ..Default::default()
    };
    let mut count = 0usize;
    for (id, policy) in w.iter::<NavigationObstacle2d>() {
        count += 1;
        if count > 128 {
            return Err("Too many navigation obstacles".into());
        }
        source(policy)?;
        if !policy.enabled {
            continue;
        }
        if !s.grids.contains_key(&policy.grid) {
            if s.grids.len() >= 16 {
                return Err("Navigation carving sample capacity/clock invalid".into());
            }
            let map = w
                .get::<GridMap>(&policy.grid)
                .ok_or("Obstacle grid missing")?;
            let frame = w
                .get::<NavigationGrid2d>(&policy.grid)
                .ok_or("Obstacle frame missing")?;
            s.grids.insert(
                policy.grid.clone(),
                NavigationCarvedGrid2d {
                    map: map.clone(),
                    frame: *frame,
                    source_hash: navigation_grid2d_source_hash(map, frame)?,
                    obstacles: Vec::new(),
                    excluded_cells: BTreeSet::new(),
                },
            );
        }
        let g = s.grids.get_mut(&policy.grid).unwrap();
        g.obstacles.push(NavigationObstacleSample2d {
            entity: id.to_owned(),
            bounds: bounds(w.world_matrix(id)?, policy.half_extents)?,
        });
    }
    if s.grids.values().map(|g| g.map.costs.len()).sum::<usize>() > 16384 {
        return Err("Navigation carving sample capacity/clock invalid".into());
    }
    for g in s.grids.values_mut() {
        g.excluded_cells = cells(g)?;
    }
    *w.resource_mut::<NavigationCarving2d>()
        .ok_or("Missing carving resource")? = s;
    Ok(())
}
pub(super) fn exclusions_cow_parts<'a>(
    w: &'a EngineWorld,
    grid: &str,
    excluded_cells: &'a BTreeSet<GridCell>,
) -> std::borrow::Cow<'a, BTreeSet<GridCell>> {
    if let Some(carving) = w.resource::<NavigationCarving2d>()
        && !carving.grids.is_empty()
        && let Some(g) = carving.grids.get(grid)
        && !g.excluded_cells.is_empty()
        && w.get::<GridMap>(grid) == Some(&g.map)
        && w.get::<NavigationGrid2d>(grid) == Some(&g.frame)
    {
        if excluded_cells.is_empty() {
            return std::borrow::Cow::Borrowed(&g.excluded_cells);
        }
        let mut excluded = excluded_cells.clone();
        excluded.extend(&g.excluded_cells);
        return std::borrow::Cow::Owned(excluded);
    }
    std::borrow::Cow::Borrowed(excluded_cells)
}

pub(super) fn exclusions_cow<'a>(
    w: &'a EngineWorld,
    a: &'a NavigationAgent2d,
) -> std::borrow::Cow<'a, BTreeSet<GridCell>> {
    exclusions_cow_parts(w, &a.grid, &a.excluded_cells)
}
