use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const GRID: &str = "d8000000-0000-4000-8000-000000000010";

pub fn map() -> GridMap {
    GridMap {
        width: 6,
        height: 5,
        costs: vec![
            1, 8, 1, 1, 1, 1, 1, 0, 0, 1, 0, 1, 1, 1, 1, 1, 0, 1, 1, 0, 1, 0, 0, 1, 1, 1, 1, 1, 1,
            1,
        ],
    }
}

pub fn frame() -> NavigationGrid2d {
    NavigationGrid2d {
        origin: [-3., 7.],
        cell_size: [0.75, 1.25],
    }
}

pub fn profile() -> NavigationProfile2d {
    NavigationProfile2d {
        radius: 0.1,
        skin_width: 0.02,
    }
}

pub fn scene_with(map: &GridMap, frame: &NavigationGrid2d) -> Scene {
    Scene {
        schema_version: 1,
        id: "d8000000-0000-4000-8000-000000000000".into(),
        label: "Navigation2D engine fixture".into(),
        entities: BTreeMap::from([(
            GRID.into(),
            EntityDef {
                label: "Grid".into(),
                parent: None,
                components: BTreeMap::from([
                    (GRID_MAP.into(), json!(map)),
                    (NAVIGATION_GRID2D.into(), json!(frame)),
                ]),
            },
        )]),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

pub fn report() -> Result<Value, String> {
    let map = map();
    let frame = frame();
    let mut run = builder()?.build(scene_with(&map, &frame), 7)?;
    let before = run.snapshot()?;
    let prepared = prepare_navigation_grid2d(&map, &frame, &profile(), &BTreeSet::new())?;
    let source = NavigationQuery2d {
        start: [-2.7, 7.4],
        goal: [1.1, 12.8],
        profile: profile(),
        excluded_cells: BTreeSet::new(),
        max_cost: 100,
    };
    let queries = [
        source.clone(),
        NavigationQuery2d {
            start: [-3., 7.4],
            ..source.clone()
        },
        NavigationQuery2d {
            goal: [2., 13.],
            ..source.clone()
        },
        NavigationQuery2d {
            max_cost: 0,
            ..source.clone()
        },
        NavigationQuery2d {
            goal: source.start,
            ..source.clone()
        },
        NavigationQuery2d {
            excluded_cells: BTreeSet::from([[0, 0]]),
            ..source.clone()
        },
        NavigationQuery2d {
            goal: [-2.6, 7.5],
            ..source.clone()
        },
        NavigationQuery2d {
            profile: NavigationProfile2d {
                radius: 0.38,
                skin_width: 0.02,
            },
            ..source.clone()
        },
    ];
    let routes = queries
        .iter()
        .map(|query| route_navigation2d(&map, &frame, query))
        .collect::<Result<Vec<_>, _>>()?;
    for (query, route) in queries.iter().zip(&routes).take(5) {
        if prepared.route(query.start, query.goal, query.max_cost)? != *route {
            return Err("Prepared Navigation2D differs from convenience routing".into());
        }
    }
    let inspection = prepared.inspect();
    let mut long_map = GridMap {
        width: 256,
        height: 5,
        costs: vec![0; 1280],
    };
    for row in [0, 2, 4] {
        long_map.costs[row * 256..(row + 1) * 256].fill(1);
    }
    long_map.costs[511] = 1;
    long_map.costs[768] = 1;
    let route_limit = route_navigation2d(
        &long_map,
        &NavigationGrid2d {
            origin: [0.; 2],
            cell_size: [1.; 2],
        },
        &NavigationQuery2d {
            start: [0.5, 0.5],
            goal: [255.5, 4.5],
            profile: profile(),
            excluded_cells: BTreeSet::new(),
            max_cost: MAX_NAVIGATION_COST2D,
        },
    )?;
    if route_limit.status != NavigationRouteStatus2d::RouteLimit {
        return Err("Navigation2D route capacity was not enforced".into());
    }
    if before != run.snapshot()? {
        return Err("Navigation2D observation mutated state".into());
    }
    run.advance(7, InputState::default())?;
    let checkpoint = run.checkpoint()?;
    run.advance(17, InputState::default())?;
    let continued = run.snapshot()?;
    let decoded =
        serde_json::from_value(serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    run.restore(decoded)?;
    run.advance(17, InputState::default())?;
    if continued != run.snapshot()? {
        return Err("Navigation2D checkpoint continuation differs".into());
    }
    let retained = run.edited_candidate(|_| Ok(()))?;
    if retained.checkpoint()? != run.checkpoint()? {
        return Err("Navigation2D zero-delta admission differs".into());
    }
    let restored_route = route_navigation2d(
        run.world().get::<GridMap>(GRID).unwrap(),
        run.world().get::<NavigationGrid2d>(GRID).unwrap(),
        &source,
    )?;
    if restored_route != routes[0] {
        return Err("Navigation2D rebuilt route differs after restore".into());
    }
    Ok(json!({
        "map":map,"frame":frame,"inspection":inspection,"routes":routes,"route_limit":route_limit,
        "schemas":{"map":grid_map_schema(),"frame":navigation_grid2d_schema(),"query":navigation_query2d_schema()},
        "catalog":run.catalog(),"before":before,"checkpoint":checkpoint,"continued":continued,
        "query_read_only":true,"checkpoint_roundtrip":true,"zero_delta_preserved":true
    }))
}
