#[allow(dead_code)]
#[path = "network_fixture.rs"]
mod base;
pub use base::{ALICE_ENTITY, BOB_ENTITY, ticket};
use engine_runtime::{Simulation, network::*};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub fn server() -> Result<NetworkServer, String> {
    let mut scene = base::scene();
    scene
        .entities
        .get_mut(ALICE_ENTITY)
        .unwrap()
        .components
        .insert(
            NETWORK_HITBOX.into(),
            json!(NetworkHitbox::Box {
                half_extents: [0.1; 3],
                groups: 1
            }),
        );
    scene
        .entities
        .get_mut(BOB_ENTITY)
        .unwrap()
        .components
        .insert(
            NETWORK_HITBOX.into(),
            json!(NetworkHitbox::Sphere {
                radius: 0.1,
                groups: 2
            }),
        );
    let mut obstacle = scene.entities[BOB_ENTITY].clone();
    obstacle.components.remove(NETWORK_OWNER);
    obstacle.components.insert(
        "engine.transform3d@1".into(),
        json!(engine_core::Transform {
            translation: [0., 1., 0.],
            rotation: glam::Quat::from_rotation_z(0.785).to_array(),
            scale: [2., 1., 1.]
        }),
    );
    obstacle.components.insert(
        NETWORK_HITBOX.into(),
        json!(NetworkHitbox::Box {
            half_extents: [0.1; 3],
            groups: 1
        }),
    );
    scene
        .entities
        .insert("e7800000-0000-4000-8000-000000000005".into(), obstacle);
    let mut server = NetworkServer::new(
        Simulation::from_builder(base::builder()?, scene, 81)?,
        "lag-fixture".into(),
        BTreeMap::from([
            ("alice".into(), ticket("alice")),
            ("bob".into(), ticket("bob")),
        ]),
    )?;
    server.configure_lag_compensation(LagSettings::default())?;
    Ok(server)
}
pub fn query(tick: u64) -> LagQuery {
    LagQuery {
        tick,
        ownership_epoch: 0,
        shooter: ALICE_ENTITY.into(),
        origin: [0.; 3],
        direction: [0., 1., 0.],
        distance: 10.,
        groups: 2,
    }
}
pub fn run() -> Result<Value, String> {
    let mut server = server()?;
    let id = server.identity().clone();
    let alice = server.connect("alice", &ticket("alice"), &id)?;
    let bob = server.connect("bob", &ticket("bob"), &id)?;
    for sequence in 1..=10 {
        server.submit(
            &ticket("bob"),
            InputPacket {
                session: server.session().into(),
                peer: "bob".into(),
                generation: bob.generation,
                ownership_epoch: 0,
                sequence,
                tick: sequence - 1,
                actions: base::actions(1.),
            },
        )?;
        server.tick()?;
    }
    let before = server.simulation().try_checkpoint()?;
    let old = server.historical_hits("alice", &ticket("alice"), alice.generation, &query(0))?;
    let current =
        server.historical_hits("alice", &ticket("alice"), alice.generation, &query(10))?;
    if old.len() != 1
        || old[0].entity != BOB_ENTITY
        || !current.is_empty()
        || before != server.simulation().try_checkpoint()?
    {
        return Err("Historical query changed live authority or missed moving target".into());
    }
    let mut blocked = query(0);
    blocked.groups = 3;
    let both = server.historical_hits("alice", &ticket("alice"), alice.generation, &blocked)?;
    if both.len() != 2
        || both[0].distance >= both[1].distance
        || both[0].distance < 0.7
        || both[0].distance > 1.
    {
        return Err("Historical transformed blocker ordering failed".into());
    }
    for _ in 0..3 {
        server.tick()?;
    }
    if server
        .historical_hits("alice", &ticket("alice"), alice.generation, &query(0))
        .is_ok()
    {
        return Err("Expired historical frame admitted".into());
    }
    Ok(
        json!({"passed":true,"old":old,"current":current,"blockers":both,"before":before,"continued":server.simulation().try_checkpoint()?}),
    )
}
