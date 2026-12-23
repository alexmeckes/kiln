//! Admission and immutable derived geometry. Queries recheck serialized bakes.
use super::*;
use glam::Vec3;

pub(super) fn error(code: &str, path: impl Into<String>, message: &str) -> NavigationError {
    NavigationError::new(code, path, message)
}
pub(super) fn valid_id(id: &str) -> bool {
    engine_model::is_canonical_uuid(id)
}
pub(super) fn point(value: [f32; 3]) -> Result<Vec3, NavigationError> {
    let point = Vec3::from_array(value);
    if !point.is_finite() || point.abs().max_element() > 100000. {
        return Err(error(
            "point_bounds",
            "",
            "World points must be finite and within +/-100000 metres",
        ));
    }
    Ok(point)
}
pub(super) fn clearance(value: NavigationClearance) -> Result<(), NavigationError> {
    if !value.radius.is_finite()
        || !(0.001..=1000.).contains(&value.radius)
        || !value.height.is_finite()
        || !(0.002..=2000.).contains(&value.height)
        || value.height < value.radius * 2.
    {
        return Err(error(
            "clearance_bounds",
            "",
            "Capsule radius must be 0.001..1000 and total height 2*radius..2000 metres",
        ));
    }
    Ok(())
}
pub(super) fn edge_distance(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    (point - closest_edge(point, a, b)).length()
}
pub(super) fn closest_edge(point: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let direction = b - a;
    let t = ((point - a).dot(direction) / direction.length_squared()).clamp(0., 1.);
    a + direction * t
}
pub(super) fn inside(region: &NavigationBakedRegion, point: Vec3) -> bool {
    inside_polygon(&region.vertices, Vec3::from_array(region.normal), point)
}

fn inside_polygon(vertices: &[[f32; 3]], normal: Vec3, point: Vec3) -> bool {
    vertices.iter().enumerate().all(|(i, a)| {
        let a = Vec3::from_array(*a);
        let b = Vec3::from_array(vertices[(i + 1) % vertices.len()]);
        (b - a).cross(point - a).dot(normal) >= -NAVIGATION_GEOMETRY_EPSILON * (b - a).length()
    })
}

fn plane_cross(vertices: &[[f32; 3]]) -> Vec3 {
    let [a, b, c] = [vertices[0], vertices[1], vertices[2]].map(Vec3::from_array);
    (b - a).cross(c - b)
}

fn validate_region(value: &NavigationRegion, id: &str) -> Result<Vec3, NavigationError> {
    if !(3..=MAX_NAVIGATION_VERTICES).contains(&value.vertices.len()) {
        return Err(error(
            "vertex_budget",
            format!("/regions/{id}"),
            "Each region needs 3..16 convex polygon vertices",
        ));
    }
    clearance(value.clearance).map_err(|mut e| {
        e.path = format!("/regions/{id}/clearance");
        e
    })?;
    let mut scratch = [Vec3::ZERO; MAX_NAVIGATION_VERTICES];
    let points = &mut scratch[..value.vertices.len()];
    for (i, vertex) in value.vertices.iter().enumerate() {
        points[i] = point(*vertex).map_err(|mut e| {
            e.path = format!("/regions/{id}/vertices/{i}");
            e
        })?;
    }
    let cross = plane_cross(&value.vertices);
    if !cross.is_finite() || cross.length_squared() <= NAVIGATION_GEOMETRY_EPSILON.powi(4) {
        return Err(error(
            "degenerate_region",
            format!("/regions/{id}"),
            "Consecutive polygon vertices must define a nonzero plane",
        ));
    }
    let normal = cross.normalize();
    if normal.y <= 0.00001 {
        return Err(error(
            "region_winding",
            format!("/regions/{id}"),
            "Regions must be upward-wound floor surfaces, not vertical walls",
        ));
    }
    for (i, p) in points.iter().enumerate() {
        if ((*p - points[0]).dot(normal)).abs() > NAVIGATION_GEOMETRY_EPSILON {
            return Err(error(
                "nonplanar_region",
                format!("/regions/{id}/vertices/{i}"),
                "Polygon exceeds 0.0001 metre coplanarity tolerance",
            ));
        }
        let next = points[(i + 1) % points.len()];
        let after = points[(i + 2) % points.len()];
        let edge = next - *p;
        let edge_len = edge.length();
        if edge_len <= NAVIGATION_GEOMETRY_EPSILON
            || edge.cross(after - next).dot(normal) <= NAVIGATION_GEOMETRY_EPSILON.powi(2)
        {
            return Err(error(
                "nonconvex_region",
                format!("/regions/{id}"),
                "Polygon must be strictly convex with distinct noncollinear vertices",
            ));
        }
        // Every other vertex must lie on the interior side of every directed edge.
        // This also rejects self-intersecting polygons with locally positive turns.
        let neg_eps_len = -NAVIGATION_GEOMETRY_EPSILON * edge_len;
        if points
            .iter()
            .any(|q| edge.cross(*q - *p).dot(normal) < neg_eps_len)
        {
            return Err(error(
                "nonconvex_region",
                format!("/regions/{id}"),
                "Polygon edges must bound a convex interior",
            ));
        }
    }
    Ok(normal)
}

