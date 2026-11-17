//! Dev-profile diagnostic for the per-tick cost of bitmap text entities in a HUD-like UI tree.
//! Marginal cost M(n) = median(text_n) - median(fonts_n). Compare complete results, including digests.
use engine_core::{Engine, EngineBuilder, InputState, canonical_hash};
use engine_features::{
    FeaturesPlugin, UiLayoutRequest, resolve_ui_layout, resolve_world_ui_layout,
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

const FONT_A: &str = "d1000000-0000-4000-8000-0000000000a1";
const FONT_B: &str = "d1000000-0000-4000-8000-0000000000b1";
const THEME: &str = "d1000000-0000-4000-8000-0000000000c1";
const ROOT: &str = "d1000000-0000-4000-8000-000000000100";
const STYLES: usize = 24;
const ROWS: usize = 4;
const LABELS: usize = 24;

fn id(kind: u32, i: usize) -> String {
    format!("d1000000-0000-4000-8000-{kind:04}{i:08}")
}

/// Glyph sets sorted by scalar: 96 = U+0020-007E, U+00A1; 319 adds U+00A2-00FF and U+0100-0180.
fn glyph_chars(count: usize) -> Vec<char> {
    let mut chars: Vec<u32> = (0x20..=0x7e).chain(Some(0xa1)).collect();
    if count == 319 {
        chars.extend((0xa2..=0xff).chain(0x100..=0x180));
    }
    chars
        .into_iter()
        .map(|c| char::from_u32(c).unwrap())
        .collect()
}

fn font(texture: char, glyphs: usize) -> Value {
    let chars = glyph_chars(glyphs);
    assert_eq!(chars.len(), glyphs);
    let glyphs: Vec<Value> = chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let source = if *c == ' ' {
                json!([0, 0, 0, 0])
            } else {
                json!([(i % 64) as u32 * 8, (i / 64) as u32 * 10, 6, 8])
            };
            json!({"char": c.to_string(), "source": source, "offset": [0, -7], "advance": 6 + (i % 3) as u32})
        })
        .collect();
    let kerning: Vec<Value> = ('A'..='H')
        .flat_map(|l| ('V'..='Z').map(move |r| (l, r)))
        .map(|(l, r)| json!({"left": l.to_string(), "right": r.to_string(), "adjust": -1}))
        .collect();
    json!({
        "name": format!("Bench {texture}"),
        "texture": texture.to_string().repeat(64),
        "size": [1024, 1024],
        "line_height": 10,
        "baseline": 8,
        "glyphs": glyphs,
        "kerning": kerning,
        "fallback": "?",
        "license": "License text for the benchmark font. ".repeat(4400 / 36 + 1)[..4400].to_string(),
    })
}

fn entity(label: &str, components: Vec<(&str, Value)>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: components
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    }
}

