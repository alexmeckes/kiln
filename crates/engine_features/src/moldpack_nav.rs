//! Deterministic `mold-runtime` [`NavMesh`] bridge for Kiln navigation.
//!
//! Supports two complementary integration modes:
//! 1. [`navmesh_to_kiln_navigation_mesh`]: converts small/medium baked `MOLDPAK1` navmeshes
//!    (`<= 512` regions) into Kiln's [`NavigationMesh`] (canonical UUID keys, baked clearance,
//!    shared-edge portals, and off-mesh links) ready for [`crate::PreparedNavigation::from_mesh`].
//! 2. [`MoldNavQuery`]: runs zero-allocation A* corridor + funnel smoothing directly over
//!    large multi-chunk stitched [`mold_runtime::NavMesh`] worlds exceeding 512 polygons.

use crate::{
    MAX_NAVIGATION_LINKS, MAX_NAVIGATION_PORTALS, MAX_NAVIGATION_REGIONS, MAX_NAVIGATION_VERTICES,
    NavigationClearance, NavigationLink, NavigationLinkKind, NavigationMesh, NavigationPortal,
    NavigationRegion,
};
use glam::Vec3;
pub use mold_runtime::{
    NO_NEIGHBOR, NavMesh, NavPathScratch, NavPoly, NavPortal, OffMeshLink, stitch_navmesh_chunks,
};
use std::collections::{BTreeMap, BTreeSet};

/// Deterministic canonical RFC-4122-shaped UUID derived from `(namespace_tag, index)`.
fn deterministic_nav_uuid(namespace_tag: u16, index: usize) -> String {
    let idx = index as u64;
    let hi = ((namespace_tag as u64) << 48) | ((idx >> 16) & 0xFFFF_FFFF);
    let lo = idx & 0xFFFF_FFFF_FFFF;
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (hi >> 16) as u32,
        (hi & 0xFFFF) as u16,
        namespace_tag & 0x0FFF,
        ((idx >> 48) as u16) & 0x0FFF,
        lo
    )
}

#[inline]
fn convert_point(p: [f32; 3], z_up_to_y_up: bool) -> [f32; 3] {
    if z_up_to_y_up { [p[0], p[2], -p[1]] } else { p }
}

