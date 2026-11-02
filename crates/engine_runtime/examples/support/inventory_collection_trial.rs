//! Game-owned inventory policy composed with virtual item destinations.
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_features::*;
use engine_runtime::Simulation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
const BAG: &str = "44000000-0000-4000-8000-000000000201";
const HAND: &str = "44000000-0000-4000-8000-000000000202";
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Items {
    bag: Vec<String>,
    hand: Vec<String>,
    transfers: u32,
}
fn initial_ids() -> Vec<String> {
    (0..40)
        .map(|i| {
            if i == 0 {
                "sword".into()
            } else {
                format!("potion-{i}")
            }
        })
        .collect()
}
fn validate(items: &Items) -> Result<(), String> {
    let ids = items
        .bag
        .iter()
        .chain(&items.hand)
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    if ids.len() == 40
        && items.bag.len() + items.hand.len() == 40
        && ids == initial_ids().into_iter().collect()
        && items.hand.len() <= 1
        && items.hand.iter().all(|id| id == "sword")
        && items.transfers <= 1_000_000
    {
        Ok(())
    } else {
        Err("invalid inventory identity/capacity/count".into())
    }
}
fn prepare(
    w: &EngineWorld,
    owner: &str,
    ids: &[String],
) -> Result<(UiWidget, UiWidgetState), String> {
    let items = ids
        .iter()
        .map(|id| UiOption {
            id: id.clone(),
            label: id.clone(),
            disabled: false,
        })
        .collect();
    let (widget, state) = replace_ui_collection_items(
        w.get::<UiWidget>(owner).ok_or("widget")?,
        w.get::<UiWidgetState>(owner).ok_or("state")?,
        items,
        w.tick(),
    )?;
    Ok((widget, state))
}
fn update(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    let events = w
        .resource::<UiDragEvents>()
        .filter(|v| v.tick == c.tick)
        .map(|v| v.events.clone())
        .unwrap_or_default();
    let mut items = w.resource::<Items>().ok_or("items")?.clone();
    let mut changed = false;
    for e in events.iter().filter(|e| e.kind == UiDragEventKind::Drop) {
        let Some(item) = &e.item else { continue };
        if e.payload.kind != "inventory.item" || item.id != e.payload.value {
            continue;
        }
        if e.source == BAG
            && e.target.as_deref() == Some(HAND)
            && item.id == "sword"
            && items.hand.is_empty()
            && items.bag.contains(&item.id)
        {
            items.bag.retain(|v| v != &item.id);
            items.hand.push(item.id.clone());
            changed = true;
        } else if e.source == HAND
            && e.target.as_deref() == Some(BAG)
            && items.hand.contains(&item.id)
        {
            items.hand.clear();
            items.bag.push(item.id.clone());
            changed = true;
        } else if e.source == BAG
            && e.target.as_deref() == Some(BAG)
            && let Some(d) = &e.destination
        {
            if d.placement == UiDropPlacement::Onto {
                continue;
            }
            if items.bag.contains(&item.id) && items.bag.contains(&d.item.id) {
                items.bag.retain(|v| v != &item.id);
                let at = items
                    .bag
                    .iter()
                    .position(|v| v == &d.item.id)
                    .ok_or("destination")?
                    + usize::from(d.placement == UiDropPlacement::After);
                items.bag.insert(at, item.id.clone());
                changed = true;
            }
        }
        if changed {
            // Dropping adjacent to the same position is a policy no-op.
            let old = w.resource::<Items>().ok_or("items")?;
            if items.bag == old.bag && items.hand == old.hand {
                changed = false;
                break;
            }
            items.transfers = items.transfers.checked_add(1).ok_or("transfer overflow")?;
            break;
        }
    }
    if changed {
        validate(&items)?;
        let old = w.resource::<Items>().ok_or("items")?;
        let mut replacements = vec![];
        for (owner, before, after) in [(BAG, &old.bag, &items.bag), (HAND, &old.hand, &items.hand)]
        {
            if before != after {
                replacements.push((owner, prepare(w, owner, after)?));
            }
        }
        // Every affected component and resource was observed and every fallible
        // preparation completed before publishing any write in this serial callback.
        for (owner, (widget, state)) in replacements {
            *w.get_mut::<UiWidget>(owner).expect("preflight widget") = widget;
            *w.get_mut::<UiWidgetState>(owner).expect("preflight state") = state;
        }
        *w.resource_mut::<Items>().expect("preflight items") = items;
    }
    Ok(())
}
fn app() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.register_resource(
        "fixture.collection_inventory@1",
        Items {
            bag: (0..40)
                .map(|i| {
                    if i == 0 {
                        "sword".into()
                    } else {
                        format!("potion-{i}")
                    }
                })
                .collect(),
            hand: vec![],
            transfers: 0,
        },
        validate,
    )?;
    b.add_system(
        SystemDescriptor::new("fixture.collection_inventory")
            .after("features.ui_drag")
            .after("features.ui_widgets")
            .before("features.ui"),
        update,
    )?;
    Ok(b)
}
fn scene() -> Result<engine_model::Scene, String> {
    // Alternate compact collection composition in the existing inventory oracle;
    // the original authored panel and its existing assertions remain intact.
    let mut scene = super::fixture::scene()?;
    scene.entities.clear();
    for (owner, rect, items, axis) in [
        (
            BAG,
            [40, 60, 300, 128],
            (0..40)
                .map(|i| {
                    if i == 0 {
                        "sword".into()
                    } else {
                        format!("potion-{i}")
                    }
                })
                .collect::<Vec<String>>(),
            Some("vertical"),
        ),
        (HAND, [440, 60, 240, 128], vec![], None),
    ] {
        let options = items
            .iter()
            .map(|i| json!({"id":i,"label":i,"disabled":false}))
            .collect::<Vec<_>>();
        scene.entities.insert(owner.into(),serde_json::from_value(json!({"label":if owner==BAG{"Bag"}else{"Hand"},"parent":null,"components":{
            UI:{"text":"","rect":rect,"font_size":16,"background":[0.1,0.2,0.3,1]},
            UI_WIDGET:{"control":{"kind":"collection","collection":{"items":options,"columns":1,"row_height":32,"max_selected":1}}},
            UI_DRAG_SOURCE:{"payload":{"kind":"inventory.item","value":""}},UI_DROP_TARGET:{"accepts":["inventory.item"],"item_axis":axis}
        }})).map_err(|e|e.to_string())?);
    }
    Ok(scene)
}
fn simulation(scene: &engine_model::Scene) -> Result<Simulation, String> {
    Simulation::from_builder(app()?, scene.clone(), 1)
}
fn command(sim: &Simulation, s: &mut UiDragState, c: UiDragCommand) -> Result<InputState, String> {
    let layout = resolve_world_ui_layout(
        sim.engine().world(),
        &UiLayoutRequest {
            device: None,
            viewport: [800., 600.],
            scroll: Default::default(),
        },
    )?;
    Ok(InputState {
        messages: ui_drag_transition(&layout, s, c).messages,
        ..Default::default()
    })
}
fn capture(sim: &Simulation, owner: &str) -> Result<UiDragState, String> {
    let mut s = UiDragState::default();
    let x = if owner == BAG { 50. } else { 450. };
    command(
        sim,
        &mut s,
        UiDragCommand::Down {
            entity: owner.into(),
            pointer: "mouse".into(),
            point: [x, 76.],
        },
    )?;
    if s.source.as_deref() != Some(owner) {
        return Err("capture failed".into());
    }
    Ok(s)
}
fn release(sim: &Simulation, s: &mut UiDragState, point: [f32; 2]) -> Result<InputState, String> {
    command(
        sim,
        s,
        UiDragCommand::Up {
            pointer: "mouse".into(),
            point,
        },
    )
}
fn scroll(sim: &mut Simulation, delta: f32) -> Result<(), String> {
    let w = sim.engine().world();
    let widget = w.get::<UiWidget>(BAG).ok_or("widget")?;
    let state = w.get::<UiWidgetState>(BAG).ok_or("state")?;
    let UiWidgetKind::Collection { collection } = &widget.control else {
        return Err("collection".into());
    };
    let UiValue::Collection(value) = &state.value else {
        return Err("value".into());
    };
    let next = collection.command(value, [300., 128.], UiCollectionCommand::Scroll { delta })?;
    let input = InputState {
        messages: vec![ui_edit_message(
            BAG,
            UiEdit {
                expected_revision: state.revision,
                value: UiValue::Collection(next),
            },
        )?],
        ..Default::default()
    };
    sim.engine_mut().step(input)
}
fn replay(
    scene: &engine_model::Scene,
    sim: &mut Simulation,
    input: InputState,
) -> Result<Value, String> {
    let save = sim.save_game("Collection inventory")?;
    sim.engine_mut().step(input.clone())?;
    let expected = sim.try_checkpoint()?;
    let mut restored = simulation(scene)?;
    restored.load_game(save)?;
    restored.engine_mut().step(input)?;
    if restored.try_checkpoint()? != expected {
        return Err("inventory save continuation differs".into());
    }
    serde_json::to_value(expected).map_err(|e| e.to_string())
}
fn state(sim: &Simulation) -> Items {
    sim.engine().world().resource::<Items>().unwrap().clone()
}
pub fn run() -> Result<Vec<Value>, String> {
    let scene = scene()?;
    let mut cases = vec![];
    let mut sim = simulation(&scene)?;
    let mut drag = capture(&sim, BAG)?;
    scroll(&mut sim, 320.)?;
    let input = release(&sim, &mut drag, [470., 80.])?;
    let checkpoint = replay(&scene, &mut sim, input.clone())?;
    if state(&sim).hand != ["sword"] || state(&sim).transfers != 1 {
        return Err(format!(
            "scroll equip identity {:?} {:?}",
            state(&sim),
            sim.engine().world().resource::<UiDragEvents>()
        ));
    }
    sim.engine_mut().step(input)?;
    if state(&sim).transfers != 1 {
        return Err("duplicate equip".into());
    }
    cases.push(
        json!({"name":"collection_scroll_equip_exactly_once_saved_replay","checkpoint":checkpoint}),
    );
    scroll(&mut sim, -320.)?;
    let mut drag = capture(&sim, HAND)?;
    let input = release(&sim, &mut drag, [60., 100.])?;
    let checkpoint = replay(&scene, &mut sim, input)?;
    if !state(&sim).hand.is_empty() || state(&sim).bag.last().map(String::as_str) != Some("sword") {
        return Err("unequip failed".into());
    }
    cases.push(json!({"name":"collection_unequip_saved_replay","checkpoint":checkpoint}));
    let mut sim = simulation(&scene)?;
    let mut drag = capture(&sim, BAG)?;
    let input = release(&sim, &mut drag, [60., 155.])?;
    let stale = input.clone();
    let checkpoint = replay(&scene, &mut sim, input)?;
    if state(&sim).bag[..3] != ["potion-1", "potion-2", "sword"] {
        return Err("rearrange after failed".into());
    }
    cases.push(json!({"name":"collection_rearrange_saved_replay","checkpoint":checkpoint}));
    let checkpoint = replay(&scene, &mut sim, stale)?;
    if state(&sim).transfers != 1 {
        return Err("queued old source/destination applied twice".into());
    }
    cases.push(json!({"name":"collection_rearrange_rejects_stale_queue","checkpoint":checkpoint}));
    // Change source without admitting another gesture: rejection cannot be
    // explained by consuming the same drag revision in another delivery.
    let mut sim = simulation(&scene)?;
    let mut drag = capture(&sim, BAG)?;
    let equip = release(&sim, &mut drag, [470., 80.])?;
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        let mut items = w.resource::<Items>().ok_or("items")?.clone();
        items.bag.swap(1, 2);
        let (widget, value) = prepare(w, BAG, &items.bag)?;
        *w.get_mut::<UiWidget>(BAG).expect("widget") = widget;
        *w.get_mut::<UiWidgetState>(BAG).expect("state") = value;
        *w.resource_mut::<Items>().expect("items") = items;
        Ok(())
    })?;
    let checkpoint = replay(&scene, &mut sim, equip)?;
    if !state(&sim).hand.is_empty() || state(&sim).transfers != 0 {
        return Err("stale queued equip admitted".into());
    }
    cases.push(json!({"name":"collection_source_reorder_rejects_distinct_queued_equip","checkpoint":checkpoint}));
    // Before placement and unchanged Hand revision are independent of the after case.
    let mut sim = simulation(&scene)?;
    let revision = sim
        .engine()
        .world()
        .get::<UiWidgetState>(HAND)
        .unwrap()
        .revision;
    let mut drag = UiDragState::default();
    command(
        &sim,
        &mut drag,
        UiDragCommand::Down {
            entity: BAG.into(),
            pointer: "mouse".into(),
            point: [50., 108.],
        },
    )?;
    let input = release(&sim, &mut drag, [60., 61.])?;
    let checkpoint = replay(&scene, &mut sim, input)?;
    if state(&sim).bag[..2] != ["potion-1", "sword"]
        || sim
            .engine()
            .world()
            .get::<UiWidgetState>(HAND)
            .unwrap()
            .revision
            != revision
    {
        return Err("before placement or unrelated owner revision changed".into());
    }
    cases.push(json!({"name":"collection_before_rearrange_preserves_unrelated_owner","checkpoint":checkpoint}));
    let mut sim = simulation(&scene)?;
    let widget_state = sim.engine().world().get::<UiWidgetState>(BAG).unwrap();
    let UiValue::Collection(mut selected) = widget_state.value.clone() else {
        return Err("collection state".into());
    };
    selected.selected = vec!["sword".into()];
    let select = ui_edit_message(
        BAG,
        UiEdit {
            expected_revision: widget_state.revision,
            value: UiValue::Collection(selected),
        },
    )?;
    sim.engine_mut().step(InputState {
        messages: vec![select],
        ..Default::default()
    })?;
    scroll(&mut sim, 320.)?;
    let UiValue::Collection(before) = sim
        .engine()
        .world()
        .get::<UiWidgetState>(BAG)
        .unwrap()
        .value
        .clone()
    else {
        return Err("collection value".into());
    };
    let mut drag = UiDragState::default();
    command(
        &sim,
        &mut drag,
        UiDragCommand::Down {
            entity: BAG.into(),
            pointer: "mouse".into(),
            point: [50., 108.],
        },
    )?;
    let input = release(&sim, &mut drag, [60., 155.])?;
    let checkpoint = replay(&scene, &mut sim, input)?;
    let UiValue::Collection(after) = &sim
        .engine()
        .world()
        .get::<UiWidgetState>(BAG)
        .unwrap()
        .value
    else {
        return Err("collection value".into());
    };
    if after.selected != before.selected
        || after.anchor != before.anchor
        || state(&sim).transfers != 1
    {
        return Err("reorder lost selected item or scroll anchor".into());
    }
    cases.push(json!({"name":"collection_rearrange_preserves_selection_and_scroll","checkpoint":checkpoint}));
    // The second owner cannot advance its revision. A serial callback error is
    // quarantined, not rolled back; staged preparation must prevent partial writes.
    let mut sim = simulation(&scene)?;
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        let state = w.get_mut::<UiWidgetState>(HAND).ok_or("hand state")?;
        state.revision = engine_core::MAX_TICK;
        state.last_edit = Some(UiEditReceipt {
            tick: 0,
            accepted: true,
            reason: None,
        });
        Ok(())
    })?;
    let before = json!({
        "widget":sim.engine().world().get::<UiWidget>(BAG),
        "state":sim.engine().world().get::<UiWidgetState>(BAG),
        "inventory":state(&sim)
    });
    let mut drag = capture(&sim, BAG)?;
    let input = release(&sim, &mut drag, [470., 80.])?;
    let error = sim
        .engine_mut()
        .step(input)
        .expect_err("exhausted second owner must fail");
    let after = json!({
        "widget":sim.engine().world().get::<UiWidget>(BAG),
        "state":sim.engine().world().get::<UiWidgetState>(BAG),
        "inventory":state(&sim)
    });
    if before != after || !error.contains("UI revision exhausted") {
        return Err("failed preparation partially published inventory".into());
    }
    cases.push(json!({"name":"collection_failed_second_owner_preparation_is_atomic","error":error,"unchanged":after}));
    Ok(cases)
}
