use engine_features::*;
use std::collections::BTreeSet;
fn recipe() -> NavigationTriangleRecipe {
    NavigationTriangleRecipe {
        vertices: vec![[0., 0., 0.], [0., 0., 4.], [4., 0., 4.], [4., 0., 0.]],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        profile: NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 45.,
        },
        blockers: vec![],
    }
}
#[test]
fn shared_triangle_edges_preserve_paths_and_outer_edges_shrink() {
    let r = recipe();
    let prepared = prepare_triangle_navigation(&r).unwrap();
    assert_eq!(prepared.mesh.regions.len(), 2);
    assert_eq!(prepared.mesh.portals.len(), 1);
    assert!(
        prepared
            .mesh
            .regions
            .values()
            .flat_map(|r| r.vertices.iter())
            .all(|p| p[0] >= 0.3999 && p[0] <= 3.6001 && p[2] >= 0.3999 && p[2] <= 3.6001)
    );
    let route = route_navigation(
        &bake_navigation(&prepared.mesh).unwrap(),
        &NavigationRouteRequest {
            start: [0.8, 0., 3.],
            goal: [3., 0., 0.8],
            profile: r.profile,
            max_projection_distance: 0.01,
            max_visited: 2561,
            excluded_regions: BTreeSet::new(),
            traversal: None,
            excluded_links: BTreeSet::new(),
        },
    )
    .unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    assert_eq!(route.portals.len(), 1);
}
#[test]
fn invalid_degenerate_and_insufficient_clearance_sources_fail() {
    let mut r = recipe();
    r.triangles[0] = [0, 0, 1];
    assert!(prepare_triangle_navigation(&r).is_err());
    let mut r = recipe();
    r.profile.radius = 3.;
    r.profile.height = 6.;
    assert!(prepare_triangle_navigation(&r).is_err());
    let mut r = recipe();
    r.blockers.push(NavigationMeshBlocker {
        min: [0., 0.1, 0.],
        max: [4., 2., 4.],
    });
    assert!(prepare_triangle_navigation(&r).is_err());
}

#[test]
fn duplicate_faces_are_rejected_even_with_reversed_winding_or_split_vertices() {
    for duplicate in [[0, 1, 2], [2, 1, 0], [4, 5, 6]] {
        let mut source = recipe();
        source
            .vertices
            .extend([[0., 0., 0.], [0., 0., 4.], [4., 0., 4.]]);
        source.triangles.push(duplicate);
        assert!(
            prepare_triangle_navigation(&source)
                .unwrap_err()
                .to_string()
                .contains("Duplicate")
        );
    }
}
