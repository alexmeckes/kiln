//! Rich cells extend the existing thousand-item UI lab, without game rules.
use super::*;
pub const ICON: &str = "9bf03372946a397bbabdc5fab90cc2fc38e9421342cab2b0cb11528d4b8da37f";
pub fn install(sim: &mut Simulation) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let widget = world.get::<UiWidget>(GRID).unwrap();
        let UiWidgetKind::Collection { collection } = &widget.control else {
            unreachable!()
        };
        let mut collection = collection.clone();
        let mut presentation = UiCollectionPresentation::default();
        presentation.style.font_size = Some(12.);
        presentation.style.normal.background = Some([0.04, 0.1, 0.16, 1.]);
        presentation.style.pressed.background = Some([0.3, 0.25, 0.05, 1.]);
        presentation.style.focused.border_color = Some([1., 0.8, 0.2, 1.]);
        presentation.style.focused.border_width = Some(2.);
        for index in 0..1000 {
            if index % 3 == 0 || index == 999 {
                presentation.items.insert(
                    format!("item-{index}"),
                    UiCollectionItemPresentation {
                        buttons: Default::default(),
                        secondary: "Rare".into(),
                        badge: format!("×{}", index + 1),
                        image: Some(UiImage {
                            texture: ICON.into(),
                            size: [2, 2],
                            source: [0, 0, 2, 2],
                            insets: [0; 4],
                            tint: [1.; 4],
                            overlays: Vec::new(),
                        }),
                    },
                );
            }
        }
        collection.presentation = Some(Box::new(presentation));
        let (widget, state) = replace_ui_collection(
            widget,
            world.get::<UiWidgetState>(GRID).unwrap(),
            collection,
            world.tick(),
        )?;
        world.insert(GRID, widget)?;
        world.insert(GRID, state)
    })?;
    Ok(())
}
pub fn run(
    scene: &engine_model::Scene,
    cases: &mut Vec<Value>,
) -> Result<engine_core::Checkpoint, String> {
    let mut sim = Simulation::new(scene.clone(), 17)?;
    install(&mut sim)?;
    let checkpoint = sim.try_checkpoint()?;
    let report = drag_trial::layout(&sim)?;
    let cells = &report.elements[GRID].collection.as_ref().unwrap().cells;
    assert!(cells[0].presentation.as_ref().unwrap().image.is_some());
    assert!(cells[1].presentation.as_ref().unwrap().image.is_none());
    assert_eq!(cells[0].presentation.as_ref().unwrap().texts.len(), 3);
    assert_eq!(cells[1].presentation.as_ref().unwrap().texts.len(), 1);
    assert_eq!(sim.try_checkpoint()?, checkpoint);
    cases.push(json!({"name":"rich_cells_shared_read_only_projection","view":report.elements[GRID].collection}));
    let input = super::input(
        &sim,
        GRID,
        UiCollectionCommand::ScrollTo {
            id: "item-999".into(),
        },
    )?;
    sim.engine_mut().step(input)?;
    let saved = sim.save_game("Rich collection")?;
    let before = drag_trial::layout(&sim)?;
    sim.load_game(saved)?;
    assert_eq!(
        serde_json::to_value(&before).unwrap(),
        serde_json::to_value(drag_trial::layout(&sim)?).unwrap()
    );
    cases.push(json!({"name":"rich_cells_scroll_and_save_restore","view":before.elements[GRID].collection,"checkpoint":sim.try_checkpoint()?}));
    Ok(checkpoint)
}
