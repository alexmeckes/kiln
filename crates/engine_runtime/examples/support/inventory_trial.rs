//! Inventory rules for an additive trial over the existing drag fixture.
//! This module is compiled into matching native/Wasm examples, never engine code.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{FeaturesPlugin, UiDragEventKind, UiDragEvents, UiElement, UiFocusScope};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const INVENTORY: &str = "fixture.inventory@1";
pub fn id(n: u32) -> String {
    format!("44000000-0000-4000-8000-{n:012}")
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub equipped: bool,
    pub pending: bool,
    pub inspected: String,
    pub status: String,
    pub transfers: u32,
}
pub fn application() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    for a in [
        "inspect_sword",
        "inspect_potion",
        "equip_confirm",
        "equip_cancel",
        "unequip",
    ] {
        b.register_action(a, "Inventory trial control", 0., 1.)?;
    }
    b.register_resource(
        INVENTORY,
        Inventory {
            equipped: false,
            pending: false,
            inspected: "sword".into(),
            status: "Drag the sword to Hand".into(),
            transfers: 0,
        },
        |v| {
            if !(v.equipped && v.pending)
                && ["sword", "potion"].contains(&v.inspected.as_str())
                && v.status.len() <= 128
                && v.transfers <= 1_000_000
            {
                Ok(())
            } else {
                Err("Invalid inventory trial state".into())
            }
        },
    )?;
    b.add_system(
        SystemDescriptor::new("fixture.inventory")
            .after("features.ui_drag")
            .before("features.ui"),
        update,
    )?;
    Ok(b)
}
fn update(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    let drops = w
        .resource::<UiDragEvents>()
        .filter(|v| v.tick == c.tick)
        .map(|v| v.events.clone())
        .unwrap_or_default();
    let mut state = w
        .resource::<Inventory>()
        .ok_or("missing inventory")?
        .clone();
    // A modal owns the pending transaction. Trusted action tapes can bypass host
    // routing, so game policy independently rejects covered inspect/unequip actions.
    if state.pending {
        if c.input.action("equip_cancel") > 0.5 {
            state.pending = false;
            state.status = "Equip cancelled".into();
        } else if c.input.action("equip_confirm") > 0.5 {
            state.pending = false;
            state.equipped = true;
            state.transfers += 1;
            state.status = "Sword equipped".into();
        }
    } else {
        if c.input.action("inspect_sword") > 0.5 {
            state.inspected = "sword".into();
        }
        if c.input.action("inspect_potion") > 0.5 {
            state.inspected = "potion".into();
        }
        if c.input.action("unequip") > 0.5 && state.equipped {
            state.equipped = false;
            state.transfers += 1;
            state.status = "Sword returned to bag".into();
        }
        for e in drops.iter().filter(|e| e.kind == UiDragEventKind::Drop) {
            if e.target.as_deref() != Some(id(103).as_str()) || e.payload.kind != "inventory.item" {
                continue;
            }
            // Payloads are opaque strings; validate source identity and current
            // possession as well as item kind before creating a transfer intent.
            if e.source == id(101) && e.payload.value == "sword" && !state.equipped {
                state.pending = true;
                state.status = "Confirm sword equipment".into();
            } else if e.source == id(102) && e.payload.value == "potion" {
                state.status = "Potion cannot occupy Hand".into();
            }
        }
    }
    w.get_mut::<UiElement>(&id(101))
        .ok_or("missing sword")?
        .visible = !state.equipped;
    w.get_mut::<UiElement>(&id(103)).ok_or("missing hand")?.text = if state.equipped {
        "Hand: Sword"
    } else {
        "Hand: Empty"
    }
    .into();
    w.get_mut::<UiElement>(&id(104))
        .ok_or("missing details")?
        .text = if state.inspected == "sword" {
        "Sword: +3 attack. Fits Hand."
    } else {
        "Potion: restores 10 health. Bag only."
    }
    .into();
    w.get_mut::<UiElement>(&id(105))
        .ok_or("missing status")?
        .text = state.status.clone();
    w.get_mut::<UiElement>(&id(110))
        .ok_or("missing modal")?
        .visible = state.pending;
    w.get_mut::<UiFocusScope>(&id(110))
        .ok_or("missing modal scope")?
        .active = state.pending;
    *w.resource_mut::<Inventory>().ok_or("missing inventory")? = state;
    Ok(())
}
pub fn scene() -> Result<Scene, String> {
    let mut scene: Scene =
        serde_json::from_str(include_str!("../../../../examples/ui-drag.scene.json"))
            .map_err(|e| e.to_string())?;
    let mut add = |n,
                   label: &str,
                   rect,
                   parent: Option<u32>,
                   extra: serde_json::Value|
     -> Result<(), String> {
        let mut components = json!({
            "engine.ui@1": {"kind":"panel", "text":label,"rect":rect,"font_size":16,
                "background":[0.08,0.12,0.18,1],"visible":true,"z_index":20},
            "engine.ui_layout@1":{"parent":parent.map(id)}
        });
        for (k, v) in extra.as_object().ok_or("components must be object")? {
            components[k] = v.clone();
        }
        scene.entities.insert(
            id(n),
            serde_json::from_value(json!({"label":label,"parent":null,"components":components}))
                .map_err(|e| e.to_string())?,
        );
        Ok(())
    };
    add(
        100,
        "Inventory / Equipment",
        [40, 200, 720, 300],
        None,
        json!({
        "engine.ui_focus_scope@1":{"active":true,"modal":false,"default_focus":id(106)}}),
    )?;
    add(
        101,
        "Sword",
        [20, 45, 150, 65],
        Some(100),
        json!({"engine.ui_drag_source@1":{"payload":{"kind":"inventory.item","value":"sword"}}}),
    )?;
    add(
        102,
        "Potion",
        [190, 45, 150, 65],
        Some(100),
        json!({"engine.ui_drag_source@1":{"payload":{"kind":"inventory.item","value":"potion"}}}),
    )?;
    add(
        103,
        "Hand: Empty",
        [440, 45, 240, 100],
        Some(100),
        json!({"engine.ui_drop_target@1":{"accepts":["inventory.item"]}}),
    )?;
    add(
        104,
        "Sword: +3 attack. Fits Hand.",
        [20, 180, 660, 40],
        Some(100),
        json!({}),
    )?;
    add(
        105,
        "Drag the sword to Hand",
        [20, 235, 660, 40],
        Some(100),
        json!({}),
    )?;
    for (n, text, rect, action) in [
        (106, "Inspect sword", [20, 125, 150, 36], "inspect_sword"),
        (107, "Inspect potion", [190, 125, 150, 36], "inspect_potion"),
        (108, "Unequip", [440, 125, 240, 36], "unequip"),
        (111, "Equip", [20, 80, 150, 40], "equip_confirm"),
        (112, "Cancel", [210, 80, 150, 40], "equip_cancel"),
    ] {
        add(
            n,
            text,
            rect,
            Some(if n >= 111 { 110 } else { 100 }),
            json!({"engine.ui@1":{
            "kind":"button","text":text,"action":action,"rect":rect,"font_size":16,
            "background":[0.15,0.3,0.45,1],"visible":true,"z_index":if n>=111 {101} else {21}}}),
        )?;
    }
    add(
        110,
        "Equip sword in Hand?",
        [150, 50, 400, 150],
        Some(100),
        json!({
        "engine.ui@1":{"kind":"panel","text":"Equip sword in Hand?","rect":[150,50,400,150],
            "font_size":18,"background":[0.12,0.15,0.25,1],"visible":false,"z_index":100},
        "engine.ui_focus_scope@1":{"active":false,"modal":true,"order":20,"default_focus":id(111)}}),
    )?;
    for (popup, anchor, text) in [
        (120, 101, "Sword: +3 attack. Fits Hand."),
        (121, 102, "Potion: restores 10 health. Bag only."),
    ] {
        add(
            popup,
            text,
            [0, 0, 280, 52],
            Some(anchor),
            json!({
                "engine.ui@1":{"kind":"panel","text":text,"rect":[0,0,280,52],
                    "font_size":16,"background":[0.04,0.06,0.1,1],"visible":true,"z_index":90},
                "engine.ui_popup@1":{"anchor":id(anchor),"mode":"tooltip",
                    "placement":"bottom","align":"center","gap":8,
                    "viewport_margin":4,"delay_ms":500}
            }),
        )?;
    }
    // Decorative children and unrelated overlays must not prevent pointer
    // tooltip activation; they carry no game interaction or focus policy.
    for (n, parent, rect, z_index) in [
        (122, 101, [0, 0, 150, 65], 22),
        (123, 100, [20, 45, 70, 65], 95),
    ] {
        add(
            n,
            "Pointer decoration",
            rect,
            Some(parent),
            json!({"engine.ui@1":{"kind":"panel","text":"","rect":rect,
                "background":[0,0,0,0],"visible":true,"z_index":z_index}}),
        )?;
    }
    Ok(scene)
}
