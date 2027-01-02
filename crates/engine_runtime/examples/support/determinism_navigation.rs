use super::*;
use engine_features::{GRID_MAP, NAVIGATION_GRID2D, NAVIGATION_MESH};
use engine_physics::*;
use engine_physics2d::*;

const MAP: &str = "dc020000-0000-4000-8000-000000000030";
const A: &str = "dc020000-0000-4000-8000-000000000031";
const B: &str = "dc020000-0000-4000-8000-000000000032";

pub fn controls(builder: &mut EngineBuilder, case: Replay) -> Result<(), String> {
    let input = SystemDescriptor::new("replay.pace");
    if case == Navigation2d {
        builder.add_system(
            input
                .before("navigation2d.follow")
                .writes(NAVIGATION_AGENT2D),
            |world, ctx| {
                let agent = world
                    .get_mut::<NavigationAgent2d>(A)
                    .ok_or("missing XY agent")?;
                agent.speed = 4. + ctx.input.action("drive") / 4.;
                Ok(())
            },
        )?;
    } else {
        builder.add_system(
            input.before("navigation.follow").writes(NAV_AGENT),
            |world, ctx| {
                let agent = world
                    .get_mut::<NavigationAgent>(A)
                    .ok_or("missing XZ agent")?;
                agent.speed = 3. + ctx.input.action("drive") / 4.;
                Ok(())
            },
        )?;
    }
    Ok(())
}

pub fn add_2d(scene: &mut Scene) {
    scene.entities.insert(
        MAP.into(),
        entity(
            "Grid",
            [
                (GRID_MAP, json!({"width":8,"height":6,"costs":vec![1;48]})),
                (
                    NAVIGATION_GRID2D,
                    json!({"origin":[0.,0.],"cell_size":[1.,1.]}),
                ),
            ],
        ),
    );
    for (id, x, goal) in [(A, 2.5, 5.5), (B, 5.5, 2.5)] {
        scene.entities.insert(
            id.into(),
            entity(
                "Walker",
                [
                    (TRANSFORM, pose([x, 2.5, 2.], [0.4; 3])),
                    (
                        RIGID_BODY2D,
                        json!({"kind":"kinematic","lock_rotation":true}),
                    ),
                    (COLLIDER2D, json!({"shape":"circle"})),
                    (TOP_DOWN_CONTROLLER2D, json!(TopDownController2d::default())),
                    (TOP_DOWN_MOTOR2D, json!(TopDownMotor2d::default())),
                    (
                        NAVIGATION_AGENT2D,
                        json!({"grid":MAP,"destination":[goal,2.5],"speed":4.}),
                    ),
                    (
                        NAVIGATION_CROWD2D,
                        json!({"neighbor_distance":10., "horizon_ticks":60, "priority":0}),
                    ),
                ],
            ),
        );
    }
}

pub fn add_3d(scene: &mut Scene) {
    physics::floor(scene);
    scene.entities.insert(
        MAP.into(),
        entity(
            "Mesh",
            [(
                NAVIGATION_MESH,
                json!({
                    "regions":{"dc020000-0000-4000-8000-000000000033":{
                        "vertices":[[-8,0,-8],[-8,0,8],[8,0,8],[8,0,-8]],
                        "clearance":{"radius":0.5, "height":2.}
                    }},
                    "portals":{}, "links":{}
                }),
            )],
        ),
    );
    for (id, x) in [(A, -1.5), (B, 1.5)] {
        let mut agent = physics::character([x, 1., 0.]);
        agent.components.insert(CHARACTER_MOTION.into(), json!({}));
        agent.components.insert(
            NAV_AGENT.into(),
            json!({
                "mesh":MAP,"destination":[-x,0.,0.],"speed":3.,
                "avoidance":{"neighbor_distance":5.,"horizon_seconds":1.,"margin":0.1}
            }),
        );
        scene.entities.insert(id.into(), agent);
    }
}

pub fn verify(engine: &Engine, case: Replay) -> Result<(), String> {
    let world = engine.world();
    let mut steered = false;
    for (id, peer) in [(A, B), (B, A)] {
        let p = world
            .get::<Transform>(id)
            .ok_or("missing agent")?
            .translation;
        // Both routes are straight along X on an empty map. Lateral
        // displacement requires actual steering, beyond just seeing a peer.
        let (moving, saw_peer) = if case == Navigation2d {
            let state = world
                .get::<NavigationAgentState2d>(id)
                .ok_or("missing XY state")?;
            steered |= p[1] != 2.5;
            (
                state.route.is_some()
                    && state.last_motion.is_some()
                    && p[0] != if id == A { 2.5 } else { 5.5 },
                state
                    .sample
                    .as_ref()
                    .and_then(|s| s.crowd.as_ref())
                    .is_some_and(|s| s.neighbors.iter().any(|n| n.entity == peer)),
            )
        } else {
            let state = world
                .get::<NavigationAgentState>(id)
                .ok_or("missing XZ state")?;
            steered |= p[2] != 0.;
            (
                state.route.is_some()
                    && state.last_motion.is_some()
                    && p[0] != if id == A { -1.5 } else { 1.5 },
                state
                    .sample
                    .as_ref()
                    .and_then(|s| s.steering.as_ref())
                    .is_some_and(|s| s.neighbors.iter().any(|n| n.entity == peer)),
            )
        };
        if !moving || !saw_peer {
            return Err(format!(
                "agent {id} moving={moving} saw_peer={saw_peer} at {p:?}"
            ));
        }
    }
    if !steered {
        return Err("head-on agents never steered off axis".into());
    }
    Ok(())
}
