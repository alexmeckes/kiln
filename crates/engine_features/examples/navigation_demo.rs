//! Pure generated-surface/query evidence plus a complete engine checkpoint.
use engine_core::EngineBuilder;
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
fn id(n: u32) -> String {
    format!("97000000-0000-4000-8000-{n:012}")
}
fn run() -> Result<Value, String> {
    let profile = NavigationQueryProfile {
        radius: 0.4,
        height: 1.8,
        max_slope_degrees: 45.,
    };
    let recipe = NavigationSurfaceRecipe {
        profile,
        surfaces: BTreeMap::from([(
            id(1),
            NavigationSurfacePatch {
                min: [0., 0.],
                max: [10., 10.],
                elevation: [0., 0., 0.],
            },
        )]),
        blockers: BTreeMap::from([(
            id(2),
            NavigationBlocker {
                min: [3., -1., 3.],
                max: [7., 3., 7.],
            },
        )]),
    };
    let prepared = prepare_navigation(&recipe).map_err(|e| e.to_string())?;
    let query = NavigationRouteRequest {
        traversal: None,
        excluded_links: Default::default(),
        start: [1., 0., 5.],
        goal: [9., 0., 5.],
        profile,
        max_projection_distance: 0.1,
        max_visited: MAX_NAVIGATION_VISITED,
        excluded_regions: BTreeSet::new(),
    };
    let mut queries = vec![query.clone()];
    queries.push(NavigationRouteRequest {
        max_visited: 1,
        ..query.clone()
    });
    queries.push(NavigationRouteRequest {
        goal: [50., 0., 50.],
        ..query.clone()
    });
    queries.push(NavigationRouteRequest {
        profile: NavigationQueryProfile {
            radius: 0.45,
            ..profile
        },
        ..query
    });
    let routes: Vec<_> = queries
        .iter()
        .map(|q| route_navigation(&prepared.bake, q).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let reusable =
        PreparedNavigation::from_bake(prepared.bake.clone()).map_err(|e| e.to_string())?;
    let boxes = [NavigationCarveBox {
        min: [0., -1., 0.],
        max: [2., 2., 2.],
    }];
    let carved = reusable.carve(profile, &boxes).map_err(|e| e.to_string())?;
    if carved != carve_navigation(&prepared.bake, profile, &boxes).map_err(|e| e.to_string())? {
        return Err("Prepared carving changed geometry or provenance".into());
    }
    for (request, expected) in queries.iter().zip(&routes) {
        if reusable.route(request).map_err(|e| e.to_string())? != *expected {
            return Err("Prepared query changed route evidence".into());
        }
    }
    if routes[0].status != NavigationRouteStatus::Found {
        return Err("Obstacle detour did not produce a route".into());
    }
    let ramp_recipe = NavigationSurfaceRecipe {
        profile,
        surfaces: BTreeMap::from([(
            id(3),
            NavigationSurfacePatch {
                min: [0., 0.],
                max: [10., 4.],
                elevation: [0., 0.125, 0.0625],
            },
        )]),
        blockers: BTreeMap::new(),
    };
    let ramp = prepare_navigation(&ramp_recipe).map_err(|e| e.to_string())?;
    let ramp_projection =
        project_navigation(&ramp.bake, &profile, [5., 3., 2.], 10., &BTreeSet::new())
            .map_err(|e| e.to_string())?;
    let seam_recipe = NavigationSurfaceRecipe {
        profile,
        surfaces: BTreeMap::from([
            (
                id(4),
                NavigationSurfacePatch {
                    min: [0., 0.],
                    max: [4., 4.],
                    elevation: [0., 0., 0.],
                },
            ),
            (
                id(5),
                NavigationSurfacePatch {
                    min: [4., 0.],
                    max: [10., 4.],
                    elevation: [0., 0.125, 0.],
                },
            ),
        ]),
        blockers: BTreeMap::new(),
    };
    let seam = prepare_navigation(&seam_recipe).map_err(|e| e.to_string())?;
    let seam_route = route_navigation(
        &seam.bake,
        &NavigationRouteRequest {
            traversal: None,
            excluded_links: Default::default(),
            start: [1., 0., 2.],
            goal: [8., 0.5, 2.],
            profile,
            max_projection_distance: 0.1,
            max_visited: MAX_NAVIGATION_VISITED,
            excluded_regions: BTreeSet::new(),
        },
    )
    .map_err(|e| e.to_string())?;
    if seam_route.status != NavigationRouteStatus::Found || seam_route.portals.is_empty() {
        return Err("Generated flat/ramp shared seam is disconnected".into());
    }
    let mut negative_zero_recipe = recipe.clone();
    negative_zero_recipe
        .surfaces
        .get_mut(&id(1))
        .unwrap()
        .elevation[0] = -0.0;
    let negative_zero = prepare_navigation(&negative_zero_recipe).map_err(|e| e.to_string())?;
    if negative_zero.mesh != prepared.mesh
        || negative_zero.bake.source_hash != prepared.bake.source_hash
    {
        return Err("Signed-zero recipe changed generated IDs or navigation identity".into());
    }
    let scene = Scene {
        schema_version: 1,
        id: id(20),
        label: "Navigation conformance".into(),
        entities: BTreeMap::from([(
            id(21),
            EntityDef {
                label: "Static navigation".into(),
                parent: None,
                components: BTreeMap::from([(
                    NAVIGATION_MESH.into(),
                    serde_json::to_value(&prepared.mesh).unwrap(),
                )]),
            },
        )]),
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let mut engine = builder.build(scene, 7)?;
    let before = engine.snapshot()?;
    for q in &queries {
        route_navigation(&prepared.bake, q).map_err(|e| e.to_string())?;
    }
    if before != engine.snapshot()? {
        return Err("Read-only query changed simulation".into());
    }
    let checkpoint = engine.checkpoint()?;
    engine.advance(7, Default::default())?;
    let expected = engine.snapshot()?;
    engine.restore(checkpoint.clone())?;
    engine.advance(7, Default::default())?;
    if expected != engine.snapshot()? {
        return Err("Navigation checkpoint continuation differs".into());
    }
    let mut tampered = prepared.bake.clone();
    tampered.regions.values_mut().next().unwrap().normal = [1., 0., 0.];
    let rejected = route_navigation(&tampered, &queries[0]).unwrap_err();
    Ok(json!({
        "recipe": recipe,
        "preparation": prepared,
        "routes": routes,
        "carved": carved,
        "ramp_recipe": ramp_recipe,
        "ramp": ramp,
        "ramp_projection": ramp_projection,
        "seam_recipe": seam_recipe,
        "seam": seam,
        "seam_route": seam_route,
        "signed_zero_identity": true,
        "catalog": engine.catalog(),
        "before": before,
        "checkpoint": checkpoint,
        "after": expected,
        "query_read_only": true,
        "checkpoint_roundtrip": true,
        "tamper_rejection": rejected
    }))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_navigation_demo());
}
