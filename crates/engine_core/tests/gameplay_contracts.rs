#[path = "../examples/support/gameplay_contracts.rs"]
mod fixture;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, contracts::ComponentContract};
use fixture::{Charge, ConsistentCharge, PLAYER, builder, scene};
use serde_json::json;

#[test]
fn generated_contract_is_identical_in_model_registry_and_live_engine() {
    let mut registry = engine_model::ComponentRegistry::new();
    registry.register_contract::<Charge>().unwrap();
    let mut game = builder().unwrap();
    let model = game.model_registry();
    assert_eq!(
        Charge::descriptor()["fields"]["cells"],
        json!({"type":"integer","minimum":0,"maximum":8})
    );
    let good = json!({"cells":1,"limit":2,"fraction":0.5});
    for data in [
        good.clone(),
        json!({"cells":3,"limit":1,"fraction":0.5}),
        json!({"cells":-1,"limit":2,"fraction":0.5}),
        json!({"cells":1,"limit":2,"fraction":1.1}),
        json!({"cells":1,"limit":2}),
        json!({"cells":1,"limit":2,"fraction":0.5,"extra":true}),
    ] {
        for reg in [&registry, model] {
            assert_eq!(
                reg.validate_component(Charge::KIND, &data).is_empty(),
                data == good,
                "{data}"
            );
        }
    }
    assert!(game.register_contract::<Charge>().is_err());
    assert!(game.add_invariant::<ConsistentCharge>().is_err());
    assert!(
        EngineBuilder::new()
            .add_invariant::<ConsistentCharge>()
            .is_err()
    );
    let result = fixture::run().unwrap();
    assert_eq!(result["hashes"].as_array().unwrap().len(), 17);
    assert_eq!(
        result["effects"]["game.charge"]["writes"],
        json!([Charge::KIND])
    );
    assert_eq!(
        result["snapshot"]["scene"]["entities"][PLAYER]["components"][Charge::KIND]["cells"],
        2
    );
}

#[test]
fn named_invariants_reject_bad_initial_state_edits_and_runtime_writes() {
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(Charge::KIND)
        .unwrap()["fraction"] = json!(0.5);
    let err = builder().unwrap().build(invalid, 7).err().unwrap();
    assert!(
        err.contains("game.charge_fraction") && err.contains(PLAYER),
        "{err}"
    );
    let mut game = builder().unwrap();
    game.add_system(
        SystemDescriptor::new("game.break").after("game.charge"),
        |world, _| {
            world.get_mut::<Charge>(PLAYER).unwrap().fraction = 0.25.try_into()?;
            Ok(())
        },
    )
    .unwrap();
    let mut sim = game.build(scene(), 7).unwrap();
    let original = sim.state_hash().unwrap();
    assert!(
        sim.edited_candidate(|world| {
            world.get_mut::<Charge>(PLAYER).unwrap().fraction = 0.75.try_into()?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(sim.state_hash().unwrap(), original);
    assert!(
        sim.step(InputState::default())
            .unwrap_err()
            .contains("game.charge_fraction")
    );
}
