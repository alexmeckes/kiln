//! Deterministic, conservative navigation preparation from bounded planar patches.
//! A patch is source floor geometry; unlike NavigationRegion it is not pre-inset.
//! Blockers are supplied collision envelopes, not guessed from render meshes.
use crate::navigation::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const EPSILON: f32 = NAVIGATION_GEOMETRY_EPSILON;
const MAX_CUTS: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSurfacePatch {
    /// World X/Z rectangle of raw floor geometry.
    pub min: [f32; 2],
    pub max: [f32; 2],
    /// y = base + slope_x * (x - min.x) + slope_z * (z - min.z).
    pub elevation: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationBlocker {
    pub min: [f32; 3],
    pub max: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSurfaceRecipe {
    pub profile: NavigationQueryProfile,
    pub surfaces: BTreeMap<String, NavigationSurfacePatch>,
    pub blockers: BTreeMap<String, NavigationBlocker>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPreparation {
    pub mesh: NavigationMesh,
    pub bake: NavigationBake,
    pub input_surfaces: usize,
    pub input_blockers: usize,
    pub discarded_cells: usize,
}

#[derive(Clone, Copy)]
struct Rect {
    min: [f32; 2],
    max: [f32; 2],
}
impl NavigationSurfacePatch {
    fn height(&self, p: [f32; 2]) -> f32 {
        self.elevation[0]
            + self.elevation[1] * (p[0] - self.min[0])
            + self.elevation[2] * (p[1] - self.min[1])
    }
    fn point(&self, p: [f32; 2]) -> [f32; 3] {
        [p[0], self.height(p), p[1]]
    }
    fn rect(&self) -> Rect {
        Rect {
            min: self.min,
            max: self.max,
        }
    }
}
impl Rect {
    fn corners(self) -> [[f32; 2]; 4] {
        [
            self.min,
            [self.min[0], self.max[1]],
            self.max,
            [self.max[0], self.min[1]],
        ]
    }
    fn expand(self, radius: f32) -> Self {
        Self {
            min: self.min.map(|v| v - radius),
            max: self.max.map(|v| v + radius),
        }
    }
    fn intersection(self, other: Self) -> Option<Self> {
        let min = std::array::from_fn(|i| self.min[i].max(other.min[i]));
        let max = std::array::from_fn(|i| self.max[i].min(other.max[i]));
        (min[0] < max[0] && min[1] < max[1]).then_some(Self { min, max })
    }
}
fn error(code: &str, path: impl Into<String>, message: &str) -> NavigationError {
    NavigationError::new(code, path, message)
}
fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id)
}
pub(crate) fn stable_id(parts: impl Serialize) -> Result<String, NavigationError> {
    let bytes = engine_core::canonical_hash(&parts)
        .map_err(|_| error("navigation_recipe", "", "Cannot encode geometry identity"))?;
    let digest = Sha256::digest(bytes.as_bytes());
    let mut id: [u8; 16] = digest[..16].try_into().unwrap();
    id[6] = (id[6] & 15) | 80;
    id[8] = (id[8] & 63) | 128;
    Ok(uuid::Uuid::from_bytes(id).to_string())
}

/// Direct floor neighbors must actually meet at the same height. Connectivity
/// through a distant ramp does not certify clearance over an unrelated ledge.
fn neighbors(a: &NavigationSurfacePatch, b: &NavigationSurfacePatch) -> bool {
    if let Some(overlap) = a.rect().intersection(b.rect()) {
        return overlap
            .corners()
            .iter()
            .all(|p| (a.height(*p) - b.height(*p)).abs() <= EPSILON);
    }
    shared_edge(a.rect(), b.rect()).is_some_and(|edge| {
        edge.iter()
            .all(|p| (a.height(*p) - b.height(*p)).abs() <= EPSILON)
    })
}
fn shared_edge(a: Rect, b: Rect) -> Option<[[f32; 2]; 2]> {
    for axis in 0..2 {
        let other = 1 - axis;
        let edge = if a.max[axis] == b.min[axis] {
            a.max[axis]
        } else if b.max[axis] == a.min[axis] {
            a.min[axis]
        } else {
            continue;
        };
        let lo = a.min[other].max(b.min[other]);
        let hi = a.max[other].min(b.max[other]);
        if hi - lo > EPSILON {
            let mut p = [0.; 2];
            p[axis] = edge;
            p[other] = lo;
            let mut q = p;
            q[other] = hi;
            return Some([p, q]);
        }
    }
    None
}

/// Subtract floor coverage from the requested capsule envelope. This certifies
/// the whole rectangle, including holes, rather than merely testing its corners.
fn covered(rect: Rect, surfaces: &[&NavigationSurfacePatch]) -> bool {
    let mut remaining = vec![rect];
    for surface in surfaces {
        let mut next = Vec::new();
        for part in remaining {
            let Some(cut) = part.intersection(surface.rect()) else {
                next.push(part);
                continue;
            };
            for candidate in [
                Rect {
                    min: part.min,
                    max: [cut.min[0], part.max[1]],
                },
                Rect {
                    min: [cut.max[0], part.min[1]],
                    max: part.max,
                },
                Rect {
                    min: [cut.min[0], part.min[1]],
                    max: [cut.max[0], cut.min[1]],
                },
                Rect {
                    min: [cut.min[0], cut.max[1]],
                    max: [cut.max[0], part.max[1]],
                },
            ] {
                if candidate.max[0] - candidate.min[0] > EPSILON
                    && candidate.max[1] - candidate.min[1] > EPSILON
                {
                    next.push(candidate);
                }
            }
        }
        remaining = next;
        if remaining.is_empty() {
            return true;
        }
    }
    false
}
fn blocked(rect: Rect, surface: &NavigationSurfacePatch, recipe: &NavigationSurfaceRecipe) -> bool {
    let envelope = rect.expand(recipe.profile.radius);
    let heights = envelope.corners().map(|p| surface.height(p));
    let low = heights.into_iter().fold(f32::INFINITY, f32::min);
    let high = heights.into_iter().fold(f32::NEG_INFINITY, f32::max) + recipe.profile.height;
    recipe.blockers.values().any(|blocker| {
        let footprint = Rect {
            min: [blocker.min[0], blocker.min[2]],
            max: [blocker.max[0], blocker.max[2]],
        };
        envelope.intersection(footprint).is_some()
            && blocker.max[1] > low + EPSILON
            && blocker.min[1] < high - EPSILON
    })
}

/// Builds rectangular convex regions from planar floors, preserving matching
/// shared seams. Radius uses a conservative square X/Z envelope. Output is a
/// polygon/portal graph, independent of the coordinate partition used to build it.
pub fn prepare_navigation(
    recipe: &NavigationSurfaceRecipe,
) -> Result<NavigationPreparation, NavigationError> {
    let profile = recipe.profile;
    if !profile.radius.is_finite()
        || !(0.001..=100.).contains(&profile.radius)
        || !profile.height.is_finite()
        || !(0.002..=1000.).contains(&profile.height)
        || profile.height < 2. * profile.radius
        || !profile.max_slope_degrees.is_finite()
        || !(0. ..89.).contains(&profile.max_slope_degrees)
        || recipe.surfaces.is_empty()
        || recipe.surfaces.len() > 32
        || recipe.blockers.len() > 128
    {
        return Err(error(
            "navigation_recipe_bounds",
            "/recipe",
            "Requires 1..32 surfaces, at most 128 blockers and finite capsule dimensions/slope within bounds",
        ));
    }
    for (id, patch) in &recipe.surfaces {
        if !valid_id(id)
            || patch
                .min
                .iter()
                .chain(&patch.max)
                .chain(&patch.elevation)
                .any(|v| !v.is_finite() || v.abs() > 100_000.)
            || (0..2).any(|i| patch.max[i] <= patch.min[i])
            || patch
                .rect()
                .corners()
                .iter()
                .any(|p| patch.height(*p).abs() > 100_000.)
        {
            return Err(error(
                "navigation_surface",
                format!("/recipe/surfaces/{id}"),
                "Surface needs a canonical UUID and bounded positive rectangle/plane",
            ));
        }
        let slope = glam::Vec3::Y
            .angle_between(
                glam::Vec3::new(-patch.elevation[1], 1., -patch.elevation[2]).normalize(),
            )
            .to_degrees();
        if slope > profile.max_slope_degrees {
            return Err(error(
                "navigation_surface_slope",
                format!("/recipe/surfaces/{id}"),
                "Source slope exceeds the requested profile",
            ));
        }
    }
    for (id, blocker) in &recipe.blockers {
        if !valid_id(id)
            || blocker
                .min
                .iter()
                .chain(&blocker.max)
                .any(|v| !v.is_finite() || v.abs() > 100_000.)
            || (0..3).any(|i| blocker.max[i] <= blocker.min[i])
        {
            return Err(error(
                "navigation_blocker",
                format!("/recipe/blockers/{id}"),
                "Blocker needs a canonical UUID and finite positive volume",
            ));
        }
    }
    // Overlapping source floors of different heights are allowed (e.g. bridges).
    // Same-height overlap would emit overlapping navigation authority; reject it.
    let sources: Vec<_> = recipe.surfaces.values().collect();
    for (i, a) in sources.iter().enumerate() {
        for b in &sources[i + 1..] {
            if let Some(overlap) = a.rect().intersection(b.rect()) {
                let differences = overlap.corners().map(|p| a.height(p) - b.height(p));
                let minimum = differences.into_iter().fold(f32::INFINITY, f32::min);
                let maximum = differences.into_iter().fold(f32::NEG_INFINITY, f32::max);
                if minimum <= EPSILON && maximum >= -EPSILON {
                    return Err(error(
                        "navigation_surface_overlap",
                        "/recipe/surfaces",
                        "Source floors must not overlap or cross at the same height",
                    ));
                }
            }
        }
    }
    let mut mesh = NavigationMesh {
        links: Default::default(),
        regions: BTreeMap::new(),
        portals: BTreeMap::new(),
    };
    let mut rectangles = Vec::new();
    let mut discarded_cells = 0;
    let mut examined_cells = 0;
    for (source_id, surface) in &recipe.surfaces {
        let neighborhood: Vec<_> = sources
            .iter()
            .copied()
            .filter(|other| neighbors(surface, other))
            .collect();
        let mut cuts = [
            vec![surface.min[0], surface.max[0]],
            vec![surface.min[1], surface.max[1]],
        ];
        for (axis, axis_cuts) in cuts.iter_mut().enumerate() {
            for other in &sources {
                for v in [other.min[axis], other.max[axis]] {
                    axis_cuts.extend([v - profile.radius, v, v + profile.radius]);
                }
            }
            for blocker in recipe.blockers.values() {
                let coordinate = if axis == 0 { 0 } else { 2 };
                axis_cuts.extend([
                    blocker.min[coordinate] - profile.radius,
                    blocker.max[coordinate] + profile.radius,
                ]);
            }
            axis_cuts.retain(|v| *v >= surface.min[axis] && *v <= surface.max[axis]);
            axis_cuts.sort_by(f32::total_cmp);
            axis_cuts.dedup();
            if axis_cuts.len() > MAX_CUTS {
                return Err(error(
                    "navigation_partition_budget",
                    "/recipe",
                    "At most 256 coordinate cuts per axis per source surface",
                ));
            }
        }
        let width = cuts[0].len() - 1;
        let depth = cuts[1].len() - 1;
        examined_cells += width * depth;
        if examined_cells > 65_536 {
            return Err(error(
                "navigation_partition_budget",
                "/recipe",
                "At most 65536 total partition cells per preparation",
            ));
        }
        let mut cells = vec![false; width * depth];
        for z in 0..depth {
            for x in 0..width {
                let rect = Rect {
                    min: [cuts[0][x], cuts[1][z]],
                    max: [cuts[0][x + 1], cuts[1][z + 1]],
                };
                let admitted = rect.max[0] - rect.min[0] > EPSILON
                    && rect.max[1] - rect.min[1] > EPSILON
                    && covered(rect.expand(profile.radius), &neighborhood)
                    && !blocked(rect, surface, recipe);
                cells[z * width + x] = admitted;
                if !admitted {
                    discarded_cells += 1;
                }
            }
        }
        // Fixed X-first greedy merging keeps topology and stable IDs deterministic.
        for z in 0..depth {
            for x in 0..width {
                if !cells[z * width + x] {
                    continue;
                }
                let mut right = x + 1;
                while right < width && cells[z * width + right] {
                    right += 1;
                }
                let mut bottom = z + 1;
                while bottom < depth && (x..right).all(|column| cells[bottom * width + column]) {
                    bottom += 1;
                }
                for row in z..bottom {
                    for column in x..right {
                        cells[row * width + column] = false;
                    }
                }
                let rect = Rect {
                    min: [cuts[0][x], cuts[1][z]],
                    max: [cuts[0][right], cuts[1][bottom]],
                };
                let vertices: Vec<_> = rect.corners().map(|p| surface.point(p)).into();
                let id = stable_id(("navigation.region.v1", source_id, &vertices))?;
                mesh.regions.insert(
                    id.clone(),
                    NavigationRegion {
                        vertices,
                        clearance: NavigationClearance {
                            radius: profile.radius,
                            height: profile.height,
                        },
                    },
                );
                rectangles.push((id, rect, surface));
                if rectangles.len() > MAX_NAVIGATION_REGIONS {
                    return Err(error(
                        "navigation_region_budget",
                        "/recipe",
                        "Prepared mesh exceeds 512 regions",
                    ));
                }
            }
        }
    }
    for (i, (a_id, a, a_plane)) in rectangles.iter().enumerate() {
        for (b_id, b, b_plane) in &rectangles[i + 1..] {
            let Some(edge) = shared_edge(*a, *b) else {
                continue;
            };
            if !edge
                .iter()
                .all(|p| (a_plane.height(*p) - b_plane.height(*p)).abs() <= EPSILON)
            {
                continue;
            }
            let endpoints = edge.map(|p| a_plane.point(p));
            let id = stable_id(("navigation.portal.v1", a_id, b_id, endpoints))?;
            mesh.portals.insert(
                id,
                NavigationPortal {
                    from: a_id.clone(),
                    to: b_id.clone(),
                    endpoints,
                    bidirectional: true,
                },
            );
            if mesh.portals.len() > MAX_NAVIGATION_PORTALS {
                return Err(error(
                    "navigation_portal_budget",
                    "/recipe",
                    "Prepared mesh exceeds 1024 portals",
                ));
            }
        }
    }
    let bake = bake_navigation(&mesh)?;
    Ok(NavigationPreparation {
        mesh,
        bake,
        input_surfaces: recipe.surfaces.len(),
        input_blockers: recipe.blockers.len(),
        discarded_cells,
    })
}
