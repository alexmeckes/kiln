//! Engine-only composition proof: no game, assets or independent Cargo cache.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform,
    activation::ActivationPlugin,
    messages::{Message, SubscriptionId},
    processing::ProcessMode,
    queries::RuntimeQuery,
    reparent::ReparentMode,
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const ROOT: &str = "ca000000-0000-4000-8000-000000000001";
pub const CHILD: &str = "ca000000-0000-4000-8000-000000000002";
pub const OTHER: &str = "ca000000-0000-4000-8000-000000000003";
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    pub amount: i32,
}
impl Message for Notice {
    const NAME: &'static str = "fixture.notice@1";
    fn validate(&self) -> Result<(), String> {
        if self.amount < 0 {
            Err("Negative notice".into())
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Counts {
    pub game: u32,
    pub independent: u32,
    pub paused: u32,
    pub owned: u32,
    pub seconds: f32,
}
pub fn entity(parent: Option<&str>, x: f32) -> EntityDef {
    EntityDef {
        label: "Primitive probe".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [x, 0., 0.],
                ..Default::default()
            }),
        )]),
    }
}
pub fn scene() -> Scene {
    let mut s = engine_legacy::sample_scene();
    s.entities = BTreeMap::from([
        (ROOT.into(), entity(None, 4.)),
        (CHILD.into(), entity(Some(ROOT), 1.)),
        (OTHER.into(), entity(None, -3.)),
    ]);
    s
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    b.add_plugin(ActivationPlugin).unwrap();
    b.register_message::<Notice>().unwrap();
    b.add_plugin(TimePlugin {
        domains: vec![
            TimeDomain {
                name: "game".into(),
                pause_policy: PausePolicy::FollowPlayer,
                scale: 512,
            },
            TimeDomain {
                name: "ui".into(),
                pause_policy: PausePolicy::Independent,
                scale: 1024,
            },
        ],
    })
    .unwrap();
    b.register_resource("fixture.counts@1", Counts::default(), |_| Ok(()))
        .unwrap();
    b.add_system(SystemDescriptor::new("a.game"), |w, _| {
        w.resource_mut::<Counts>().unwrap().game += 1;
        Ok(())
    })
    .unwrap();
    b.add_system(
        SystemDescriptor::new("b.independent").in_domain("ui", ProcessMode::Always),
        |w, c| {
            let n = w.resource_mut::<Counts>().unwrap();
            n.independent += 1;
            n.seconds += c.dt;
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("c.paused").in_domain("ui", ProcessMode::WhenPaused),
        |w, c| {
            assert!(c.input.actions.is_empty());
            w.resource_mut::<Counts>().unwrap().paused += 1;
            Ok(())
        },
    )
    .unwrap();
    b.add_system(SystemDescriptor::new("d.owned").owned_by(CHILD), |w, _| {
        w.resource_mut::<Counts>().unwrap().owned += 1;
        Ok(())
    })
    .unwrap();
    b
}
pub fn engine() -> Engine {
    builder().build(scene(), 9).unwrap()
}
pub fn edit(e: &mut Engine, f: impl FnOnce(&mut EngineWorld) -> Result<(), String>) {
    *e = e.edited_candidate(f).unwrap();
}
pub fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
pub fn subscribe(e: &mut Engine, owner: &str) -> SubscriptionId {
    let mut id = None;
    edit(e, |w| {
        id = Some(w.subscribe_messages::<Notice>(Some(&w.entity_lifetime(owner).unwrap()))?);
        Ok(())
    });
    id.unwrap()
}
fn record(e: &mut Engine, label: &str, tape: &mut Vec<Value>) {
    let cp = e.checkpoint().unwrap();
    let snapshot = e.snapshot().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), serde_json::from_value(json!(cp)).unwrap())
        .unwrap();
    assert_eq!(cp, restored.checkpoint().unwrap());
    let mut continuation = vec![];
    for _ in 0..4 {
        step(e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
        continuation.push(e.checkpoint().unwrap());
    }
    tape.push(
        json!({"label":label,"checkpoint":cp,"snapshot":snapshot,"continuation":continuation}),
    );
    e.restore(cp).unwrap();
}
pub fn run() -> Value {
    let mut e = engine();
    let a = subscribe(&mut e, CHILD);
    let b = subscribe(&mut e, OTHER);
    let mut tape = vec![];
    edit(&mut e, |w| {
        w.publish_message(Notice { amount: 7 })?;
        assert!(w.read_messages::<Notice>(a, 8)?.is_empty());
        Ok(())
    });
    record(&mut e, "pending_broadcast", &mut tape);
    step(&mut e);
    edit(&mut e, |w| {
        assert_eq!(w.read_messages::<Notice>(a, 8)?[0].payload.amount, 7);
        w.acknowledge_messages::<Notice>(a, 1)?;
        w.pause_subscription::<Notice>(b, true)?;
        w.publish_message(Notice { amount: 11 })?;
        Ok(())
    });
    e.set_player_paused(true).unwrap();
    assert!(e.needs_paused_steps());
    let tick = e.tick();
    step(&mut e);
    assert_eq!(e.tick(), tick);
    assert_eq!(e.world().resource::<Counts>().unwrap().paused, 1);
    record(&mut e, "paused_schedule_and_subscriber_backlog", &mut tape);
    edit(&mut e, |w| {
        assert!(w.read_messages::<Notice>(b, 8)?.is_empty());
        w.pause_subscription::<Notice>(b, false)?;
        assert_eq!(w.read_messages::<Notice>(b, 8)?.len(), 2);
        w.acknowledge_messages::<Notice>(b, 2)?;
        Ok(())
    });
    record(&mut e, "independent_acknowledgement", &mut tape);
    e.set_player_paused(false).unwrap();
    let query = RuntimeQuery {
        all: vec!["engine.transform3d@1".into()],
        subtree: Some(ROOT.into()),
        active_only: true,
        ..Default::default()
    };
    let observation = e.world().observe_query(query).unwrap();
    assert_eq!(observation.members.len(), 2);
    edit(&mut e, |w| w.set_entity_active(ROOT, false));
    let changes = e.world().query_changes(&observation).unwrap();
    assert_eq!(changes.removed.len(), 2);
    let owned = e.world().resource::<Counts>().unwrap().owned;
    step(&mut e);
    assert_eq!(owned, e.world().resource::<Counts>().unwrap().owned);
    record(&mut e, "inherited_activation_and_query_removal", &mut tape);
    edit(&mut e, |w| {
        let before = w.world_matrix(CHILD)?;
        w.reparent(CHILD, Some(OTHER), ReparentMode::KeepWorld)?;
        assert_eq!(before, w.world_matrix(CHILD)?);
        assert!(w.is_entity_active(CHILD));
        Ok(())
    });
    step(&mut e);
    assert!(e.world().resource::<Counts>().unwrap().owned > owned);
    record(&mut e, "world_preserving_attachment", &mut tape);
    let old = e.world().entity_lifetime(OTHER).unwrap();
    edit(&mut e, |w| {
        w.reparent(CHILD, None, ReparentMode::KeepWorld)?;
        w.despawn(OTHER)?;
        w.spawn(OTHER, entity(None, -3.))?;
        assert!(w.subscribe_messages::<Notice>(Some(&old)).is_err());
        Ok(())
    });
    step(&mut e);
    assert!(e.world().read_messages::<Notice>(b, 8).is_err());
    record(&mut e, "expired_subscription_and_uuid_reuse", &mut tape);
    json!({"passed":true,"tape":tape})
}
