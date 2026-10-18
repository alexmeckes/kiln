//! Engine-only lifecycle probe. Host preload hints remain private; peers receive
//! only reviewed projections. No game project, transport service or renderer.
#[allow(dead_code)]
#[path = "network_pages_fixture.rs"]
mod pages_fixture;
use engine_core::{Sprite, Transform};
use engine_features::terrain::stream::{TerrainChunk, TerrainStreamState};
use engine_runtime::{
    network::*,
    session::{SessionSave, WorldBundle, WorldSession},
};
use pages_fixture::base;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const SPRITE: &str = "e7800000-0000-4000-8000-000000000040";
const TEXTURES: [&[u8]; 2] = [
    include_bytes!("../../../../test-assets/environment/warm.png"),
    include_bytes!("../../../../test-assets/environment/cool.png"),
];

fn assets() -> BTreeMap<String, Vec<u8>> {
    TEXTURES
        .iter()
        .map(|b| (format!("{:x}", Sha256::digest(b)), b.to_vec()))
        .collect()
}
fn bundle() -> (WorldBundle, BTreeMap<String, String>) {
    let (mut bundle, pages) = pages_fixture::bundle();
    for (scene, bytes) in [base::ROOT, base::DEST].into_iter().zip(TEXTURES) {
        let texture = format!("{:x}", Sha256::digest(bytes));
        bundle.scenes.get_mut(scene).unwrap().entities.insert(
            SPRITE.into(),
            serde_json::from_value(json!({"label":"Lifecycle texture","components":{
                "engine.transform3d@1":Transform::default(),
                "engine.sprite@1":Sprite {texture,..Default::default()},
                NETWORK_VISIBILITY:{"audience":"public","presentation":true,"always_relevant":true}
            }}))
            .unwrap(),
        );
    }
    (bundle, pages)
}
fn world(save: Option<SessionSave>) -> Result<WorldSession, String> {
    let mut builder = base::builder()?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    let (bundle, _) = bundle();
    match save {
        Some(save) => WorldSession::from_builder_save(bundle, save, builder),
        None => WorldSession::from_builder(bundle, 7, builder),
    }
    .map_err(|e| e.to_string())
}
fn server(world: WorldSession, session: &str) -> Result<NetworkServer, String> {
    let mut server = NetworkServer::from_world(
        world,
        session.into(),
        BTreeMap::from([
            ("alice".into(), base::ticket("alice")),
            ("bob".into(), base::ticket("bob")),
        ]),
    )?;
    let mut policy = base::view_fixture::policy();
    policy.public_assets = assets().into_keys().collect();
    server.configure_view(policy)?;
    Ok(server)
}
fn ensure(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn connect(server: &mut NetworkServer) -> Result<Vec<ViewClient>, String> {
    let identity = server.view_identity()?;
    ["alice", "bob"]
        .into_iter()
        .map(|peer| {
            let mut client = ViewClient::new(server.session().into(), identity.clone())?;
            client.connect(
                server.connect_view(peer, &base::ticket(peer), &identity)?,
                1,
            )?;
            Ok(client)
        })
        .collect()
}
fn sync(server: &mut NetworkServer, clients: &mut [ViewClient]) -> Result<Value, String> {
    let mut frames = Vec::new();
    let expected: std::collections::BTreeSet<_> = server
        .simulation()
        .engine()
        .world()
        .query::<TerrainChunk>()
        .into_iter()
        .collect();
    for client in clients {
        let old = client.frame()?.clone();
        let frame = server.poll_view(&old.peer, &base::ticket(&old.peer), old.generation)?;
        ensure(
            !serde_json::to_string(&frame)
                .unwrap()
                .contains("DO_NOT_SHIP"),
            "Private data escaped projection",
        )?;
        let visible: std::collections::BTreeSet<_> = frame
            .entities
            .iter()
            .filter(|(_, entity)| {
                entity
                    .presentation
                    .as_ref()
                    .is_some_and(|p| p.terrain.is_some())
            })
            .map(|(id, _)| id.clone())
            .collect();
        ensure(
            visible == expected,
            "Peer projection retained or omitted resident terrain",
        )?;
        client.receive(frame.clone())?;
        frames.push(frame);
    }
    Ok(json!(frames))
}
fn position(server: &NetworkServer, entity: &str) -> f32 {
    server
        .simulation()
        .engine()
        .world()
        .get::<Transform>(entity)
        .unwrap()
        .translation[0]
}
fn residency(server: &NetworkServer, x: i32) -> Result<Value, String> {
    let w = server.simulation().engine().world();
    let chunks = w.query::<TerrainChunk>();
    ensure(
        chunks.len() == 1,
        "Expected exactly one resident terrain chunk",
    )?;
    let chunk = w.get::<TerrainChunk>(&chunks[0]).unwrap();
    let state = w.get::<TerrainStreamState>(&chunk.owner).unwrap();
    ensure(
        state.pages.len() == 1,
        "Unloaded terrain bytes retained in active state",
    )?;
    let hit = engine_physics::filtered_ray_cast(
        w,
        &engine_physics::RayQuery3d {
            origin: [x as f32 * 4. + 1., 10., 1.],
            ..Default::default()
        },
    )?
    .ok_or("Resident terrain lost its collider")?;
    ensure(
        hit.entity_id == chunks[0],
        "Resident terrain collider identity differs",
    )?;
    let absent = if x == 0 { 2 } else { 0 };
    ensure(
        engine_physics::filtered_ray_cast(
            w,
            &engine_physics::RayQuery3d {
                origin: [absent as f32 * 4. + 1., 10., 1.],
                ..Default::default()
            },
        )?
        .is_none(),
        "Unloaded terrain retained a physics collider",
    )?;
    Ok(json!({"entities":chunks,"page_hashes":state.pages.keys().collect::<Vec<_>>(),"hit":hit}))
}

pub struct Lifecycle {
    live: NetworkServer,
    clients: Vec<ViewClient>,
    restored: Option<(NetworkServer, Vec<ViewClient>)>,
    bootstrap: Value,
    stage: u8,
}
impl Lifecycle {
    pub fn new() -> Result<Self, String> {
        let world = world(None)?;
        let before = world.save_game("preload").map_err(|e| e.to_string())?;
        let preload = world.preload_plan().map_err(|e| e.to_string())?;
        ensure(
            json!(world.save_game("preload").map_err(|e| e.to_string())?) == json!(before),
            "Preloading changed authority",
        )?;
        ensure(
            preload.assets.len() == 1
                && preload
                    .assets
                    .iter()
                    .all(|a| a.kind == engine_model::AssetKind::Texture),
            "Preload leaked terrain source pages",
        )?;
        let mut live = server(world, "lifecycle-original")?;
        pages_fixture::deliver(&mut live, &bundle().1)?;
        let mut clients = connect(&mut live)?;
        let views = sync(&mut live, &mut clients)?;
        let bootstrap = json!({"preload":preload,"assets":assets(),"views":views,"residency":residency(&live,0)?});
        Ok(Self {
            live,
            clients,
            restored: None,
            bootstrap,
            stage: 0,
        })
    }
    pub fn bootstrap(&self) -> Value {
        self.bootstrap.clone()
    }

    pub fn travel(&mut self) -> Result<Value, String> {
        ensure(self.stage == 0, "Travel is out of order")?;
        let before = self.live.save_world("source")?;
        let old_packet = self.clients[0].input(BTreeMap::from([("move_x".into(), 1.)]))?;
        self.live
            .submit(&base::ticket("alice"), old_packet.clone())?;
        let epoch = self
            .live
            .prepare_world_transition(base::OUT, self.live.world_observation().unwrap().epoch)?
            .epoch;
        let canceled_plan = self.live.page_plan()?.ok_or("Missing candidate pages")?;
        self.live.cancel_world_transition(epoch)?;
        let epoch = self
            .live
            .prepare_world_transition(base::OUT, self.live.world_observation().unwrap().epoch)?
            .epoch;
        ensure(
            self.live.admit_pages(&canceled_plan, &bundle().1).is_err(),
            "Canceled page delivery accepted",
        )?;
        let current_plan = self.live.page_plan()?.ok_or("Missing retry pages")?;
        ensure(
            self.live
                .admit_pages(&current_plan, &BTreeMap::new())
                .is_err(),
            "Incomplete pages accepted",
        )?;
        let a = self.clients[0].frame()?.clone();
        ensure(
            self.live
                .ready_for_world("alice", &base::ticket("alice"), a.generation, epoch)
                .is_err(),
            "Readiness bypassed page admission",
        )?;
        let frozen = sync(&mut self.live, &mut self.clients)?;
        self.live.tick()?;
        ensure(
            self.live.simulation().try_checkpoint()? == before.checkpoint,
            "Waiting travel changed source state",
        )?;
        pages_fixture::deliver(&mut self.live, &bundle().1)?;
        let candidate =
            self.live
                .prepared_world_view("alice", &base::ticket("alice"), a.generation, epoch)?;
        self.live
            .ready_for_world("alice", &base::ticket("alice"), a.generation, epoch)?;
        ensure(
            !self.live.activate_ready_world()?,
            "Travel ignored missing Bob readiness",
        )?;
        let identity = self.live.view_identity()?;
        let rejoined = self
            .live
            .connect_view("alice", &base::ticket("alice"), &identity)?;
        self.clients[0].connect(rejoined.clone(), 1)?;
        ensure(
            self.live
                .ready_for_world("alice", &base::ticket("alice"), a.generation, epoch)
                .is_err(),
            "Obsolete generation acknowledged travel",
        )?;
        let b = self.clients[1].frame()?.clone();
        self.live
            .ready_for_world("bob", &base::ticket("bob"), b.generation, epoch)?;
        ensure(
            !self.live.activate_ready_world()?,
            "Reconnect inherited old readiness",
        )?;
        self.live
            .ready_for_world("alice", &base::ticket("alice"), rejoined.generation, epoch)?;
        ensure(
            self.live.activate_ready_world()?,
            "Ready world failed to activate",
        )?;
        ensure(
            self.live
                .submit(&base::ticket("alice"), old_packet)
                .is_err(),
            "Old input survived travel",
        )?;
        let views = sync(&mut self.live, &mut self.clients)?;
        let old_bob: ViewFrame = serde_json::from_value(frozen[1].clone()).unwrap();
        ensure(
            self.clients[1].receive(old_bob)?.ignored,
            "Delayed source frame resurrected",
        )?;
        ensure(
            self.live.simulation().engine().tick() == before.checkpoint.tick,
            "Travel changed the simulation clock",
        )?;
        self.stage = 1;
        Ok(
            json!({"candidate":candidate,"views":views,"residency":residency(&self.live,2)?,"save":self.live.save_world("destination")?}),
        )
    }

    pub fn restore(&mut self) -> Result<Value, String> {
        ensure(self.stage == 1, "Restore is out of order")?;
        // Complete a real input tick before serializing the full solver/session.
        let packet = self.clients[0].input(BTreeMap::from([("move_x".into(), 1.)]))?;
        self.live.submit(&base::ticket("alice"), packet.clone())?;
        self.live.tick()?;
        self.live.tick()?;
        ensure(
            position(&self.live, base::ALICE_ENTITY) > 0.,
            "Destination input did not move its owned entity",
        )?;
        let save = self.live.save_world("checkpoint")?;
        let serialized = serde_json::to_string(&save).map_err(|e| e.to_string())?;
        ensure(
            !serialized.contains("fixture-only-"),
            "Invitation entered session save",
        )?;
        let restored_world = world(Some(
            serde_json::from_str(&serialized).map_err(|e| e.to_string())?,
        ))?;
        let preload = restored_world.preload_plan().map_err(|e| e.to_string())?;
        let mut restored = server(restored_world, "lifecycle-restored")?;
        let mut clients = connect(&mut restored)?;
        ensure(
            restored.submit(&base::ticket("alice"), packet).is_err(),
            "Old session input entered restored authority",
        )?;
        let views = sync(&mut restored, &mut clients)?;
        for _ in 0..3 {
            self.live.tick()?;
            restored.tick()?;
            ensure(
                json!(self.live.save_world("same")?) == json!(restored.save_world("same")?),
                "Exact saved continuation diverged",
            )?;
        }
        let result = json!({"preload":preload,"views":views,"save":save,"continued":restored.save_world("continued")?,"residency":residency(&restored,2)?});
        self.restored = Some((restored, clients));
        self.stage = 2;
        Ok(result)
    }

    pub fn return_world(&mut self) -> Result<Value, String> {
        ensure(self.stage == 2, "Return is out of order")?;
        let (restored, clients) = self.restored.as_mut().unwrap();
        let mut views = Vec::new();
        for (server, clients) in [(&mut self.live, &mut self.clients), (restored, clients)] {
            let epoch = server
                .prepare_world_transition(base::BACK, server.world_observation().unwrap().epoch)?
                .epoch;
            pages_fixture::deliver(server, &bundle().1)?;
            for client in clients.iter() {
                let f = client.frame()?;
                server.ready_for_world(&f.peer, &base::ticket(&f.peer), f.generation, epoch)?;
            }
            ensure(server.activate_ready_world()?, "Return barrier failed")?;
            views.push(sync(server, clients)?);
            // Actual control resumes in both the uninterrupted and restored sessions.
            let before = [
                position(server, base::ALICE_ENTITY),
                position(server, base::BOB_ENTITY),
            ];
            for client in clients.iter_mut() {
                let packet = client.input(BTreeMap::from([("move_x".into(), -1.)]))?;
                server.submit(&base::ticket(&packet.peer), packet)?;
            }
            server.tick()?;
            server.tick()?;
            ensure(
                position(server, base::ALICE_ENTITY) < before[0]
                    && position(server, base::BOB_ENTITY) < before[1],
                "Resumed peer input did not move both owners",
            )?;
            residency(server, 0)?;
        }
        ensure(
            json!(self.live.save_world("returned")?)
                == json!(self.restored.as_ref().unwrap().0.save_world("returned")?),
            "Return with resumed inputs diverged",
        )?;
        self.stage = 3;
        Ok(
            json!({"views":views,"residency":residency(&self.live,0)?,"save":self.live.save_world("returned")?,"passed":true}),
        )
    }
}
pub fn run() -> Result<Value, String> {
    let mut lifecycle = Lifecycle::new()?;
    Ok(json!([
        lifecycle.bootstrap(),
        lifecycle.travel()?,
        lifecycle.restore()?,
        lifecycle.return_world()?
    ]))
}
