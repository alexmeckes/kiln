#![allow(dead_code)]
use engine_core::{Component, Transform};
use engine_runtime::{Simulation, network::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[path = "network_fixture.rs"]
pub mod base;
pub use base::{ALICE_ENTITY, BOB_ENTITY, ticket};
pub const PRIVATE: &str = "e7800000-0000-4000-8000-000000000003";
pub const INVENTORY: &str = "e7800000-0000-4000-8000-000000000004";
pub const DATA: &str = "fixture.private_data@1";
pub const SCORES: &str = "fixture.scores@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct PrivateData {
    pub health: u32,
    pub inventory: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scores {
    pub round: u32,
    pub server_secret: String,
    pub players: BTreeMap<String, Value>,
}
pub fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut b = base::builder()?;
    b.register_component::<PrivateData>(
        DATA,
        json!({"fields":{"health":"u32","inventory":"string"}}),
        |_| Ok(()),
    )?;
    b.register_resource(
        SCORES,
        Scores {
            round: 1,
            server_secret: "DO_NOT_SHIP_SERVER_SECRET".into(),
            players: BTreeMap::from([
                (
                    "alice".into(),
                    json!({"credits":12,"password":"DO_NOT_SHIP_ALICE"}),
                ),
                (
                    "bob".into(),
                    json!({"credits":99,"password":"DO_NOT_SHIP_BOB"}),
                ),
            ]),
        },
        |_| Ok(()),
    )?;
    Ok(b)
}
pub fn scene() -> engine_model::Scene {
    let mut s = base::scene();
    for (id, x) in [(ALICE_ENTITY, 0.), (BOB_ENTITY, 10.)] {
        let e = s.entities.get_mut(id).unwrap();
        e.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [x, 0., 0.],
                ..Default::default()
            }),
        );
        e.components.insert(
            "engine.shape@1".into(),
            json!({"kind":"box","color":if id==ALICE_ENTITY {[0.2,0.8,0.5]}else{[0.8,0.5,0.2]}}),
        );
        e.components.insert(
            NETWORK_VISIBILITY.into(),
            json!(NetworkVisibility {
                audience: ViewAudience::Public,
                presentation: true,
                always_relevant: id == ALICE_ENTITY,
                ..Default::default()
            }),
        );
        e.components.insert(
            DATA.into(),
            json!(PrivateData {
                health: 100,
                inventory: if id == ALICE_ENTITY {
                    "ALICE_INVENTORY".into()
                } else {
                    "BOB_INVENTORY".into()
                }
            }),
        );
    }
    let template = s.entities[ALICE_ENTITY].clone();
    let mut secret = template.clone();
    secret.components.remove(NETWORK_VISIBILITY);
    secret.components.remove(NETWORK_OWNER);
    secret.label = "DO_NOT_SHIP_HIDDEN_LABEL".into();
    secret.components.insert(
        DATA.into(),
        json!(PrivateData {
            health: 999,
            inventory: "DO_NOT_SHIP_HIDDEN_ENTITY".into()
        }),
    );
    s.entities.insert(PRIVATE.into(), secret);
    let mut inventory = template;
    inventory.parent = Some(ALICE_ENTITY.into());
    inventory.components.remove(NETWORK_OWNER);
    inventory.components.insert(
        NETWORK_VISIBILITY.into(),
        json!(NetworkVisibility {
            audience: ViewAudience::Owner,
            always_relevant: true,
            ..Default::default()
        }),
    );
    s.entities.insert(INVENTORY.into(), inventory);
    s
}
pub fn policy() -> ReplicationViewPolicy {
    ReplicationViewPolicy {
        components: BTreeMap::from([(
            DATA.into(),
            ViewFields {
                public: vec!["/health".into()],
                owner: vec!["/inventory".into()],
            },
        )]),
        resources: BTreeMap::from([(
            SCORES.into(),
            ViewResource {
                public: vec!["/round".into()],
                peer_map: Some("/players".into()),
                peer_fields: vec!["/credits".into()],
            },
        )]),
        ..Default::default()
    }
}
pub fn server() -> Result<NetworkServer, String> {
    let simulation = Simulation::from_builder(builder()?, scene(), 99)?;
    let mut server = NetworkServer::new(
        simulation,
        "private-fixture".into(),
        BTreeMap::from([
            ("alice".into(), ticket("alice")),
            ("bob".into(), ticket("bob")),
        ]),
    )?;
    server.configure_view(policy())?;
    for (peer, id) in [("alice", ALICE_ENTITY), ("bob", BOB_ENTITY)] {
        server.set_peer_interest(
            peer,
            PeerInterest {
                anchor: id.into(),
                radius: 3.,
                groups: 1,
            },
        )?;
    }
    Ok(server)
}
pub fn run() -> Result<Value, String> {
    let mut s = server()?;
    let identity = s.view_identity()?;
    let a = s.connect_view("alice", &ticket("alice"), &identity)?;
    let b = s.connect_view("bob", &ticket("bob"), &identity)?;
    let awire = serde_json::to_string(&a).map_err(|e| e.to_string())?;
    let bwire = serde_json::to_string(&b).map_err(|e| e.to_string())?;
    if awire.contains("DO_NOT_SHIP")
        || bwire.contains("DO_NOT_SHIP")
        || awire.contains("BOB_INVENTORY")
        || bwire.contains("ALICE_INVENTORY")
        || a.entities.contains_key(BOB_ENTITY)
        || b.entities.contains_key(INVENTORY)
        || a.entities.contains_key(PRIVATE)
    {
        return Err("Private state escaped projection".into());
    }
    if a.resources[SCORES].peer["/credits"] != 12 || b.resources[SCORES].peer["/credits"] != 99 {
        return Err("Peer resources mixed".into());
    }
    let full_identity = s.identity().clone();
    if s.connect("alice", &ticket("alice"), &full_identity).is_ok()
        || s.poll("alice", &ticket("alice"), a.generation).is_ok()
        || s.poll_update("alice", &ticket("alice"), a.generation, None)
            .is_ok()
    {
        return Err("Private session exposed full checkpoint".into());
    }
    let mut client = ViewClient::new(s.session().into(), identity)?;
    client.connect(a.clone(), 2)?;
    let input = client.input(base::actions(1.))?;
    s.submit(&ticket("alice"), input)?;
    for _ in 0..3 {
        s.tick()?;
    }
    let moved = s.poll_view("alice", &ticket("alice"), a.generation)?;
    client.receive(moved.clone())?;
    if moved.entities[ALICE_ENTITY]
        .presentation
        .as_ref()
        .unwrap()
        .translation[0]
        <= 0.
    {
        return Err("View input did not move authoritative owner".into());
    }
    s.set_peer_interest(
        "alice",
        PeerInterest {
            anchor: ALICE_ENTITY.into(),
            radius: 20.,
            groups: 1,
        },
    )?;
    let entered = s.poll_view("alice", &ticket("alice"), a.generation)?;
    if !entered.entities.contains_key(BOB_ENTITY)
        || entered.entities[BOB_ENTITY].fields[DATA].contains_key("/inventory")
    {
        return Err("Interest entry exposed another owner's private fields".into());
    }
    client.receive(entered.clone())?;
    s.set_peer_interest(
        "alice",
        PeerInterest {
            anchor: ALICE_ENTITY.into(),
            radius: 1.,
            groups: 1,
        },
    )?;
    let exited = s.poll_view("alice", &ticket("alice"), a.generation)?;
    client.receive(exited.clone())?;
    if client.frame()?.entities.contains_key(BOB_ENTITY) {
        return Err("Interest exit retained hidden entity".into());
    }
    if !client.receive(entered.clone())?.ignored {
        return Err("Stale view resurrected hidden entity".into());
    }
    Ok(
        json!({"passed":true,"initial_alice":a,"initial_bob":b,"moved":moved,"entered":entered,"exited":exited,"server_checkpoint":s.simulation().try_checkpoint()?}),
    )
}
