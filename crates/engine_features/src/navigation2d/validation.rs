use super::*;
use engine_model::{Diagnostic, Scene};

pub(super) fn validate_point(point: [f32; 2]) -> Result<(), String> {
    if point
        .iter()
        .any(|v| !v.is_finite() || v.abs() > NAVIGATION_WORLD_LIMIT2D)
    {
        return Err("Navigation2D coordinates must be finite and within +/-100000 metres".into());
    }
    Ok(())
}

pub fn validate_navigation_grid2d(frame: &NavigationGrid2d) -> Result<(), String> {
    validate_point(frame.origin)?;
    if frame
        .cell_size
        .iter()
        .any(|size| !size.is_finite() || !(0.01..=1000.).contains(size))
    {
        return Err(
            "Navigation2D cell_size axes must be finite and within 0.01..1000 metres".into(),
        );
    }
    Ok(())
}

pub fn validate_navigation_profile2d(profile: &NavigationProfile2d) -> Result<(), String> {
    if !profile.radius.is_finite()
        || !(0.001..=1000.).contains(&profile.radius)
        || !profile.skin_width.is_finite()
        || !(0. ..=0.2).contains(&profile.skin_width)
    {
        return Err(
            "Navigation2D profile needs radius 0.001..1000 and skin_width 0..0.2 metres".into(),
        );
    }
    Ok(())
}

pub fn validate_navigation_query2d(query: &NavigationQuery2d) -> Result<(), String> {
    validate_point(query.start)?;
    validate_point(query.goal)?;
    validate_navigation_profile2d(&query.profile)?;
    validate_cost(query.max_cost)?;
    if query.excluded_cells.len() > MAX_NAVIGATION_CELLS2D {
        return Err("Navigation2D exclusions exceed 16384 cells".into());
    }
    Ok(())
}

pub(super) fn validate_cost(max_cost: u32) -> Result<(), String> {
    if max_cost > MAX_NAVIGATION_COST2D {
        return Err("Navigation2D max_cost must be within 0..16384000".into());
    }
    Ok(())
}

pub(super) fn axis_center(frame: &NavigationGrid2d, axis: usize, index: u16) -> f32 {
    (f64::from(frame.origin[axis]) + (f64::from(index) + 0.5) * f64::from(frame.cell_size[axis]))
        as f32
}

pub fn validate_navigation_source2d(map: &GridMap, frame: &NavigationGrid2d) -> Result<(), String> {
    crate::validate_grid(map)?;
    validate_navigation_grid2d(frame)?;
    for (axis, count) in [map.width, map.height].into_iter().enumerate() {
        let origin = f64::from(frame.origin[axis]);
        let size = f64::from(frame.cell_size[axis]);
        let maximum = origin + size * f64::from(count);
        if maximum > f64::from(NAVIGATION_WORLD_LIMIT2D) {
            return Err("Navigation2D complete frame must remain within +/-100000 metres".into());
        }
        for index in 0..count {
            let minimum = origin + f64::from(index) * size;
            let maximum = origin + f64::from(index + 1) * size;
            let center = f64::from(axis_center(frame, axis, index));
            if center <= minimum || center >= maximum {
                return Err("Navigation2D cell centers must remain strictly inside their cells after f32 rounding".into());
            }
        }
    }
    Ok(())
}

static NAVIGATION_GRID2D_SOURCE_HASH_CACHE: crate::SourceHashCache<(GridMap, NavigationGrid2d)> =
    crate::SourceHashCache::new();

/// Canonical source identity excludes query policy, but includes all cell weights
/// and the explicit frame. Entity transforms and unrelated components are absent.
pub fn navigation_grid2d_source_hash(
    map: &GridMap,
    frame: &NavigationGrid2d,
) -> Result<String, String> {
    NAVIGATION_GRID2D_SOURCE_HASH_CACHE.get_or_compute(
        &(map, frame),
        |cached, (m, f)| cached.0 == **m && cached.1 == **f,
        |(m, f)| ((*m).clone(), **f),
        |(m, f)| {
            validate_navigation_source2d(m, f)?;
            engine_core::canonical_hash(&(m, f))
        },
    )
}

pub(super) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut count = 0;
    let mut cells = 0;
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(NAVIGATION_GRID2D) else {
            continue;
        };
        count += 1;
        let result = (|| {
            let frame = NavigationGrid2d::deserialize(value).map_err(|e| e.to_string())?;
            let map = GridMap::deserialize(
                entity
                    .components
                    .get(crate::GRID_MAP)
                    .ok_or("Navigation2D frame requires GridMap on the same entity")?,
            )
            .map_err(|e| e.to_string())?;
            cells += map.costs.len();
            validate_navigation_source2d(&map, &frame)
        })();
        if let Err(error) = result {
            errors.push(Diagnostic::new(
                "navigation2d_source",
                format!("/entities/{id}/components/{NAVIGATION_GRID2D}"),
                error,
            ));
        }
    }
    if count > MAX_NAVIGATION_GRIDS2D || cells > MAX_NAVIGATION_CELLS2D {
        errors.push(Diagnostic::new(
            "navigation2d_capacity",
            "/entities",
            "Navigation2D permits at most 16 grids and 16384 total cells",
        ));
    }
    errors
}
