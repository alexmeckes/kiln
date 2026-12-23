#![allow(dead_code)]
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_runtime::{Simulation, network::*};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const ALICE_ENTITY: &str = "e7800000-0000-4000-8000-000000000001";
pub const BOB_ENTITY: &str = "e7800000-0000-4000-8000-000000000002";
pub fn ticket(peer: &str) -> String {
    format!("fixture-only-{peer}-invitation-0000000000000000")
}
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e7800000-0000-4000-8000-000000000000","label":"Network ownership fixture","entities":{
 ALICE_ENTITY:{"label":"Alice owned probe","components":{"engine.transform3d@1":Transform::default(),NETWORK_OWNER:{"peer":"alice"}}},
 BOB_ENTITY:{"label":"Bob owned probe","components":{"engine.transform3d@1":Transform{translation:[0.,2.,0.],..Default::default()},NETWORK_OWNER:{"peer":"bob"}}}
}})).unwrap()
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"network-fixture-v1")?)?;
    b.add_plugin(NetworkPlugin)?;
    b.register_action("move_x", "Fixture movement", -1., 1.)?;
    b.add_system(
        SystemDescriptor::new("fixture.network_motion")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |w, c| {
            for id in w.query::<NetworkOwner>() {
                let dx = owned_action(w, &id, "move_x");
                w.get_mut::<Transform>(&id)
                    .ok_or("Missing fixture pose")?
                    .translation[0] += dx * c.dt * 3.;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn simulation() -> Result<Simulation, String> {
    Simulation::from_builder(builder()?, scene(), 81)
}
pub fn server() -> Result<NetworkServer, String> {
    NetworkServer::new(
        simulation()?,
        "fixture-session".into(),
        BTreeMap::from([
            ("alice".into(), ticket("alice")),
            ("bob".into(), ticket("bob")),
        ]),
    )
}
pub fn actions(value: f32) -> Actions {
    BTreeMap::from([("move_x".into(), value)])
}
pub fn run() -> Result<Value, String> {
    let mut server = server()?;
    let identity = server.identity().clone();
    let mut a = simulation()?;
    let mut b = simulation()?;
    let aw = server.connect("alice", &ticket("alice"), &identity)?;
    let bw = server.connect("bob", &ticket("bob"), &identity)?;
    let mut ac = PredictedClient::connect(&mut a, aw, 2)?;
    let mut bc = PredictedClient::connect(&mut b, bw, 2)?;
    let mut delayed = vec![];
    let mut old = None;
    let mut reports = vec![];
    for tick in 0..48 {
        let ap = ac.predict(&mut a, actions(1.))?;
        let bp = bc.predict(&mut b, actions(-0.5))?;
        if tick % 9 != 0 {
            delayed.push((tick + if tick % 4 == 0 { 4 } else { 0 }, ap));
        }
        if tick % 7 != 0 {
            server.submit(&ticket("bob"), bp.clone())?;
            if tick % 5 == 0 && server.submit(&ticket("bob"), bp)? != InputAdmission::Duplicate {
                return Err("Duplicate admission failed".into());
            }
        }
        let mut retained = vec![];
        for (due, packet) in delayed {
            if due <= tick {
                server.submit(&ticket("alice"), packet)?;
            } else {
                retained.push((due, packet));
            }
        }
        delayed = retained;
        server.tick()?;
        let ack = ac.acknowledged_frame()?;
        let update = server.poll_update("alice", &ticket("alice"), ac.generation(), Some(&ack))?;
        let update: FrameUpdate =
            serde_json::from_str(&serde_json::to_string(&update).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let af = update.reconstruct(Some(ac.authoritative_frame()))?;
        let bf = server.poll("bob", &ticket("bob"), bc.generation())?;
        let report = ac.receive_update(&mut a, update)?;
        bc.receive(&mut b, bf)?;
        if let Some(stale) = old.take()
            && !ac.receive(&mut a, stale)?.ignored
        {
            return Err("Old snapshot was not ignored".into());
        }
        old = Some(af);
        if tick % 8 == 0 {
            reports.push(json!({"receipt":report,"server":server.simulation().try_checkpoint()?,"prediction":a.try_checkpoint()?}));
        }
    }
    for (_, packet) in delayed {
        server.submit(&ticket("alice"), packet)?;
    }
    for _ in 0..12 {
        server.tick()?;
    }
    let last = server.poll("alice", &ticket("alice"), ac.generation())?;
    let report = ac.receive(&mut a, last)?;
    bc.receive(&mut b, server.poll("bob", &ticket("bob"), bc.generation())?)?;
    if a.try_checkpoint()? != server.simulation().try_checkpoint()?
        || b.try_checkpoint()? != a.try_checkpoint()?
    {
        return Err("Clients failed to converge to complete authoritative state".into());
    }
    if report.corrections == 0 {
        return Err("Fault injection did not exercise correction".into());
    }
    let converged = server.simulation().try_checkpoint()?;
    let old_packet = ac.predict(&mut a, actions(1.))?;
    server.transfer(ALICE_ENTITY, "bob")?;
    let frame = server.poll("alice", &ticket("alice"), ac.generation())?;
    ac.receive(&mut a, frame)?;
    if server.submit(&ticket("alice"), old_packet.clone()).is_ok() {
        return Err("Old ownership input was accepted".into());
    }
    let welcome = server.connect("alice", &ticket("alice"), &identity)?;
    let mut reconnected = PredictedClient::connect(&mut a, welcome, 2)?;
    if server.submit(&ticket("alice"), old_packet).is_ok() {
        return Err("Old generation was accepted".into());
    }
    let packet = reconnected.predict(&mut a, actions(1.))?;
    server.submit(&ticket("alice"), packet)?;
    let before = server
        .simulation()
        .engine()
        .world()
        .get::<Transform>(ALICE_ENTITY)
        .unwrap()
        .clone();
    for _ in 0..4 {
        server.tick()?;
    }
    if &before
        != server
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ENTITY)
            .unwrap()
    {
        return Err("Transferred entity still responded to previous peer".into());
    }
    reconnected.receive(
        &mut a,
        server.poll("alice", &ticket("alice"), reconnected.generation())?,
    )?;
    Ok(
        json!({"frames":reports,"converged":converged,"correction":report,"transferred":server.simulation().try_checkpoint()?,"client":a.try_checkpoint()?}),
    )
}
