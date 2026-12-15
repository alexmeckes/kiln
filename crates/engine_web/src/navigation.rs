//! Typed, read-only follower observations. Avoid serializing authored rigs,
//! geometry or opaque physics checkpoint bytes just to show a route in Studio.
use engine_core::Engine;
#[cfg(feature = "physics3d")]
use engine_runtime::{NavigationAgent, NavigationAgentState, navigation_agent_foot};
use serde::Serialize;

#[cfg(feature = "physics3d")]
#[derive(Serialize)]
pub(crate) struct NavigationView<'a> {
    tick: u64,
    scope: &'static str,
    agents: Vec<NavigationFollower<'a>>,
}

#[cfg(feature = "physics3d")]
#[derive(Serialize)]
struct NavigationFollower<'a> {
    id: String,
    position: [f32; 3],
    destination: Option<[f32; 3]>,
    state: &'a NavigationAgentState,
}

#[cfg(feature = "physics3d")]
pub(crate) fn observe(engine: &Engine) -> Result<NavigationView<'_>, String> {
    let world = engine.world();
    let mut ids = world.query::<NavigationAgentState>();
    ids.sort();
    if ids.len() > 64 {
        return Err("Navigation observation supports at most 64 followers".into());
    }
    let agents = ids
        .into_iter()
        .map(|id| {
            let agent = world
                .get::<NavigationAgent>(&id)
                .ok_or("Navigation state has no owning agent")?;
            Ok(NavigationFollower {
                position: navigation_agent_foot(world, &id)?,
                destination: agent.destination,
                state: world
                    .get::<NavigationAgentState>(&id)
                    .ok_or("Navigation state disappeared during read-only observation")?,
                id,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok(NavigationView {
        tick: engine.tick(),
        scope: "navigation_followers_world_space",
        agents,
    })
}

#[cfg(not(feature = "physics3d"))]
#[derive(Serialize)]
pub(crate) struct NavigationView {
    tick: u64,
    scope: &'static str,
    agents: [(); 0],
}

#[cfg(not(feature = "physics3d"))]
pub(crate) fn observe(engine: &Engine) -> Result<NavigationView, String> {
    Ok(NavigationView {
        tick: engine.tick(),
        scope: "navigation_followers_world_space",
        agents: [],
    })
}
