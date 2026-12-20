//! Explicit dynamic navigation obstacles. Whole-region closure is conservative;
//! neither moving colliders nor render meshes silently mutate a navigation mesh.
use super::*;
use glam::Vec3;
pub const NAVIGATION_OBSTACLE: &str = "engine.navigation_obstacle@1";
pub const MAX_NAVIGATION_OBSTACLES: usize = 128;
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacle {
    pub mesh: String,
    pub half_extents: [f32; 3],
    pub enabled: bool,
    /// Opt-in bounded subtraction; false retains whole-region closure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub carve: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacleSample {
    pub entity: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub carve: bool,
    pub min: [f32; 3],
    pub max: [f32; 3],
}
fn validate(value: &NavigationObstacle) -> Result<(), String> {
    if !canonical_id(&value.mesh)
        || !value
            .half_extents
            .iter()
            .all(|v| v.is_finite() && (0.001..=1000.).contains(v))
    {
        return Err("Navigation obstacle requires mesh UUID and half-extents 0.001..1000".into());
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<NavigationObstacle>(
        NAVIGATION_OBSTACLE,
        json!({
            "requires": ["engine.transform3d@1"],
            "entity_references": ["/mesh"],
            "description": "Explicit transformed box that conservatively closes intersecting navigation regions. Radius/height expansion is applied per agent; no implicit collision-to-mesh edits.",
            "fields": {
                "mesh": {"type": "entity_id", "requires": [NAVIGATION_MESH]},
                "half_extents": "float3, 0.001..1000",
                "enabled": "boolean",
                "carve": "boolean, default false; subtract radius-expanded world AABB, preserving surviving corridors"
            }
        }),
        validate,
    )?;
    Ok(())
}
pub(super) fn sample(
    world: &EngineWorld,
    mesh: &str,
) -> Result<Vec<NavigationObstacleSample>, String> {
    if !world.has_component_type::<NavigationObstacle>() {
        return Ok(Vec::new());
    }
    let mut count = 0usize;
    let mut samples = Vec::new();
    for (id, obstacle) in world.iter::<NavigationObstacle>() {
        count += 1;
        if count > MAX_NAVIGATION_OBSTACLES {
            return Err("Navigation supports at most 128 dynamic obstacles".into());
        }
        validate(obstacle)?;
        if !obstacle.enabled || obstacle.mesh != mesh {
            continue;
        }
        let matrix = world.world_matrix(id)?;
        let extents = Vec3::from_array(obstacle.half_extents);
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                for z in [-1., 1.] {
                    let point = matrix.transform_point3(extents * Vec3::new(x, y, z));
                    min = min.min(point);
                    max = max.max(point);
                }
            }
        }
        samples.push(NavigationObstacleSample {
            entity: id.to_owned(),
            carve: obstacle.carve,
            min: min.to_array(),
            max: max.to_array(),
        });
    }
    Ok(samples)
}
pub(super) fn closures(
    bake: &NavigationBake,
    profile: NavigationQueryProfile,
    samples: &[NavigationObstacleSample],
) -> Result<BTreeSet<String>, String> {
    if samples.len() > MAX_NAVIGATION_OBSTACLES
        || !samples.windows(2).all(|p| p[0].entity < p[1].entity)
    {
        return Err("Navigation obstacle samples exceed capacity or UUID order".into());
    }
    for sample in samples {
        if !canonical_id(&sample.entity)
            || !(0..3).all(|i| {
                sample.min[i].is_finite()
                    && sample.max[i].is_finite()
                    && sample.min[i].abs() <= 100000.
                    && sample.max[i].abs() <= 100000.
                    && sample.min[i] < sample.max[i]
            })
        {
            return Err("Navigation obstacle sampled bounds invalid".into());
        }
    }
    let mut excluded = BTreeSet::new();
    for (id, region) in &bake.regions {
        let min = region
            .vertices
            .iter()
            .map(|v| Vec3::from_array(*v))
            .fold(Vec3::splat(f32::INFINITY), Vec3::min);
        let max = region
            .vertices
            .iter()
            .map(|v| Vec3::from_array(*v))
            .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
        if samples.iter().any(|s| {
            !s.carve
                && min.x - profile.radius < s.max[0]
                && max.x + profile.radius > s.min[0]
                && min.z - profile.radius < s.max[2]
                && max.z + profile.radius > s.min[2]
                && min.y + 0.0001 < s.max[1]
                && max.y + profile.height > s.min[1]
        }) {
            excluded.insert(id.clone());
        }
    }
    Ok(excluded)
}

/// Reconstruct derived geometry from producer-owned samples, never current live
/// obstacle state during restore. Original region/link exclusions remain policy.
pub(super) fn effective(
    prepared: &Arc<PreparedNavigation>,
    profile: NavigationQueryProfile,
    samples: &[NavigationObstacleSample],
    excluded_regions: &BTreeSet<String>,
    excluded_links: &BTreeSet<String>,
) -> Result<PreparedNavigationWithExclusions, String> {
    let source = prepared.bake();
    let closed = closures(source, profile, samples)?;
    if excluded_regions
        .iter()
        .any(|id| !source.regions.contains_key(id))
        || excluded_links
            .iter()
            .any(|id| !source.links.contains_key(id))
    {
        return Err("Navigation exclusions must name original regions/links".into());
    }
    let boxes: Vec<_> = samples
        .iter()
        .filter(|s| s.carve)
        .map(|s| engine_features::NavigationCarveBox {
            min: s.min,
            max: s.max,
        })
        .collect();
    if boxes.is_empty() {
        return Ok((
            Arc::clone(prepared),
            closed.union(excluded_regions).cloned().collect(),
            excluded_links.clone(),
        ));
    }
    let result = prepared.carve(profile, &boxes).map_err(|e| e.to_string())?;
    let Some(bake) = result.bake else {
        // Fully carved worlds have no eligible floor. Keep a valid immutable
        // source bake and close every region instead of inventing a dummy floor.
        return Ok((
            Arc::clone(prepared),
            source.regions.keys().cloned().collect(),
            excluded_links.clone(),
        ));
    };
    let excluded = closed
        .union(excluded_regions)
        .flat_map(|id| result.descendants[id].iter().cloned())
        .collect();
    let links = excluded_links
        .intersection(&bake.links.keys().cloned().collect())
        .cloned()
        .collect();
    Ok((
        Arc::new(PreparedNavigation::from_bake(bake).map_err(|e| e.to_string())?),
        excluded,
        links,
    ))
}
