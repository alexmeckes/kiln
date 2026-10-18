use super::navigation_base as base;
pub use base::{ACTOR, GRID};
use engine_core::{InputState, Transform};
use engine_features::GRID_MAP;
use engine_physics2d::*;
use serde_json::{Value, json};
pub fn builder() -> Result<engine_core::EngineBuilder, String> {
    base::builder()
}
pub const OTHER: &str = "d2d20000-0000-4000-8000-000000000004";
pub fn scene() -> engine_model::Scene {
    let mut s = base::scene([6.5, 2.5]);
    s.entities.remove(base::WALL);
    s.entities
        .get_mut(GRID)
        .unwrap()
        .components
        .get_mut(GRID_MAP)
        .unwrap()["costs"] = json!(vec![1; 48]);
    let a = s.entities.get_mut(ACTOR).unwrap();
    a.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([1.5, 2.5, 2.]);
    a.components.insert(
        NAVIGATION_CROWD2D.into(),
        json!(NavigationCrowd2d {
            neighbor_distance: 10.,
            horizon_ticks: 60,
            priority: 0
        }),
    );
    a.components.get_mut(NAVIGATION_AGENT2D).unwrap()["blocked_timeout_ticks"] = json!(600);
    a.components.get_mut(NAVIGATION_AGENT2D).unwrap()["max_replans"] = json!(16);
    let mut other = a.clone();
    other.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([6.5, 2.5, 2.]);
    other.components.get_mut(NAVIGATION_AGENT2D).unwrap()["destination"] = json!([1.5, 2.5]);
    s.entities.insert(OTHER.into(), other);
    s
}
pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(scene(), 17)?;
    let mut restored = None;
    let mut saved = None;
    let mut frames = Vec::new();
    let mut steered = false;
    for tick in 0..480 {
        e.step(InputState::default())?;
        if let Some(r) = restored.as_mut() {
            let r: &mut engine_core::Engine = r;
            r.step(InputState::default())?;
            if r.checkpoint()? != e.checkpoint()? {
                return Err("Crowd continuation diverged".into());
            }
        }
        for id in [ACTOR, OTHER] {
            let s = e.world().get::<NavigationAgentState2d>(id).unwrap();
            if s.last_motion
                .as_ref()
                .is_some_and(|r| r.started_overlapping)
            {
                return Err("Crowd fixture overlapped another body".into());
            }
            steered |= s.sample.as_ref().is_some_and(|s| s.velocity[1].abs() > 0.1);
        }
        if tick == 20 {
            let cp = e.checkpoint()?;
            restored = Some(
                e.restored_candidate(
                    serde_json::from_str(&serde_json::to_string(&cp).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?,
                )?,
            );
            saved = Some(cp);
        }
        if tick % 20 == 0 {
            frames.push(e.snapshot()?);
        }
        if [ACTOR, OTHER].iter().all(|id| {
            e.world().get::<NavigationAgentState2d>(id).unwrap().status
                == NavigationStatus2d::Arrived
        }) {
            break;
        }
    }
    for id in [ACTOR, OTHER] {
        let s = e.world().get::<NavigationAgentState2d>(id).unwrap();
        if s.status != NavigationStatus2d::Arrived {
            return Err(format!(
                "Crowd {id} did not arrive: {:?}, {:?}",
                s,
                e.world().get::<Transform>(id)
            ));
        }
    }
    if !steered || saved.is_none() {
        return Err("Crowd fixture never exercised avoidance".into());
    }
    Ok(json!({"kind":"crowd_passing","saved":saved,"frames":frames,"final":e.checkpoint()?}))
}
