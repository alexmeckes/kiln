//! Collection activation and live presentation proof on the existing UI lab.
use super::*;
use std::collections::BTreeMap;

fn install(sim: &mut Simulation) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let widget = world.get::<UiWidget>(LIST).unwrap();
        let UiWidgetKind::Collection { collection } = &widget.control else {
            unreachable!()
        };
        let mut collection = collection.clone();
        collection.max_selected = 0;
        let mut p = UiCollectionPresentation::default();
        let mut style = UiStyleRule::default();
        style.normal.background = Some([0.15, 0.3, 0.4, 1.]);
        style.pressed.background = Some([0.05, 0.15, 0.2, 1.]);
        style.focused.border_width = Some(2.);
        style.focused.border_color = Some([1., 0.8, 0.2, 1.]);
        p.buttons.push(UiCollectionButton {
            id: "buy".into(),
            width: 70.,
            inset: [3., 4., 3., 0.],
            style,
        });
        for n in 0..20 {
            p.items.insert(
                format!("item-{n}"),
                UiCollectionItemPresentation {
                    buttons: BTreeMap::from([(
                        "buy".into(),
                        UiCollectionButtonPresentation {
                            label: "12 K".into(),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
            );
        }
        // A button-only texture must be admitted even while its row is offscreen.
        p.items
            .get_mut("item-19")
            .unwrap()
            .buttons
            .get_mut("buy")
            .unwrap()
            .image = Some(UiImage {
            texture: presentation_trial::ICON.into(),
            size: [2, 2],
            source: [0, 0, 2, 2],
            insets: [0; 4],
            tint: [1.; 4],
            overlays: Vec::new(),
        });
        collection.presentation = Some(Box::new(p));
        let (widget, state) = replace_ui_collection(
            widget,
            world.get::<UiWidgetState>(LIST).unwrap(),
            collection,
            world.tick(),
        )?;
        world.insert(LIST, widget)?;
        world.insert(LIST, state)
    })?;
    Ok(())
}
fn activation(sim: &Simulation) -> UiCollectionActivation {
    let value = super::value(sim, LIST);
    UiCollectionActivation {
        owner_generation: value.owner_generation,
        source: value.source,
        item: "item-0".into(),
        button: "buy".into(),
    }
}
fn press(sim: &mut Simulation, activation: UiCollectionActivation) -> Result<(), String> {
    sim.engine_mut().step(InputState {
        messages: vec![ui_collection_activation_message(LIST, activation)?],
        ..Default::default()
    })?;
    Ok(())
}
fn presentation(sim: &mut Simulation, disabled: bool) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let widget = world.get::<UiWidget>(LIST).unwrap();
        let UiWidgetKind::Collection { collection } = &widget.control else {
            unreachable!()
        };
        let mut p = collection.presentation.clone().unwrap();
        let b = p
            .items
            .get_mut("item-0")
            .unwrap()
            .buttons
            .get_mut("buy")
            .unwrap();
        b.label = "15 K".into();
        b.disabled = disabled;
        let widget = update_ui_collection_presentation(
            widget,
            &BTreeMap::from([("item-0".into(), "Live price".into())]),
            Some(p),
        )?;
        world.insert(LIST, widget)
    })?;
    Ok(())
}
pub fn run(scene: &engine_model::Scene, cases: &mut Vec<Value>) -> Result<Value, String> {
    let mut sim = Simulation::new(scene.clone(), 17)?;
    install(&mut sim)?;
    let initial = sim.try_checkpoint()?;
    let intent = activation(&sim);
    let state = sim
        .engine()
        .world()
        .get::<UiWidgetState>(LIST)
        .unwrap()
        .clone();
    presentation(&mut sim, false)?;
    assert_eq!(
        sim.engine().world().get::<UiWidgetState>(LIST).unwrap(),
        &state
    );
    let price = sim.try_checkpoint()?;
    press(&mut sim, intent.clone())?;
    assert_eq!(
        sim.engine()
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events
            .len(),
        1
    );
    assert_eq!(
        sim.engine().world().get::<UiWidgetState>(LIST).unwrap(),
        &state
    );
    let admitted = sim.try_checkpoint()?;
    let saved = sim.save_game("Collection activation")?;
    sim.engine_mut().step(InputState::default())?;
    let continued = sim.try_checkpoint()?;
    sim.load_game(saved)?;
    assert_eq!(sim.try_checkpoint()?, admitted);
    sim.engine_mut().step(InputState::default())?;
    assert_eq!(sim.try_checkpoint()?, continued);
    assert!(
        sim.engine()
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    cases.push(json!({"name":"collection_price_update_activation_save_continuation","admitted":admitted,"continued":continued}));
    presentation(&mut sim, true)?;
    let disabled = sim.try_checkpoint()?;
    press(&mut sim, intent.clone())?;
    assert!(
        sim.engine()
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    presentation(&mut sim, false)?;
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let widget = world.get::<UiWidget>(LIST).unwrap();
        let UiWidgetKind::Collection { collection } = &widget.control else {
            unreachable!()
        };
        let mut items = collection.items.clone();
        items.swap(0, 1);
        let (widget, state) = replace_ui_collection_items(
            widget,
            world.get::<UiWidgetState>(LIST).unwrap(),
            items,
            world.tick(),
        )?;
        world.insert(LIST, widget)?;
        world.insert(LIST, state)
    })?;
    let structure = sim.try_checkpoint()?;
    press(&mut sim, intent)?;
    assert!(
        sim.engine()
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    cases.push(json!({"name":"collection_disabled_and_stale_structure_rejected","checkpoint":sim.try_checkpoint()?}));
    Ok(
        json!({"button_scene":scene,"button_checkpoint":initial,"button_price_changed":price,"button_structure_changed":structure,"button_disabled_changed":disabled}),
    )
}