fn boundary_segment(region: &NavigationRegion, endpoints: [Vec3; 2]) -> bool {
    region.vertices.iter().enumerate().any(|(i, a)| {
        let a = Vec3::from_array(*a);
        let b = Vec3::from_array(region.vertices[(i + 1) % region.vertices.len()]);
        endpoints
            .iter()
            .all(|p| edge_distance(*p, a, b) <= NAVIGATION_GEOMETRY_EPSILON)
    })
}
fn centroid(region: &NavigationRegion) -> Vec3 {
    region
        .vertices
        .iter()
        .map(|p| Vec3::from_array(*p))
        .sum::<Vec3>()
        / region.vertices.len() as f32
}
fn validate_portal(
    portal: &NavigationPortal,
    regions: &BTreeMap<String, NavigationRegion>,
    id: &str,
) -> Result<(), NavigationError> {
    if portal.from == portal.to {
        return Err(error(
            "portal_reference",
            format!("/portals/{id}"),
            "Portal endpoints must name distinct regions",
        ));
    }
    let from = regions.get(&portal.from).ok_or_else(|| {
        error(
            "portal_reference",
            format!("/portals/{id}/from"),
            "Unknown region",
        )
    })?;
    let to = regions.get(&portal.to).ok_or_else(|| {
        error(
            "portal_reference",
            format!("/portals/{id}/to"),
            "Unknown region",
        )
    })?;
    let endpoints = [point(portal.endpoints[0])?, point(portal.endpoints[1])?];
    let edge = endpoints[1] - endpoints[0];
    if edge.length() <= NAVIGATION_GEOMETRY_EPSILON
        || edge.x * edge.x + edge.z * edge.z <= NAVIGATION_GEOMETRY_EPSILON.powi(2)
    {
        return Err(error(
            "portal_degenerate",
            format!("/portals/{id}"),
            "Portal requires a nonzero shared floor boundary segment",
        ));
    }
    if !boundary_segment(from, endpoints) || !boundary_segment(to, endpoints) {
        return Err(error(
            "portal_boundary",
            format!("/portals/{id}"),
            "Both portal endpoints must lie on the same boundary edge of both regions; gaps are unsupported",
        ));
    }
    let side = |p: Vec3| edge.x * (p.z - endpoints[0].z) - edge.z * (p.x - endpoints[0].x);
    if side(centroid(from)) * side(centroid(to)) >= 0. {
        return Err(error(
            "portal_overlap",
            format!("/portals/{id}"),
            "Connected floor regions must lie on opposite sides of their shared boundary in XZ",
        ));
    }
    Ok(())
}

fn validate_link(
    link: &NavigationLink,
    regions: &BTreeMap<String, NavigationRegion>,
    id: &str,
) -> Result<(), NavigationError> {
    clearance(link.clearance)?;
    if link.from == link.to
        || !link.extra_cost.is_finite()
        || !(0. ..=100000.).contains(&link.extra_cost)
    {
        return Err(error(
            "link_bounds",
            format!("/links/{id}"),
            "Links need distinct regions and finite nonnegative cost <=100000",
        ));
    }
    for (name, region_id, anchor) in [
        ("entry", &link.from, link.entry),
        ("exit", &link.to, link.exit),
    ] {
        let region = regions.get(region_id).ok_or_else(|| {
            error(
                "link_reference",
                format!("/links/{id}"),
                "Link names unknown region",
            )
        })?;
        let anchor = point(anchor)?;
        // All regions were admitted first. Recompute this plane only for
        // actual link endpoints, with the exact arithmetic used by the bake.
        let normal = plane_cross(&region.vertices).normalize();
        if !inside_polygon(&region.vertices, normal, anchor)
            || (anchor - Vec3::from_array(region.vertices[0]))
                .dot(normal)
                .abs()
                > NAVIGATION_GEOMETRY_EPSILON
        {
            return Err(error(
                "link_anchor",
                format!("/links/{id}/{name}"),
                "Link anchor must lie on its incident walkable region",
            ));
        }
        if link.clearance.radius > region.clearance.radius
            || link.clearance.height > region.clearance.height
        {
            return Err(error(
                "link_clearance",
                format!("/links/{id}"),
                "Link clearance cannot exceed either incident region",
            ));
        }
    }
    let delta = point(link.exit)? - point(link.entry)?;
    let delta_len = delta.length();
    if delta_len <= NAVIGATION_GEOMETRY_EPSILON
        || delta_len > 1000.
        || (link.kind == crate::NavigationLinkKind::Drop && delta.y >= 0.)
    {
        return Err(error(
            "link_span",
            format!("/links/{id}"),
            "Link length must be nonzero and <=1000; drops must descend",
        ));
    }
    Ok(())
}

