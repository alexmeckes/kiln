use engine_core::{
    EngineBuilder, InputState, SystemDescriptor, Transform, component_contract,
    contracts::{BoundedU32, ComponentContract, Invariant, UnitInterval},
    typed_queries::Write,
    typed_system,
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};

pub const PLAYER: &str = "b6400000-0000-4000-8000-000000000001";
component_contract! {
    pub struct Charge {
        pub cells: BoundedU32<0, 8>,
        pub limit: BoundedU32<1, 8>,
        pub fraction: UnitInterval,
    }
    kind: "fixture.charge@1",
    requires: ["engine.transform3d@1"],
    validate: |charge| {
        if charge.cells.get() > charge.limit.get() {
            return Err("Charge exceeds capacity".into());
        }
        Ok(())
    },
}

pub struct ConsistentCharge;
impl Invariant for ConsistentCharge {
    const NAME: &'static str = "game.charge_fraction";
    type Subject = Charge;
    fn check(_: &str, charge: &Charge) -> Result<(), String> {
        let expected = charge.cells.get() as f32 / charge.limit.get() as f32;
        if charge.fraction.get().to_bits() != expected.to_bits() {
            return Err("Meter and cell count disagree".into());
        }
        Ok(())
    }
}

pub fn scene() -> Scene {
    let player = EntityDef {
        label: "Player".into(),
        parent: None,
        components: [
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (
                Charge::KIND.into(),
                json!({"cells":0,"limit":8,"fraction":0.0}),
            ),
        ]
        .into(),
    };
    Scene {
        schema_version: 1,
        id: "b6400000-0000-4000-8000-000000000000".into(),
        label: "Charge".into(),
        entities: [(PLAYER.into(), player)].into(),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut game = EngineBuilder::new();
    game.register_contract::<Charge>()?
        .register_action("charge", "Hold to build charge", 0.0, 1.0)?
        .add_invariant::<ConsistentCharge>()?;
    typed_system!(
        game,
        SystemDescriptor::new("game.charge"),
        Write<Charge>,
        (),
        |tick, _, charge| {
            let cells = charge.cells.get();
            let limit = charge.limit.get();
            let next = if tick.input.actions.get("charge").is_some_and(|x| *x > 0.5) {
                (cells + 1).min(limit)
            } else {
                cells.saturating_sub(1)
            };
            charge.cells = BoundedU32::new(next)?;
            charge.fraction = UnitInterval::new(next as f32 / limit as f32)?;
            Ok(())
        }
    )?;
    Ok(game)
}

pub fn run() -> Result<Value, String> {
    let game = builder()?;
    let effects = game.tick_effects()?;
    let mut runtime = game.build(scene(), 7)?;
    let mut hashes = vec![runtime.state_hash()?];
    let mut saves = Vec::new();
    for index in 0..16 {
        let input = InputState {
            actions: [("charge".into(), if index < 10 { 1. } else { 0. })].into(),
            ..Default::default()
        };
        let checkpoint = runtime.checkpoint()?;
        let bytes = serde_json::to_vec(&checkpoint).map_err(|e| e.to_string())?;
        let mut resumed = runtime
            .restored_candidate(serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)?;
        runtime.step(input.clone())?;
        resumed.step(input)?;
        if runtime.checkpoint()? != resumed.checkpoint()? {
            return Err("Continuation diverged".into());
        }
        hashes.push(runtime.state_hash()?);
        if index == 4 || index == 12 {
            saves.push(checkpoint);
        }
    }
    Ok(
        json!({"effects":effects,"schema":Charge::descriptor(),"hashes":hashes,
        "saves":saves, "snapshot":runtime.snapshot()?}),
    )
}
