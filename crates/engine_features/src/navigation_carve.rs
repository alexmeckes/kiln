//! Bounded, deterministic subtraction from immutable capsule-center surfaces.
use super::*;
use geometry::{error, inside, point, validate_baked_input};
use glam::Vec3;

/// World AABB. The caller explicitly samples collision or authored obstacle data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarveBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCarve {
    /// None means all walkable surfaces were removed, not a failed operation.
    pub bake: Option<NavigationBake>,
    pub descendants: BTreeMap<String, BTreeSet<String>>,
    pub removed_links: BTreeSet<String>,
}
const EPS: f32 = NAVIGATION_GEOMETRY_EPSILON;
fn id(value: impl Serialize) -> Result<String, NavigationError> {
    crate::navigation_prepare::stable_id(value)
}
fn clean(mut polygon: Vec<Vec3>) -> Vec<Vec3> {
    loop {
        if polygon.len() < 3 {
            return Vec::new();
        }
        let remove = (0..polygon.len()).find(|&i| {
            let a = polygon[i] - polygon[(i + polygon.len() - 1) % polygon.len()];
            let b = polygon[(i + 1) % polygon.len()] - polygon[i];
            let a_len = a.length();
            let b_len = b.length();
            a_len <= EPS || b_len <= EPS || a.cross(b).length() <= EPS * (a_len + b_len)
        });
        if let Some(i) = remove {
            polygon.remove(i);
        } else {
            return polygon;
        }
    }
}
fn clip(polygon: &[Vec3], axis: usize, plane: f32, positive: bool) -> Vec<Vec3> {
    if polygon.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let sign = if positive { 1. } else { -1. };
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let da = sign * (a[axis] - plane);
        let db = sign * (b[axis] - plane);
        if da >= 0. {
            result.push(a);
        }
        if (da >= 0.) != (db >= 0.) {
            let mut p = a + (b - a) * (da / (da - db));
            p[axis] = plane;
            result.push(p);
        }
    }
    clean(result)
}
fn subtract(polygon: Vec<Vec3>, bounds: &NavigationCarveBox, radius: f32) -> Vec<Vec<Vec3>> {
    let planes = [
        (0, bounds.min[0] - radius, true),
        (0, bounds.max[0] + radius, false),
        (2, bounds.min[2] - radius, true),
        (2, bounds.max[2] + radius, false),
    ];
    // Test the complete intersection first: a remote obstacle must not fragment
    // a polygon just because an infinite clipping plane crosses it.
    let mut intersection = polygon.clone();
    for (axis, plane, positive) in planes {
        intersection = clip(&intersection, axis, plane, positive);
    }
    if intersection.is_empty() {
        return vec![polygon];
    }
    let mut remaining = polygon;
    let mut outside = Vec::new();
    for (axis, plane, positive) in planes {
        let piece = clip(&remaining, axis, plane, !positive);
        if !piece.is_empty() {
            outside.push(piece);
        }
        remaining = clip(&remaining, axis, plane, positive);
    }
    outside
}
fn overlap(a: [Vec3; 2], b: [Vec3; 2]) -> Option<[Vec3; 2]> {
    let delta = a[1] - a[0];
    let length = delta.length();
    if length <= EPS {
        return None;
    }
    let direction = delta / length;
    if b.iter()
        .any(|p| (*p - a[0]).cross(direction).length() > EPS)
    {
        return None;
    }
    let t = b.map(|p| (p - a[0]).dot(direction));
    let low = 0f32.max(t[0].min(t[1]));
    let high = length.min(t[0].max(t[1]));
    (high - low > EPS).then(|| [a[0] + direction * low, a[0] + direction * high])
}
fn edges(region: &NavigationRegion) -> impl Iterator<Item = [Vec3; 2]> + '_ {
    region.vertices.iter().enumerate().map(|(i, a)| {
        [
            Vec3::from_array(*a),
            Vec3::from_array(region.vertices[(i + 1) % region.vertices.len()]),
        ]
    })
}
/// Carve at most 128 boxes. Result remains within the ordinary 512-region and
/// 1024-portal budgets. No partial result is returned on capacity/admission errors.
/// Vertical overlap is conservative on slopes; XZ boxes expand by capsule radius.
/// Original inter-region connectivity and portal direction are never invented.
pub fn carve_navigation(
    source: &NavigationBake,
    profile: NavigationQueryProfile,
    boxes: &[NavigationCarveBox],
) -> Result<NavigationCarve, NavigationError> {
    validate_baked_input(source)?;
    carve_prepared(source, profile, boxes)
}