pub fn navigation_source_hash(mesh: &NavigationMesh) -> Result<String, NavigationError> {
    engine_core::canonical_hash(&("engine-navigation-v1", mesh))
        .map_err(|message| error("serialization", "", &message))
}

/// Both admission paths perform the same checks in UUID order. Only a bake
/// needs to own the admitted polygons. Its private output is discarded on error.
pub(super) fn validate_geometry(
    mesh: &NavigationMesh,
    mut on_region: impl FnMut(&str, &NavigationRegion, Vec3),
) -> Result<(), NavigationError> {
    if mesh.regions.is_empty()
        || mesh.regions.len() > MAX_NAVIGATION_REGIONS
        || mesh.portals.len() > MAX_NAVIGATION_PORTALS
        || mesh.links.len() > crate::MAX_NAVIGATION_LINKS
    {
        return Err(error(
            "mesh_budget",
            "",
            "Navigation allows 1..512 regions and at most1024 portals",
        ));
    }
    for (id, value) in &mesh.regions {
        if !valid_id(id) {
            return Err(error(
                "region_id",
                format!("/regions/{id}"),
                "Region IDs must be canonical UUIDs",
            ));
        }
        on_region(id, value, validate_region(value, id)?);
    }
    for (id, portal) in &mesh.portals {
        if !valid_id(id) {
            return Err(error(
                "portal_id",
                format!("/portals/{id}"),
                "Portal IDs must be canonical UUIDs",
            ));
        }
        validate_portal(portal, &mesh.regions, id)?;
    }
    for (id, link) in &mesh.links {
        if !valid_id(id) || mesh.portals.contains_key(id) {
            return Err(error(
                "link_id",
                format!("/links/{id}"),
                "Link IDs must be canonical and distinct from portal IDs",
            ));
        }
        validate_link(link, &mesh.regions, id)?;
    }
    Ok(())
}

pub fn bake_navigation(mesh: &NavigationMesh) -> Result<NavigationBake, NavigationError> {
    let mut regions = BTreeMap::new();
    validate_geometry(mesh, |id, source, normal| {
        regions.insert(
            id.to_owned(),
            NavigationBakedRegion {
                vertices: source.vertices.clone(),
                clearance: source.clearance,
                normal: normal.to_array(),
                slope_degrees: Vec3::Y.angle_between(normal).to_degrees(),
            },
        );
    })?;
    Ok(NavigationBake {
        links: mesh.links.clone(),
        format: "engine-navigation".into(),
        version: 1,
        source_hash: navigation_source_hash(mesh)?,
        regions,
        portals: mesh.portals.clone(),
    })
}
pub fn validate_navigation_bake(
    mesh: &NavigationMesh,
    bake: &NavigationBake,
) -> Result<(), NavigationError> {
    if &bake_navigation(mesh)? != bake {
        return Err(error(
            "bake_mismatch",
            "",
            "Derived navigation data differs from the complete source recipe",
        ));
    }
    Ok(())
}
pub(super) fn validate_baked_input(bake: &NavigationBake) -> Result<(), NavigationError> {
    // Serialized caches are untrusted derived data. Reconstruct the source and
    // require exact canonical derived fields before any indexed geometry access.
    if bake.regions.len() > MAX_NAVIGATION_REGIONS
        || bake.portals.len() > MAX_NAVIGATION_PORTALS
        || bake.links.len() > crate::MAX_NAVIGATION_LINKS
        || bake
            .regions
            .values()
            .any(|region| !(3..=MAX_NAVIGATION_VERTICES).contains(&region.vertices.len()))
    {
        return Err(error(
            "mesh_budget",
            "",
            "Serialized bake exceeds navigation bounds",
        ));
    }
    let mesh = NavigationMesh {
        links: bake.links.clone(),
        regions: bake
            .regions
            .iter()
            .map(|(id, r)| {
                (
                    id.clone(),
                    NavigationRegion {
                        vertices: r.vertices.clone(),
                        clearance: r.clearance,
                    },
                )
            })
            .collect(),
        portals: bake.portals.clone(),
    };
    validate_navigation_bake(&mesh, bake)
}
