use super::navigation_base as base;
pub use base::{ACTOR, GRID, WALL};
use engine_core::{InputState, SystemDescriptor, Transform};
use engine_features::{GRID_MAP, GridMap};
use engine_physics2d::*;
use serde_json::{Value, json};
pub fn scene() -> engine_model::Scene {
    let mut s = base::scene([6.5, 1.5]);
    s.entities
        .get_mut(GRID)
        .unwrap()
        .components
        .get_mut(GRID_MAP)
        .unwrap()["costs"] = json!(vec![1; 48]);
    s.entities.get_mut(WALL).unwrap().components.insert(
        NAVIGATION_OBSTACLE2D.into(),
        json!(NavigationObstacle2d {
            grid: GRID.into(),
            half_extents: [0.5, 0.5],
            enabled: true
        }),
    );
    let policy = s
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap();
    policy["replan_interval_ticks"] = json!(1);
    policy["blocked_timeout_ticks"] = json!(120);
    s
}
pub fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut b = base::builder()?;
    b.register_action("open", "Remove obstacle", 0., 1.)?;
    b.add_system(
        SystemDescriptor::new("fixture.obstacle").before("navigation2d.follow"),
        |w, c| {
            if c.input.action("open") > 0. {
                let mut obstacle = w.get::<NavigationObstacle2d>(WALL).unwrap().clone();
                obstacle.enabled = false;
                w.insert(WALL, obstacle)?;
                let mut pose = w.get::<Transform>(WALL).unwrap().clone();
                pose.translation[0] = 20.;
                w.insert(WALL, pose)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(scene(), 17)?;
    e.step(InputState::default())?;
    let carving = e.world().resource::<NavigationCarving2d>().unwrap().clone();
    if carving.grids[GRID].excluded_cells.len() != 4 {
        return Err("Expected four carved wall cells".into());
    }
    let source = e.world().get::<GridMap>(GRID).unwrap().clone();
    if source.costs.iter().any(|v| *v != 1) {
        return Err("Carving edited authored weights".into());
    }
    let save = e.checkpoint()?;
    let mut r = e.restored_candidate(
        serde_json::from_str(&serde_json::to_string(&save).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    )?;
    let mut frames = Vec::new();
    for tick in 0..140 {
        let input = if tick == 12 {
            InputState {
                actions: [("open".into(), 1.)].into(),
                ..Default::default()
            }
        } else {
            InputState::default()
        };
        e.step(input.clone())?;
        r.step(input)?;
        if e.checkpoint()? != r.checkpoint()? {
            return Err("Carving continuation diverged".into());
        }
        if [11, 12, 13, 139].contains(&tick) {
            frames.push(e.snapshot()?);
        }
    }
    if e.world()
        .get::<NavigationAgentState2d>(ACTOR)
        .unwrap()
        .status
        != NavigationStatus2d::Arrived
    {
        return Err("Dynamic route did not arrive".into());
    }
    let dormant = e.dormant_candidate(e.world().tick() + 20)?;
    dormant.restored_candidate(dormant.checkpoint()?)?;
    Ok(
        json!({"kind":"dynamic_carving","carving":carving,"saved":save,"frames":frames,"final":e.checkpoint()?}),
    )
}