/// Convert a baked `mold-runtime` [`NavMesh`] into Kiln's [`NavigationMesh`] representation.
///
/// Set `z_up_to_y_up = true` when converting Z-up Mold world navmeshes into Kiln's default
/// Y-up world coordinates (`(x, y, z) -> (x, z, -y)`). Polygon winding is automatically oriented
/// so the surface normal points upward (`+Y`), matching Kiln's `bake_navigation` admission contract.
pub fn navmesh_to_kiln_navigation_mesh(
    nav: &NavMesh,
    z_up_to_y_up: bool,
) -> Result<NavigationMesh, String> {
    if nav.polys.is_empty() {
        return Err("Mold NavMesh contains no polygons".into());
    }
    if nav.polys.len() > MAX_NAVIGATION_REGIONS {
        return Err(format!(
            "Mold NavMesh has {} polygons, exceeding Kiln NavigationMesh limit {MAX_NAVIGATION_REGIONS}; use MoldNavQuery for large worlds",
            nav.polys.len()
        ));
    }

    let radius = nav.agent_radius.clamp(0.05, 100.0);
    let height = nav.agent_height.max(radius * 2.0 + 0.01).clamp(0.1, 200.0);
    let clearance = NavigationClearance { radius, height };

    let mut regions = BTreeMap::new();
    let mut poly_ids = Vec::with_capacity(nav.polys.len());

    for (poly_idx, poly) in nav.polys.iter().enumerate() {
        if !(3..=MAX_NAVIGATION_VERTICES).contains(&poly.vertices.len()) {
            return Err(format!(
                "Mold NavPoly {poly_idx} has {} vertices (Kiln requires 3..={MAX_NAVIGATION_VERTICES})",
                poly.vertices.len()
            ));
        }
        let mut verts = Vec::with_capacity(poly.vertices.len());
        for &vi in &poly.vertices {
            let v = nav
                .vertices
                .get(vi as usize)
                .ok_or_else(|| format!("Mold NavPoly {poly_idx} references invalid vertex {vi}"))?;
            verts.push(convert_point(*v, z_up_to_y_up));
        }
        // Ensure upward (+Y) polygon winding so Kiln's `bake_navigation` accepts the floor plane.
        let a = Vec3::from_array(verts[0]);
        let b = Vec3::from_array(verts[1]);
        let c = Vec3::from_array(verts[2]);
        let normal = (b - a).cross(c - b);
        if normal.y < 0.0 {
            verts.reverse();
        }
        let id = deterministic_nav_uuid(0x0001, poly_idx + 1);
        poly_ids.push(id.clone());
        regions.insert(
            id,
            NavigationRegion {
                vertices: verts,
                clearance,
            },
        );
    }

    let mut portals = BTreeMap::new();
    let mut seen_pairs = BTreeSet::new();
    let mut portal_serial = 1usize;

    for (poly_idx, poly) in nav.polys.iter().enumerate() {
        let n = poly.vertices.len();
        for (edge_idx, &neighbor) in poly.neighbors.iter().enumerate() {
            if neighbor == NO_NEIGHBOR {
                continue;
            }
            let neighbor_idx = neighbor as usize;
            if neighbor_idx >= nav.polys.len() || neighbor_idx == poly_idx {
                continue;
            }
            let pair = (poly_idx.min(neighbor_idx), poly_idx.max(neighbor_idx));
            if !seen_pairs.insert(pair) {
                continue;
            }
            if portals.len() >= MAX_NAVIGATION_PORTALS {
                return Err(format!(
                    "Mold NavMesh portals exceed Kiln limit {MAX_NAVIGATION_PORTALS}"
                ));
            }
            let va = nav.vertices[poly.vertices[edge_idx] as usize];
            let vb = nav.vertices[poly.vertices[(edge_idx + 1) % n] as usize];
            let pa = convert_point(va, z_up_to_y_up);
            let pb = convert_point(vb, z_up_to_y_up);
            let pid = deterministic_nav_uuid(0x0002, portal_serial);
            portal_serial += 1;
            portals.insert(
                pid,
                NavigationPortal {
                    from: poly_ids[poly_idx].clone(),
                    to: poly_ids[neighbor_idx].clone(),
                    endpoints: [pa, pb],
                    bidirectional: true,
                },
            );
        }
    }

    let mut links = BTreeMap::new();
    let mut link_serial = 1usize;
    for off in &nav.off_mesh_links {
        let start_idx = off.start_poly as usize;
        let end_idx = off.end_poly as usize;
        if start_idx >= poly_ids.len() || end_idx >= poly_ids.len() || start_idx == end_idx {
            continue;
        }
        let entry = convert_point(off.start, z_up_to_y_up);
        let exit = convert_point(off.end, z_up_to_y_up);
        let kind = if exit[1] < entry[1] - 0.25 {
            NavigationLinkKind::Drop
        } else {
            NavigationLinkKind::Jump
        };
        let extra_cost = if off.cost_multiplier.is_finite() && off.cost_multiplier > 1.0 {
            off.cost_multiplier - 1.0
        } else {
            0.0
        };
        if links.len() < MAX_NAVIGATION_LINKS {
            let lid = deterministic_nav_uuid(0x0003, link_serial);
            link_serial += 1;
            links.insert(
                lid,
                NavigationLink {
                    from: poly_ids[start_idx].clone(),
                    to: poly_ids[end_idx].clone(),
                    entry,
                    exit,
                    kind,
                    clearance,
                    enabled: true,
                    extra_cost,
                },
            );
        }
        if off.bidirectional && links.len() < MAX_NAVIGATION_LINKS {
            let lid = deterministic_nav_uuid(0x0003, link_serial);
            link_serial += 1;
            links.insert(
                lid,
                NavigationLink {
                    from: poly_ids[end_idx].clone(),
                    to: poly_ids[start_idx].clone(),
                    entry: exit,
                    exit: entry,
                    kind: if entry[1] < exit[1] - 0.25 {
                        NavigationLinkKind::Drop
                    } else {
                        NavigationLinkKind::Jump
                    },
                    clearance,
                    enabled: true,
                    extra_cost,
                },
            );
        }
    }

    Ok(NavigationMesh {
        links,
        regions,
        portals,
    })
}