pub(super) fn carve_prepared(
    source: &NavigationBake,
    profile: NavigationQueryProfile,
    boxes: &[NavigationCarveBox],
) -> Result<NavigationCarve, NavigationError> {
    geometry::clearance(NavigationClearance {
        radius: profile.radius,
        height: profile.height,
    })?;
    if !profile.max_slope_degrees.is_finite()
        || !(0. ..=89.).contains(&profile.max_slope_degrees)
        || boxes.len() > 128
    {
        return Err(error(
            "carve_bounds",
            "",
            "Carving requires a valid profile and at most 128 boxes",
        ));
    }
    for b in boxes {
        point(b.min)?;
        point(b.max)?;
        if !(0..3).all(|i| b.min[i] < b.max[i]) {
            return Err(error(
                "carve_bounds",
                "",
                "Carve boxes need strictly increasing bounds",
            ));
        }
    }
    let mut mesh = NavigationMesh {
        regions: BTreeMap::new(),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    let mut descendants = BTreeMap::new();
    for (source_id, region) in &source.regions {
        let mut pieces = vec![
            region
                .vertices
                .iter()
                .copied()
                .map(Vec3::from_array)
                .collect::<Vec<_>>(),
        ];
        for b in boxes {
            let box_min_x = b.min[0] - profile.radius;
            let box_max_x = b.max[0] + profile.radius;
            let box_min_z = b.min[2] - profile.radius;
            let box_max_z = b.max[2] + profile.radius;
            let mut next = Vec::with_capacity(pieces.len());
            for piece in pieces {
                let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY);
                for p in &piece {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    low = low.min(p.y);
                    high = high.max(p.y);
                    min_z = min_z.min(p.z);
                    max_z = max_z.max(p.z);
                }
                if low + EPS < b.max[1]
                    && high + profile.height > b.min[1]
                    && max_x >= box_min_x
                    && min_x <= box_max_x
                    && max_z >= box_min_z
                    && min_z <= box_max_z
                {
                    next.extend(subtract(piece, b, profile.radius));
                } else {
                    next.push(piece);
                }
                if next.len() + mesh.regions.len() > MAX_NAVIGATION_REGIONS {
                    return Err(error(
                        "carve_capacity",
                        "",
                        "Carved region capacity exceeded",
                    ));
                }
            }
            pieces = next;
        }
        let unchanged = pieces.len() == 1
            && pieces[0].len() == region.vertices.len()
            && pieces[0]
                .iter()
                .zip(&region.vertices)
                .all(|(p, v)| p.to_array() == *v);
        let mut children = BTreeSet::new();
        for piece in pieces {
            let vertices: Vec<_> = piece.into_iter().map(|p| p.to_array()).collect();
            let child = if unchanged {
                source_id.clone()
            } else {
                id(("carve-region-v1", source_id, &vertices))?
            };
            // A carved envelope only certifies the dimensions it was prepared for.
            // Preserve uncut regions so remote obstacles do not churn route IDs.
            let clearance = if unchanged {
                region.clearance
            } else {
                NavigationClearance {
                    radius: region.clearance.radius.min(profile.radius),
                    height: region.clearance.height.min(profile.height),
                }
            };
            mesh.regions.insert(
                child.clone(),
                NavigationRegion {
                    vertices,
                    clearance,
                },
            );
            children.insert(child);
        }
        descendants.insert(source_id.clone(), children);
    }
    // Pairwise work is bounded by 512 regions * 16 edges. Only sibling fragments
    // get implicit portals; cross-source connections clip the original portals.
    for children in descendants.values() {
        let children: Vec<_> = children.iter().collect();
        for (i, a) in children.iter().enumerate() {
            for b in &children[i + 1..] {
                for ea in edges(&mesh.regions[*a]) {
                    for eb in edges(&mesh.regions[*b]) {
                        if let Some(endpoints) = overlap(ea, eb) {
                            let portal = NavigationPortal {
                                from: (*a).clone(),
                                to: (*b).clone(),
                                endpoints: endpoints.map(|p| p.to_array()),
                                bidirectional: true,
                            };
                            mesh.portals
                                .insert(id(("carve-internal-v1", &portal))?, portal);
                        }
                    }
                }
            }
        }
    }
    for (portal_id, portal) in &source.portals {
        let portal_seg = portal.endpoints.map(Vec3::from_array);
        for a in &descendants[&portal.from] {
            for b in &descendants[&portal.to] {
                for ea in edges(&mesh.regions[a]) {
                    for eb in edges(&mesh.regions[b]) {
                        if let Some(endpoints) =
                            overlap(ea, eb).and_then(|s| overlap(portal_seg, s))
                        {
                            let result = NavigationPortal {
                                from: a.clone(),
                                to: b.clone(),
                                endpoints: endpoints.map(|p| p.to_array()),
                                bidirectional: portal.bidirectional,
                            };
                            let key = if &result == portal {
                                portal_id.clone()
                            } else {
                                id(("carve-portal-v1", portal_id, &result))?
                            };
                            mesh.portals.insert(key, result);
                        }
                    }
                }
            }
        }
    }
    if mesh.portals.len() > MAX_NAVIGATION_PORTALS {
        return Err(error(
            "carve_capacity",
            "",
            "Carved portal capacity exceeded",
        ));
    }
    let mut removed_links = BTreeSet::new();
    // Admit geometry before resolving links, so inside tests use validated normals.
    let mut bake = if mesh.regions.is_empty() {
        None
    } else {
        Some(bake_navigation(&mesh)?)
    };
    if let Some(geometry) = &bake {
        for (link_id, link) in &source.links {
            let anchor = |parent: &str, p: [f32; 3]| {
                descendants[parent]
                    .iter()
                    .find(|id| inside(&geometry.regions[*id], Vec3::from_array(p)))
                    .cloned()
            };
            if let (Some(from), Some(to)) =
                (anchor(&link.from, link.entry), anchor(&link.to, link.exit))
            {
                let mut link = link.clone();
                link.clearance.radius = link
                    .clearance
                    .radius
                    .min(mesh.regions[&from].clearance.radius)
                    .min(mesh.regions[&to].clearance.radius);
                link.clearance.height = link
                    .clearance
                    .height
                    .min(mesh.regions[&from].clearance.height)
                    .min(mesh.regions[&to].clearance.height);
                link.from = from;
                link.to = to;
                mesh.links.insert(link_id.clone(), link);
            } else {
                removed_links.insert(link_id.clone());
            }
        }
        if !mesh.links.is_empty() {
            bake = Some(bake_navigation(&mesh)?);
        }
    } else {
        removed_links.extend(source.links.keys().cloned());
    }
    Ok(NavigationCarve {
        bake,
        descendants,
        removed_links,
    })
}