fn scene(glyphs: usize, labelled: bool) -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        FONT_A.into(),
        entity(
            "Font A",
            vec![("engine.ui_bitmap_font@1", font('a', glyphs))],
        ),
    );
    entities.insert(
        FONT_B.into(),
        entity(
            "Font B",
            vec![("engine.ui_bitmap_font@1", font('b', glyphs))],
        ),
    );
    let styles: serde_json::Map<String, Value> = (0..STYLES)
        .map(|i| {
            (
                format!("style_{i:02}"),
                json!({
                    "normal": {"color": [1, 1, 1, 1], "background": [0.1, 0.1, 0.2, 1]},
                    "hover": {"color": [1, 1, 0.5, 1]},
                    "pressed": {"face_offset": [0, 1]},
                    "padding": [1, 2, 1, 2],
                }),
            )
        })
        .collect();
    entities.insert(
        THEME.into(),
        entity(
            "Theme",
            vec![("engine.ui_theme@1", json!({"styles": styles}))],
        ),
    );
    entities.insert(
        ROOT.into(),
        entity(
            "Root",
            vec![
                (
                    "engine.ui@1",
                    json!({"kind": "panel", "rect": [0, 0, 320, 180]}),
                ),
                (
                    "engine.ui_layout@1",
                    json!({"direction": "column", "height": {"kind": "auto", "value": 0}, "gap": 2}),
                ),
            ],
        ),
    );
    for row in 0..ROWS {
        entities.insert(
            id(1, row),
            entity(
                "Row",
                vec![
                    (
                        "engine.ui@1",
                        json!({"kind": "panel", "rect": [0, 0, 320, 20]}),
                    ),
                    (
                        "engine.ui_layout@1",
                        json!({"parent": ROOT, "direction": "row", "height": {"kind": "auto", "value": 0}, "gap": 2, "order": row}),
                    ),
                ],
            ),
        );
    }
    for label in 0..LABELS {
        let font_id = if label % 2 == 0 { FONT_A } else { FONT_B };
        let mut components = vec![
            (
                "engine.ui@1",
                json!({"kind": "text", "text": format!("Gold {} x{}", label * 37, label), "rect": [0, 0, 50, 10]}),
            ),
            (
                "engine.ui_layout@1",
                json!({"parent": id(1, label / (LABELS / ROWS)), "width": {"kind": "px", "value": 50}, "order": label}),
            ),
        ];
        if labelled {
            components.push((
                "engine.ui_text@1",
                json!({"bitmap": {"font": font_id, "scale": 1}, "wrap": "word"}),
            ));
            components.push((
                "engine.ui_style@1",
                json!({"theme": THEME, "name": format!("style_{:02}", label % STYLES)}),
            ));
        }
        entities.insert(id(2, label), entity("Label", components));
    }
    Scene {
        schema_version: 1,
        id: "d1000000-0000-4000-8000-000000000000".into(),
        label: "HUD text tick bench".into(),
        entities,
    }
}

fn empty_scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "d1000000-0000-4000-8000-000000000000".into(),
        label: "Empty".into(),
        entities: BTreeMap::new(),
    }
}

fn run(scene: Scene) -> Value {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut engine: Engine = builder.build(scene, 31).unwrap();
    for _ in 0..20 {
        engine.step(InputState::default()).unwrap();
    }
    let mut samples: Vec<f64> = (0..200)
        .map(|_| {
            let started = Instant::now();
            engine.step(InputState::default()).unwrap();
            started.elapsed().as_secs_f64() * 1000.
        })
        .collect();
    let request = UiLayoutRequest {
        device: None,
        viewport: [320., 180.],
        scroll: BTreeMap::new(),
    };
    let world_layout = resolve_world_ui_layout(engine.world(), &request).unwrap();
    let scene_layout = resolve_ui_layout(&engine.world().scene().unwrap(), &request).unwrap();
    let digests = json!({
        "checkpoint_checksum": engine.checkpoint().unwrap().checksum,
        "state_hash": engine.snapshot().unwrap().state_hash,
        "world_layout_hash": canonical_hash(&world_layout).unwrap(),
        "scene_layout_hash": canonical_hash(&scene_layout).unwrap(),
    });
    let ordered = {
        let mut sorted = samples.clone();
        sorted.sort_by(f64::total_cmp);
        sorted
    };
    let mut result = json!({
        "median_ms": ordered[ordered.len() / 2],
        "p95_ms": ordered[(ordered.len() - 1) * 95 / 100],
        "samples_ms": std::mem::take(&mut samples),
    });
    result
        .as_object_mut()
        .unwrap()
        .extend(digests.as_object().unwrap().clone());
    result
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert!(
        args.len() == 3 && args[1] == "--output",
        "Usage: ui_text_tick_bench --output NEW_DIRECTORY"
    );
    let out = Path::new(&args[2]);
    fs::create_dir(out).expect("Fresh output directory required");
    let mut results = BTreeMap::new();
    results.insert("none".to_string(), run(empty_scene()));
    for glyphs in [96, 319] {
        results.insert(format!("fonts_{glyphs}"), run(scene(glyphs, false)));
        results.insert(format!("text_{glyphs}"), run(scene(glyphs, true)));
    }
    for (name, result) in &results {
        println!(
            "{name}: median {:.2} ms",
            result["median_ms"].as_f64().unwrap()
        );
    }
    fs::write(
        out.join("results.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}