/// Reusable deterministic pathfinding engine over large `mold-runtime` [`NavMesh`] worlds
/// (no 512-region cap; zero heap allocations on repeated [`Self::find_path_into`] queries).
#[derive(Clone, Debug, Default)]
pub struct MoldNavQuery {
    navmesh: NavMesh,
    scratch: NavPathScratch,
}

impl MoldNavQuery {
    /// Create a reusable query runner over a baked [`NavMesh`].
    pub fn new(navmesh: NavMesh) -> Self {
        Self {
            navmesh,
            scratch: NavPathScratch::default(),
        }
    }

    /// Borrow the underlying [`NavMesh`].
    pub fn navmesh(&self) -> &NavMesh {
        &self.navmesh
    }

    /// Compute a funnel-smoothed path borrowing directly from internal scratch (zero allocation).
    pub fn find_path_slice(&mut self, start: [f32; 3], goal: [f32; 3]) -> Option<&[[f32; 3]]> {
        self.navmesh.find_path_into(start, goal, &mut self.scratch)
    }

    /// Compute a funnel-smoothed path from `start` to `goal` into a caller-owned buffer.
    /// Returns `true` if a reachable path was found.
    pub fn find_path_into(
        &mut self,
        start: [f32; 3],
        goal: [f32; 3],
        out_waypoints: &mut Vec<[f32; 3]>,
    ) -> bool {
        out_waypoints.clear();
        if let Some(slice) = self.navmesh.find_path_into(start, goal, &mut self.scratch) {
            out_waypoints.extend_from_slice(slice);
            true
        } else {
            false
        }
    }

    /// Compute a funnel-smoothed path from `start` to `goal`, returning `None` if unreachable.
    pub fn find_path(&mut self, start: [f32; 3], goal: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        self.find_path_slice(start, goal).map(|s| s.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PreparedNavigation;

    fn two_room_navmesh() -> NavMesh {
        // Two adjacent 4x4 quads in Z-up world coordinates sharing edge (1)-(2) along x=4.
        NavMesh {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 4.0, 0.0],
                [0.0, 4.0, 0.0],
                [8.0, 0.0, 0.0],
                [8.0, 4.0, 0.0],
            ],
            polys: vec![
                NavPoly {
                    vertices: vec![0, 1, 2, 3],
                    neighbors: vec![NO_NEIGHBOR, 1, NO_NEIGHBOR, NO_NEIGHBOR],
                    center: [2.0, 2.0, 0.0],
                    bounds_min: [0.0, 0.0, 0.0],
                    bounds_max: [4.0, 4.0, 0.0],
                    area: 0,
                    flags: 1,
                },
                NavPoly {
                    vertices: vec![1, 4, 5, 2],
                    neighbors: vec![NO_NEIGHBOR, NO_NEIGHBOR, NO_NEIGHBOR, 0],
                    center: [6.0, 2.0, 0.0],
                    bounds_min: [4.0, 0.0, 0.0],
                    bounds_max: [8.0, 4.0, 0.0],
                    area: 0,
                    flags: 1,
                },
            ],
            portals: Vec::new(),
            off_mesh_links: Vec::new(),
            cell_size: 0.5,
            agent_height: 1.8,
            agent_radius: 0.35,
        }
    }

    #[test]
    fn mold_navmesh_converts_and_bakes_into_kiln_prepared_navigation() {
        let nav = two_room_navmesh();
        let kiln_mesh = navmesh_to_kiln_navigation_mesh(&nav, true).unwrap();
        assert_eq!(kiln_mesh.regions.len(), 2);
        assert_eq!(kiln_mesh.portals.len(), 1);
        let prepared = PreparedNavigation::from_mesh(&kiln_mesh).unwrap();
        assert_eq!(prepared.bake().regions.len(), 2);
    }

    #[test]
    fn mold_nav_query_finds_path_across_adjacent_polygons() {
        let mut query = MoldNavQuery::new(two_room_navmesh());
        let path = query.find_path([1.0, 2.0, 0.0], [7.0, 2.0, 0.0]).unwrap();
        assert!(path.len() >= 2);
        assert!((path[0][0] - 1.0).abs() < 1e-4);
        assert!((path.last().unwrap()[0] - 7.0).abs() < 1e-4);
    }
}
