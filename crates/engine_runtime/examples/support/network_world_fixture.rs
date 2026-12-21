#![allow(dead_code)]
#[path = "network_view_fixture.rs"]
pub mod view_fixture;
use engine_core::{EngineBuilder, SystemDescriptor};
use engine_features::*;
use engine_runtime::{
    network::*,
    session::{SessionSave, WorldBundle, WorldSession},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub use view_fixture::{ALICE_ENTITY, BOB_ENTITY, ticket};
pub const ROOT: &str = "e7800000-0000-4000-8000-000000000000";
pub const DEST: &str = "e7800000-0000-4000-8000-000000000020";
pub const META: &str = "e7800000-0000-4000-8000-000000000021";
pub const DECOR: &str = "e7800000-0000-4000-8000-000000000022";
pub const OUT: &str = "e7800000-0000-4000-8000-000000000030";
pub const BACK: &str = "e7800000-0000-4000-8000-000000000031";
pub fn bundle() -> WorldBundle {
    let mut root = view_fixture::scene();
    for id in [ALICE_ENTITY, BOB_ENTITY] {
        root.entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(PERSISTENT_ENTITY.into(), json!({}));
    }
    root.entities.insert(META.into(),serde_json::from_value(json!({"label":"World metadata","components":{WORLD:{"entry_scene":ROOT,"scenes":{ROOT:{"path":"scenes/root.scene.json"},DEST:{"path":"scenes/destination.scene.json"}},"transitions":{OUT:{"label":"Travel","from":ROOT,"to":DEST},BACK:{"label":"Return","from":DEST,"to":ROOT}}},SCENE_LAYERS:{"layers":{},"focus":ALICE_ENTITY}}})).unwrap());
    let mut destination = root.clone();
    destination.id = DEST.into();
    destination.label = "Destination fixture".into();
    destination.entities.clear();
    destination.entities.insert(DECOR.into(),serde_json::from_value(json!({"label":"Destination marker","components":{"engine.transform3d@1":{"translation":[5,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":[0.2,0.3,0.9]},NETWORK_VISIBILITY:{"audience":"public","presentation":true,"always_relevant":true}}})).unwrap());
    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: ROOT.into(),
        scenes: BTreeMap::from([(ROOT.into(), root), (DEST.into(), destination)]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = view_fixture::builder()?;
    b.add_plugin(FeaturesPlugin)?;
    b.register_action("travel", "Fixture transition request", 0., 1.)?;
    b.register_session_resource("fixture.journey@1", 0u32, |_| Ok(()))?;
    b.add_system(
        SystemDescriptor::new("fixture.network_travel")
            .after("fixture.network_motion")
            .reads(NETWORK_INPUTS)
            .writes(SESSION_TRANSITION)
            .writes("fixture.journey@1"),
        |w, _| {
            *w.resource_mut::<u32>().ok_or("Missing journey")? += 1;
            if owned_action(w, ALICE_ENTITY, "travel") > 0. {
                let edge = if w
                    .resource::<SessionContext>()
                    .ok_or("Missing session context")?
                    .scene_id
                    == ROOT
                {
                    OUT
                } else {
                    BACK
                };
                request_scene_transition(w, edge)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn source() -> engine_model::Scene {
    bundle().scenes[ROOT].clone()
}
pub fn server_from_world(world: WorldSession) -> Result<NetworkServer, String> {
    let mut server = NetworkServer::from_world(
        world,
        "world-fixture".into(),
        BTreeMap::from([
            ("alice".into(), ticket("alice")),
            ("bob".into(), ticket("bob")),
        ]),
    )?;
    server.configure_view(view_fixture::policy())?;
    for (peer, anchor) in [("alice", ALICE_ENTITY), ("bob", BOB_ENTITY)] {
        server.set_peer_interest(
            peer,
            PeerInterest {
                anchor: anchor.into(),
                radius: 3.,
                groups: 1,
            },
        )?;
    }
    Ok(server)
}
pub fn server() -> Result<NetworkServer, String> {
    server_from_world(
        WorldSession::from_builder(bundle(), 99, builder()?).map_err(|e| e.to_string())?,
    )
}
pub fn restored(save: SessionSave) -> Result<NetworkServer, String> {
    server_from_world(
        WorldSession::from_builder_save(bundle(), save, builder()?).map_err(|e| e.to_string())?,
    )
}
pub fn run() -> Result<Value, String> {
    let mut server = server()?;
    let identity = server.view_identity()?;
    let first = server.connect_view("alice", &ticket("alice"), &identity)?;
    let bob = server.connect_view("bob", &ticket("bob"), &identity)?;
    let mut a = ViewClient::new(server.session().into(), identity.clone())?;
    a.connect(first.clone(), 2)?;
    let old_input = a.input(BTreeMap::from([("move_x".into(), 1.)]))?;
    server.submit(&ticket("alice"), old_input.clone())?;
    server.tick()?;
    let before = server.simulation().try_checkpoint()?;
    let ticket_epoch = server
        .prepare_world_transition(OUT, server.world_observation().unwrap().epoch)?
        .epoch;
    let candidate =
        server.prepared_world_view("alice", &ticket("alice"), first.generation, ticket_epoch)?;
    if !candidate.entities.contains_key(DECOR) || server.simulation().try_checkpoint()? != before {
        return Err("Prepared world changed authority or omitted destination".into());
    }
    let pending = server.poll_view("alice", &ticket("alice"), first.generation)?;
    a.receive(pending.clone())?;
    if a.input(BTreeMap::new()).is_ok()
        || server.submit(&ticket("alice"), old_input.clone()).is_ok()
    {
        return Err("Travel admitted frozen input".into());
    }
    server.ready_for_world("alice", &ticket("alice"), first.generation, ticket_epoch)?;
    if server.activate_ready_world()? {
        return Err("Travel ignored missing peer readiness".into());
    }
    server.tick()?;
    if server.simulation().engine().tick() != before.tick {
        return Err("Waiting travel advanced simulation".into());
    }
    server.ready_for_world("bob", &ticket("bob"), bob.generation, ticket_epoch)?;
    if !server.activate_ready_world()? {
        return Err("Ready world did not activate".into());
    }
    let active = server.poll_view("alice", &ticket("alice"), first.generation)?;
    a.receive(active.clone())?;
    if active.tick != before.tick
        || active.ownership_epoch <= first.ownership_epoch
        || active.world.as_ref().unwrap().active_scene != DEST
        || server.submit(&ticket("alice"), old_input).is_ok()
    {
        return Err("Travel clock or stale input retirement failed".into());
    }
    if !a.receive(pending)?.ignored {
        return Err("Old world frame resurrected".into());
    }
    let save = server.save_world("network continuation")?;
    let mut restored = restored(save.clone())?;
    // Exact offline continuation; connections deliberately do not enter the save.
    for _ in 0..3 {
        server.tick()?;
        restored.tick()?;
    }
    if server.save_world("same")?.checkpoint != restored.save_world("same")?.checkpoint {
        return Err("Network world save continuation differs".into());
    }
    let continued = server.save_world("same")?;
    let epoch = server
        .prepare_world_transition(BACK, server.world_observation().unwrap().epoch)?
        .epoch;
    server.ready_for_world("alice", &ticket("alice"), first.generation, epoch)?;
    server.ready_for_world("bob", &ticket("bob"), bob.generation, epoch)?;
    server.activate_ready_world()?;
    restored.prepare_world_transition(BACK, restored.world_observation().unwrap().epoch)?;
    restored.activate_ready_world()?;
    if server.save_world("returned")?.checkpoint != restored.save_world("returned")?.checkpoint {
        return Err("Restored return travel differs".into());
    }
    Ok(
        json!({"passed":true,"initial":first,"candidate":candidate,"active":active,"save":save,"continued":continued,"returned":server.save_world("returned")?}),
    )
}
