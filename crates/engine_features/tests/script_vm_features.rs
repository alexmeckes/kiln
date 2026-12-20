//! Integration tests exercising `engine_script::ScriptPlugin` alongside `FeaturesPlugin`.
use engine_core::{Engine, EngineBuilder, InputState, Transform, canonical_hash};
use engine_features::script_vm::*;
use engine_features::{
    CAMERA_SHAKE2D, CAMERA_SHAKE3D, CameraShake2d, CameraShake3d, FeaturesPlugin, UI, audio_mixer,
    ui, ui_text,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
const ENTITY_A: &str = "e1000000-0000-4000-8000-000000000001";
const ENTITY_B: &str = "e1000000-0000-4000-8000-000000000002";

fn build_script_scene(entities: Vec<(&str, EntityDef)>) -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Script VM Test Scene".into(),
        entities: entities
            .into_iter()
            .map(|(id, def)| (id.to_owned(), def))
            .collect(),
    }
}

fn script_entity(label: &str, pos: [f32; 3], script: ScriptComponent) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: pos,
                    ..Transform::default()
                }),
            ),
            (SCRIPT.into(), json!(script)),
        ]),
    }
}

fn build_engine(scene: Scene) -> Result<Engine, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(ScriptPlugin)?;
    b.register_action("boost", "Boost action", 0.0, 4.0)?;
    b.build(scene, 42)
}

#[derive(Default)]
struct MockHost {
    id: String,
    tick: u64,
    dt: f64,
    pos: [f64; 3],
    rot_yaw: f64,
    scale: [f64; 3],
    labels: BTreeMap<String, String>,
    vars: BTreeMap<String, ScriptValue>,
    globals: BTreeMap<String, ScriptValue>,
    params: BTreeMap<String, ScriptValue>,
    actions: BTreeMap<String, f64>,
    signals: Vec<String>,
    emitted_signals: Vec<String>,
    events: Vec<(String, ScriptValue)>,
    cues: Vec<String>,
    active: bool,
    despawned: bool,
}

impl ScriptHost for MockHost {
    fn entity_id(&self) -> &str {
        if self.id.is_empty() {
            ENTITY_A
        } else {
            &self.id
        }
    }
    fn tick(&self) -> u64 {
        self.tick
    }
    fn dt(&self) -> f64 {
        self.dt
    }
    fn get_pos(&self) -> [f64; 3] {
        self.pos
    }
    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String> {
        self.pos = pos;
        Ok(())
    }
    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        for (slot, d) in self.pos.iter_mut().zip(delta) {
            *slot += d;
        }
        Ok(())
    }
    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]> {
        (id == self.entity_id()).then_some(self.pos)
    }
    fn set_entity_pos(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String> {
        if id == self.entity_id() {
            self.pos = pos;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn find_nearest_entity(&self, _name_prefix: &str, _max_radius: f64) -> Option<String> {
        None
    }
    fn entity_count(&self) -> usize {
        1
    }
    fn count_entities_in_radius(&self, _center: [f64; 3], _radius: f64) -> usize {
        0
    }
    fn find_entity_in_radius(
        &self,
        _center: [f64; 3],
        _radius: f64,
        _index: usize,
    ) -> Option<String> {
        None
    }
    fn find_entity_by_label(&self, label: &str) -> Option<String> {
        if label.is_empty() {
            return None;
        }
        self.labels
            .iter()
            .find(|(_, lbl)| lbl.as_str() == label)
            .map(|(id, _)| id.clone())
    }
    fn get_label(&self, entity_id: &str) -> Option<String> {
        self.labels
            .get(entity_id)
            .filter(|lbl| !lbl.is_empty())
            .cloned()
    }
    fn get_rotation(&self) -> f64 {
        self.rot_yaw
    }
    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String> {
        self.rot_yaw = yaw_rad;
        Ok(())
    }
    fn set_rotation_euler(&mut self, _rx: f64, ry: f64, _rz: f64) -> Result<(), String> {
        self.rot_yaw = ry;
        Ok(())
    }
    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String> {
        let dx = target[0] - self.pos[0];
        let dz = target[2] - self.pos[2];
        if dx * dx + dz * dz >= 1e-12 {
            self.rot_yaw = libm::atan2(-dx, -dz);
        }
        Ok(())
    }
    fn get_scale(&self) -> [f64; 3] {
        self.scale
    }
    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String> {
        self.scale = scale;
        Ok(())
    }
    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        self.vars.get(key).cloned()
    }
    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.vars.insert(key.to_owned(), value);
        Ok(())
    }
    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        self.globals.get(key).cloned()
    }
    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.globals.insert(key.to_owned(), value);
        Ok(())
    }
    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.params.get(key).cloned()
    }
    fn action_pressed(&self, name: &str) -> bool {
        self.actions.get(name).copied().unwrap_or(0.0) >= 0.5
    }
    fn action_value(&self, name: &str) -> f64 {
        self.actions.get(name).copied().unwrap_or(0.0)
    }
    fn emit_signal(&mut self, name: &str) -> Result<(), String> {
        self.emitted_signals.push(name.to_owned());
        Ok(())
    }
    fn has_signal(&self, name: &str) -> bool {
        self.signals.iter().any(|s| s == name)
    }
    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String> {
        self.events.push((name.to_owned(), value));
        Ok(())
    }
    fn play_cue(&mut self, cue: &str) -> Result<(), String> {
        self.cues.push(cue.to_owned());
        Ok(())
    }
    fn set_active(&mut self, active: bool) -> Result<(), String> {
        self.active = active;
        Ok(())
    }
    fn despawn_self(&mut self) {
        self.despawned = true;
    }
}

#[test]
fn script_plugin_does_not_alter_features_plugin_catalog_hash() {
    let mut base = EngineBuilder::new();
    base.add_plugin(FeaturesPlugin).unwrap();
    let base_catalog = base.catalog();
    assert!(
        !base_catalog["components"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT)
    );
    assert!(
        !base_catalog["resources"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT_STATE)
    );
    let base_hash = canonical_hash(&base_catalog).unwrap();

    let mut base2 = EngineBuilder::new();
    base2.add_plugin(FeaturesPlugin).unwrap();
    assert_eq!(canonical_hash(&base2.catalog()).unwrap(), base_hash);

    // Installing ScriptPlugin alongside FeaturesPlugin succeeds cleanly without conflict.
    let mut combined = EngineBuilder::new();
    combined.add_plugin(FeaturesPlugin).unwrap();
    combined.add_plugin(ScriptPlugin).unwrap();
    let combined_catalog = combined.catalog();
    assert!(
        combined_catalog["components"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT)
    );
    assert!(
        combined_catalog["resources"]
            .as_object()
            .unwrap()
            .contains_key(SCRIPT_STATE)
    );
}

#[test]
fn wave22_audio_cue_dispatch_and_splitmix64_rng_determinism() {
    // 1. SplitMix64 rand_f32 / rand_range determinism + exact checkpoint parity + play_cue without AudioPlugin.
    let rng_script = r#"
        let r = rand_f32(1337);
        let x = rand_range(1337, -10.0, 10.0);
        set_var("r", r);
        set_var("x", x);
        play_cue("laser_shot");
    "#;
    let scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "RngActor",
            [0.0; 3],
            ScriptComponent {
                enabled: true,
                source: rng_script.into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::new(),
            },
        ),
    )]);

    let mut continuous = build_engine(scene.clone()).unwrap();
    continuous.advance(8, InputState::default()).unwrap();

    let mut split = build_engine(scene.clone()).unwrap();
    split.advance(3, InputState::default()).unwrap();
    let cp = split.checkpoint().unwrap();
    let mut restored = build_engine(scene).unwrap();
    restored.restore(cp).unwrap();
    restored.advance(5, InputState::default()).unwrap();

    assert_eq!(
        continuous.state_hash().unwrap(),
        restored.state_hash().unwrap()
    );
    let st = continuous.world().resource::<ScriptState>().unwrap();
    assert_eq!(st.last_cues.len(), 1);
    assert_eq!(st.last_cues[0].cue, "laser_shot");
    assert_eq!(st.last_cues[0].entity_id, ENTITY_A);
    let r = st.entity_vars[ENTITY_A]["r"].as_f64().unwrap();
    let x = st.entity_vars[ENTITY_A]["x"].as_f64().unwrap();
    assert!((0.0..1.0).contains(&r));
    assert!((-10.0..=10.0).contains(&x));
    assert_eq!(r, deterministic_rand_f32(1337, 7));

    // 2. When AudioMixer IS present (via FeaturesPlugin), play_cue also dispatches to AudioMixer.
    let mixer_scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "CueEmitter",
                [1.0, 2.0, 3.0],
                ScriptComponent {
                    enabled: true,
                    source: "play_cue(\"ping\");".into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            ENTITY_B,
            EntityDef {
                label: "Mixer".into(),
                parent: None,
                components: BTreeMap::from([(
                    audio_mixer::AUDIO_MIXER.into(),
                    json!({
                        "seed": 7,
                        "buses": { "master": { "gain": 1.0 } },
                        "cues": {
                            "ping": {
                                "bus": "master",
                                "variants": [{ "asset": "a".repeat(64), "duration_ticks": 30 }]
                            }
                        }
                    }),
                )]),
            },
        ),
    ]);
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(ScriptPlugin).unwrap();
    let mut engine = b.build(mixer_scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();
    let mixer_state = engine
        .world()
        .get::<audio_mixer::AudioMixerState>(ENTITY_B)
        .unwrap();
    assert_eq!(mixer_state.voices.len(), 1);
    assert_eq!(mixer_state.voices[0].cue, "ping");
}

#[test]
fn wave27_label_lookup_distance_to_pursuit_and_get_var_or_builtins() {
    const PURSUER: &str = "e1000000-0000-4000-8000-000000000010";
    const TARGET_LOW: &str = "e1000000-0000-4000-8000-000000000020";
    const TARGET_HIGH: &str = "e1000000-0000-4000-8000-000000000030";
    const NO_TRANSFORM: &str = "e1000000-0000-4000-8000-000000000050";

    let script = r#"
        let found = find_entity_by_label("Beacon");
        let missing = find_entity_by_label("NoSuchLabel");
        let lbl_found = get_label(found);
        let lbl_self = get_label(entity_id());
        let lbl_unknown = get_label("e1000000-0000-4000-8000-000000000099");

        set_var("found", found);
        set_var("missing_is_null", missing == null);
        set_var("lbl_found", lbl_found);
        set_var("lbl_self", lbl_self);
        set_var("lbl_unknown_is_null", lbl_unknown == null);

        let d_missing = distance_to("e1000000-0000-4000-8000-000000000099");
        let d_no_xform = distance_to("e1000000-0000-4000-8000-000000000050");
        let d_before = distance_to(found);
        set_var("d_missing", d_missing);
        set_var("d_no_xform", d_no_xform);
        set_var("d_before", d_before);

        // Zero-step no-op does not move and returns false while away from target.
        let noop_res = move_toward_entity(found, 0.0);
        let miss_res = move_toward_entity("e1000000-0000-4000-8000-000000000099", 2.0);
        set_var("noop_res", noop_res);
        set_var("miss_res", miss_res);

        // get_var_or returns default when unset without mutating globals, then reads set global.
        let step_speed = get_var_or("pursuit_speed", 4.0);
        set_var("step_speed", step_speed);
        let arrived = move_toward_entity(found, step_speed);
        set_var("arrived", arrived);
    "#;

    let mut entities = BTreeMap::new();
    entities.insert(
        PURSUER.into(),
        EntityDef {
            label: "Pursuer".into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (
                    SCRIPT.into(),
                    json!({
                        "enabled": true,
                        "source": script,
                        "fuel_limit": 4096
                    }),
                ),
            ]),
        },
    );
    // Two entities share the label "Beacon"; lowest UUID (TARGET_LOW) must win deterministically.
    entities.insert(
        TARGET_LOW.into(),
        EntityDef {
            label: "Beacon".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [6.0, 8.0, 0.0],
                    ..Transform::default()
                }),
            )]),
        },
    );
    entities.insert(
        TARGET_HIGH.into(),
        EntityDef {
            label: "Beacon".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [100.0, 0.0, 0.0],
                    ..Transform::default()
                }),
            )]),
        },
    );
    entities.insert(
        NO_TRANSFORM.into(),
        EntityDef {
            label: "NoTransform".into(),
            parent: None,
            components: BTreeMap::new(),
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Wave 27 VM v5 test".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(ScriptPlugin).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();

    // Tick 1: starts at (0,0,0), distance to (6,8,0) is 10.0, moves 4.0 -> (2.4, 3.2, 0.0), not arrived.
    engine.step(InputState::default()).unwrap();
    let state1 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert!(state1.last_errors.is_empty(), "{:?}", state1.last_errors);
    assert!(
        !state1.globals.contains_key("pursuit_speed"),
        "get_var_or must not mutate globals"
    );
    let vars1 = &state1.entity_vars[PURSUER];
    assert_eq!(vars1["found"], ScriptValue::Str(TARGET_LOW.into()));
    assert_eq!(vars1["missing_is_null"], ScriptValue::Bool(true));
    assert_eq!(vars1["lbl_found"], ScriptValue::Str("Beacon".into()));
    assert_eq!(vars1["lbl_self"], ScriptValue::Str("Pursuer".into()));
    assert_eq!(vars1["lbl_unknown_is_null"], ScriptValue::Bool(true));
    assert_eq!(vars1["d_missing"], ScriptValue::Float(-1.0));
    assert_eq!(vars1["d_no_xform"], ScriptValue::Float(-1.0));
    assert_eq!(vars1["d_before"], ScriptValue::Float(10.0));
    assert_eq!(vars1["noop_res"], ScriptValue::Bool(false));
    assert_eq!(vars1["miss_res"], ScriptValue::Bool(false));
    assert_eq!(vars1["step_speed"], ScriptValue::Float(4.0));
    assert_eq!(vars1["arrived"], ScriptValue::Bool(false));
    let pos1 = engine
        .world()
        .get::<Transform>(PURSUER)
        .unwrap()
        .translation;
    assert!((pos1[0] - 2.4).abs() < 1e-4 && (pos1[1] - 3.2).abs() < 1e-4);

    // Set global "pursuit_speed" = 6.0 so get_var_or reads stored global and arrives on Tick 2!
    engine = engine
        .edited_candidate(|world| {
            set_script_global(world, "pursuit_speed", ScriptValue::Float(6.0))
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let state2 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert!(state2.last_errors.is_empty(), "{:?}", state2.last_errors);
    let vars2 = &state2.entity_vars[PURSUER];
    assert_eq!(vars2["step_speed"], ScriptValue::Float(6.0));
    assert_eq!(vars2["arrived"], ScriptValue::Bool(true));
    let pos2 = engine
        .world()
        .get::<Transform>(PURSUER)
        .unwrap()
        .translation;
    assert!((pos2[0] - 6.0).abs() < 1e-4 && (pos2[1] - 8.0).abs() < 1e-4);

    // Tick 3: already at target (within 1e-5) -> returns true immediately.
    engine.step(InputState::default()).unwrap();
    let state3 = engine.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        state3.entity_vars[PURSUER]["arrived"],
        ScriptValue::Bool(true)
    );

    // Unlabeled entity returns Null for get_label, and negative max_step fails cleanly.
    let mut mock = MockHost {
        labels: BTreeMap::from([
            (ENTITY_A.into(), "Guard".into()),
            (ENTITY_B.into(), "".into()),
        ]),
        ..Default::default()
    };
    let label_prog = parse_program(
        r#"
        set_var("a", get_label("e1000000-0000-4000-8000-000000000001"));
        set_var("b_null", get_label("e1000000-0000-4000-8000-000000000002") == null);
        set_var("empty_find_null", find_entity_by_label("") == null);
        "#,
    )
    .unwrap();
    evaluate_program(&label_prog, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap();
    assert_eq!(mock.vars.get("a"), Some(&ScriptValue::Str("Guard".into())));
    assert_eq!(mock.vars.get("b_null"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        mock.vars.get("empty_find_null"),
        Some(&ScriptValue::Bool(true))
    );

    let neg_prog = parse_program(
        "let x = move_toward_entity(\"e1000000-0000-4000-8000-000000000001\", -1.0);",
    )
    .unwrap();
    let (err, used) = evaluate_program(&neg_prog, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap_err();
    assert_eq!(err.code, "script_type_error");
    assert!(used > 0);
}

#[test]
fn wave28_cooldown_ready_timers_isolate_entities_and_survive_checkpoint_restore() {
    let script_a = r#"
        let fired_long_name = cooldown_ready("primary_ability_cooldown_timer_name_exceeding_22_chars", 4);
        let fired_alt = cooldown_ready("alt", 2);
        if fired_long_name {
            set_var("long_fires", get_var("long_fires", 0) + 1);
        }
        if fired_alt {
            set_var("alt_fires", get_var("alt_fires", 0) + 1);
        }
        set_var("last_long", fired_long_name);
        set_var("last_alt", fired_alt);
    "#;
    let script_b = r#"
        let fired_alt = cooldown_ready("alt", 3);
        if fired_alt {
            set_var("alt_fires", get_var("alt_fires", 0) + 1);
        }
        set_var("last_alt", fired_alt);
    "#;

    let build_scene = || {
        let mut entities = BTreeMap::new();
        entities.insert(
            ENTITY_A.into(),
            EntityDef {
                label: "EntityA".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        SCRIPT.into(),
                        json!({ "enabled": true, "source": script_a, "fuel_limit": 2048 }),
                    ),
                ]),
            },
        );
        entities.insert(
            ENTITY_B.into(),
            EntityDef {
                label: "EntityB".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        SCRIPT.into(),
                        json!({ "enabled": true, "source": script_b, "fuel_limit": 2048 }),
                    ),
                ]),
            },
        );
        Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 28 Cooldowns".into(),
            entities,
        }
    };

    let make_engine = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(FeaturesPlugin).unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        b.build(build_scene(), 1).unwrap()
    };

    let mut eng = make_engine();
    // Tick 1: first tick fires all cooldowns (long=true, alt_a=true, alt_b=true).
    eng.step(InputState::default()).unwrap();
    let s1 = eng.world().resource::<ScriptState>().unwrap().clone();
    assert!(s1.last_errors.is_empty(), "{:?}", s1.last_errors);
    assert_eq!(
        s1.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s1.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s1.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(true)
    );

    // Tick 2: blocked for all (long needs 4, alt_a needs 2, alt_b needs 3).
    eng.step(InputState::default()).unwrap();
    let s2 = eng.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s2.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s2.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s2.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(false)
    );

    // Checkpoint mid-cooldown and restore into a brand new Engine!
    let cp = eng.checkpoint().unwrap();
    let mut restored = make_engine();
    restored.restore(cp).unwrap();

    // Tick 3: alt_a fires (tick 3 - 1 == 2), long (needs 4) & alt_b (needs 3) stay blocked.
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    let s3 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s3.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s3.entity_vars[ENTITY_A]["last_alt"],
        ScriptValue::Bool(true)
    );
    assert_eq!(
        s3.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(false)
    );

    // Tick 4: alt_b fires (4 - 1 == 3), long stays blocked (4 - 1 == 3 < 4).
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    let s4 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s4.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(false)
    );
    assert_eq!(
        s4.entity_vars[ENTITY_B]["last_alt"],
        ScriptValue::Bool(true)
    );

    // Tick 5: long fires again (5 - 1 == 4)!
    eng.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    let s5 = restored.world().resource::<ScriptState>().unwrap().clone();
    assert_eq!(
        s5.entity_vars[ENTITY_A]["last_long"],
        ScriptValue::Bool(true)
    );
    assert_eq!(s5.entity_vars[ENTITY_A]["long_fires"], ScriptValue::Int(2));
    assert_eq!(s5.entity_vars[ENTITY_A]["alt_fires"], ScriptValue::Int(3));
    assert_eq!(s5.entity_vars[ENTITY_B]["alt_fires"], ScriptValue::Int(2));
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    // Reject negative interval, empty name, and oversized (>64B) name.
    let mut mock = MockHost::default();
    let oversized = format!("let x = cooldown_ready(\"{}\", 5);", "a".repeat(65));
    for bad in [
        "let x = cooldown_ready(\"dash\", -1);",
        "let x = cooldown_ready(\"\", 5);",
        oversized.as_str(),
    ] {
        let parsed = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&parsed, &mut mock, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave46_script_vm_v12_visual_hud_and_ray_builtins() {
    use UI;
    use engine_core::{Material, Shape, Sprite};
    use engine_model::SHAPE;
    use ui::{UiElement, UiState};
    use ui_text::{UI_TEXT, UiText};
    const MATERIAL: &str = "engine.material@1";
    const SPRITE: &str = "engine.sprite@1";

    const SCENE_ID: &str = "e9460000-0000-4000-8000-000000000000";
    const MESH_ENT: &str = "e9460000-0000-4000-8000-000000000001";
    const SPRITE_ENT: &str = "e9460000-0000-4000-8000-000000000002";
    const HUD_ENT: &str = "e9460000-0000-4000-8000-000000000003";
    const RICH_HUD_ENT: &str = "e9460000-0000-4000-8000-000000000004";
    const INACTIVE_HUD_ENT: &str = "e9460000-0000-4000-8000-000000000005";
    const MISSING_ENT: &str = "e9460000-0000-4000-8000-000000000099";

    let mesh_script = format!(
        r#"
        fn on_tick() {{
            set_var("color_ok", set_color(1.5, -0.2, 0.4));
            set_var("emissive_ok", set_emissive(15.0, -1.0, 2.5));
            set_var("sprite_missing", set_sprite_tint(0.5, 0.5, 0.5, 1.0));
            set_var("hud_ok", set_ui_text("{HUD_ENT}", "SCORE: 42"));
            set_var("rich_hud_ok", set_ui_text("{RICH_HUD_ENT}", "HP: 100"));
            set_var("inactive_hud_ok", set_ui_text("{INACTIVE_HUD_ENT}", "NOPE"));
            set_var("missing_hud_ok", set_ui_text("{MISSING_ENT}", "NOPE"));

            // ray_hits_sphere cases (normalized direction)
            set_var("sph_hit", ray_hits_sphere(0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_inside", ray_hits_sphere(5.2, 0.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_surface", ray_hits_sphere(4.0, 0.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_tangent", ray_hits_sphere(0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_miss", ray_hits_sphere(0.0, 2.0, 0.0, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_behind", ray_hits_sphere(0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0));
            set_var("sph_r0_hit", ray_hits_sphere(0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 7.0, 0.0, 0.0));
            set_var("sph_r0_miss", ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 7.0, 0.0, 0.0));

            // ray_hits_aabb_2d cases
            set_var("box_axis_hit", ray_hits_aabb_2d(0.0, 2.0, 5.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_diag_hit", ray_hits_aabb_2d(0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 4.0, 4.0));
            set_var("box_inside", ray_hits_aabb_2d(4.0, 2.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_graze", ray_hits_aabb_2d(0.0, 1.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_parallel_miss", ray_hits_aabb_2d(0.0, 5.0, 1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_behind", ray_hits_aabb_2d(0.0, 2.0, -1.0, 0.0, 3.0, 1.0, 6.0, 4.0));
            set_var("box_miss", ray_hits_aabb_2d(0.0, 0.0, 1.0, 3.0, 3.0, 1.0, 6.0, 4.0));
        }}
        "#
    );

    let sprite_script = r#"
        fn on_tick() {
            set_var("tint_ok", set_sprite_tint(1.2, -0.5, 0.25, 0.75));
            set_var("color_missing", set_color(0.2, 0.3, 0.4));
            set_var("emissive_missing", set_emissive(1.0, 1.0, 1.0));
        }
    "#;

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(ScriptPlugin).unwrap();

    let texture_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": SCENE_ID,
        "label": "Wave 46 Script VM v12",
        "entities": {
            MESH_ENT: {
                "label": "Crystal",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SHAPE: { "kind": "box", "color": [0.1, 0.1, 0.1] },
                    MATERIAL: { "color": [0.1, 0.1, 0.1], "roughness": 0.4, "metallic": 0.0 },
                    SCRIPT: { "source": mesh_script }
                }
            },
            SPRITE_ENT: {
                "label": "Ship",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [1.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SPRITE: { "texture": texture_hash, "tint": [1.0, 1.0, 1.0, 1.0] },
                    SCRIPT: { "source": sprite_script }
                }
            },
            HUD_ENT: {
                "label": "HudScore",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "SCORE: 0", "rect": [10.0, 10.0, 200.0, 32.0] },
                    UI_TEXT: { "spans": [] }
                }
            },
            RICH_HUD_ENT: {
                "label": "HudHp",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "HP: 0", "rect": [10.0, 50.0, 200.0, 32.0] },
                    UI_TEXT: {
                        "spans": [
                            { "text": "HP: 0", "color": null, "font_size": null, "bold": true, "italic": false, "underline": false },
                            { "text": " / 100", "color": null, "font_size": null, "bold": false, "italic": false, "underline": false }
                        ]
                    }
                }
            },
            INACTIVE_HUD_ENT: {
                "label": "HudHidden",
                "parent": null,
                "components": {
                    UI: { "kind": "text", "text": "KEEP", "rect": [10.0, 90.0, 200.0, 32.0] },
                    engine_core::activation::ACTIVATION: { "enabled": false }
                }
            }
        }
    }))
    .unwrap();

    // 1) Live Engine + FeaturesPlugin + ScriptPlugin run + checkpoint/restore parity.
    let mut eng = builder.build(scene, 46).unwrap();
    eng.step(InputState::default()).unwrap();
    let cp = eng.checkpoint().unwrap();
    let mut restored = eng.restored_candidate(cp).unwrap();
    for _ in 0..3 {
        eng.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
    }
    assert_eq!(
        eng.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );

    let state = restored.world().resource::<ScriptState>().unwrap();
    assert!(
        state.last_errors.is_empty(),
        "unexpected script errors: {:?}",
        state.last_errors
    );
    let mvars = &state.entity_vars[MESH_ENT];
    let svars = &state.entity_vars[SPRITE_ENT];

    assert_eq!(mvars["color_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["emissive_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["sprite_missing"], ScriptValue::Bool(false));
    assert_eq!(mvars["hud_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["rich_hud_ok"], ScriptValue::Bool(true));
    assert_eq!(mvars["inactive_hud_ok"], ScriptValue::Bool(false));
    assert_eq!(mvars["missing_hud_ok"], ScriptValue::Bool(false));
    assert_eq!(svars["tint_ok"], ScriptValue::Bool(true));
    assert_eq!(svars["color_missing"], ScriptValue::Bool(false));
    assert_eq!(svars["emissive_missing"], ScriptValue::Bool(false));

    // Visual & HUD component state updated and clamped cleanly.
    assert_eq!(
        restored.world().get::<Shape>(MESH_ENT).unwrap().color,
        [1.0, 0.0, 0.4]
    );
    assert_eq!(
        restored.world().get::<Material>(MESH_ENT).unwrap().color,
        [1.0, 0.0, 0.4]
    );
    assert_eq!(
        restored.world().get::<Material>(MESH_ENT).unwrap().emissive,
        [10.0, 0.0, 2.5]
    );
    assert_eq!(
        restored.world().get::<Sprite>(SPRITE_ENT).unwrap().tint,
        [1.0, 0.0, 0.25, 0.75]
    );
    assert_eq!(
        restored.world().get::<UiElement>(HUD_ENT).unwrap().text,
        "SCORE: 42"
    );
    assert_eq!(
        restored.world().get::<UiState>(HUD_ENT).unwrap().text,
        "SCORE: 42"
    );
    let rich = restored.world().get::<UiText>(RICH_HUD_ENT).unwrap();
    assert_eq!(rich.spans.len(), 1);
    assert_eq!(rich.spans[0].text, "HP: 100");
    assert_eq!(
        restored
            .world()
            .get::<UiElement>(INACTIVE_HUD_ENT)
            .unwrap()
            .text,
        "KEEP"
    );

    // Analytical ray-sphere assertions.
    assert!((mvars["sph_hit"].as_f64().unwrap() - 4.0).abs() < 1e-12);
    assert_eq!(
        mvars["sph_inside"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert_eq!(
        mvars["sph_surface"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert!((mvars["sph_tangent"].as_f64().unwrap() - 5.0).abs() < 1e-12);
    assert_eq!(mvars["sph_miss"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["sph_behind"], ScriptValue::Float(-1.0));
    assert!((mvars["sph_r0_hit"].as_f64().unwrap() - 7.0).abs() < 1e-12);
    assert_eq!(mvars["sph_r0_miss"], ScriptValue::Float(-1.0));

    // Analytical ray-AABB 2D assertions.
    assert!((mvars["box_axis_hit"].as_f64().unwrap() - 3.0).abs() < 1e-12);
    assert!((mvars["box_diag_hit"].as_f64().unwrap() - libm::sqrt(8.0)).abs() < 1e-12);
    assert_eq!(
        mvars["box_inside"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert!((mvars["box_graze"].as_f64().unwrap() - 3.0).abs() < 1e-12);
    assert_eq!(mvars["box_parallel_miss"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["box_behind"], ScriptValue::Float(-1.0));
    assert_eq!(mvars["box_miss"], ScriptValue::Float(-1.0));

    // 2) Validation error paths: non-finite, type/domain, and arity.
    let mut host = MockHost::default();
    host.vars.insert("nan".into(), ScriptValue::Float(f64::NAN));
    host.vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    host.vars.insert("huge".into(), ScriptValue::Float(1e308));
    host.vars.insert(
        "long_str".into(),
        ScriptValue::Str("a".repeat(MAX_SCRIPT_STRING_BYTES + 1)),
    );
    host.vars.insert(
        "ctrl_str".into(),
        ScriptValue::Str("bad\u{0000}text".into()),
    );

    for bad in [
        "let x = set_color(get_var(\"nan\"), 0.0, 0.0);",
        "let x = set_emissive(0.0, get_var(\"inf\"), 0.0);",
        "let x = set_sprite_tint(0.0, 0.0, 0.0, get_var(\"nan\"));",
        "let x = ray_hits_sphere(get_var(\"nan\"), 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, get_var(\"huge\"), 0.0, 0.0, 2.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_aabb_2d(get_var(\"inf\"), 0.0, 1.0, 0.0, 1.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, get_var(\"huge\"), 0.0, 1.0, 1.0, 2.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_non_finite", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = set_color(\"r\", 0.0, 0.0);",
        "let x = set_emissive(0.0, false, 0.0);",
        "let x = set_sprite_tint(0.0, 0.0, 0.0, null);",
        "let x = set_ui_text(123, \"hi\");",
        "let x = set_ui_text(\"id\", 456);",
        "let x = set_ui_text(\"id\", get_var(\"long_str\"));",
        "let x = set_ui_text(\"id\", get_var(\"ctrl_str\"));",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0);",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, -0.5);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 5.0, 1.0, 2.0, 2.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 1.0, 5.0, 2.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_type_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }

    for bad in [
        "let x = set_color(1.0, 1.0);",
        "let x = set_emissive(1.0);",
        "let x = set_sprite_tint(1.0, 1.0, 1.0);",
        "let x = set_ui_text(\"id\");",
        "let x = ray_hits_sphere(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0);",
        "let x = ray_hits_aabb_2d(0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 2.0);",
    ] {
        let p = parse_program(bad).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, "script_arity_error", "bad={bad} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave47_script_vm_v13_trigger_camera_shake_2d_3d_and_errors() {
    const SCENE_ID: &str = "e9470000-0000-4000-8000-000000000000";
    const CAM_2D: &str = "e9470000-0000-4000-8000-000000000001";
    const CAM_3D: &str = "e9470000-0000-4000-8000-000000000002";
    const CAM_INACTIVE: &str = "e9470000-0000-4000-8000-000000000003";
    const DRIVER: &str = "e9470000-0000-4000-8000-000000000004";

    let script_src = r#"
        fn on_tick() {
            if tick() == 0 {
                set_var("zero_hit", trigger_camera_shake(0.0));
                set_var("hit_a", trigger_camera_shake(0.6));
                set_var("hit_clamped", trigger_camera_shake(2.5));
            }
        }
    "#;

    let make_engine = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(ScriptPlugin).unwrap();
        let scene: Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": SCENE_ID,
            "label": "Wave 47 Trigger Camera Shake",
            "entities": {
                CAM_2D: {
                    "label": "Cam2D",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 10.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.camera2d@1": { "height": 10.0 },
                        CAMERA_SHAKE2D: { "trauma": 0.0, "decay": 0.0, "seed": 11 }
                    }
                },
                CAM_3D: {
                    "label": "Cam3D",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 4.0, 8.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        CAMERA_SHAKE3D: { "trauma": 0.0, "decay": 0.0, "seed": 22 }
                    }
                },
                CAM_INACTIVE: {
                    "label": "CamInactive",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        CAMERA_SHAKE3D: { "trauma": 0.0, "decay": 0.0, "seed": 33 },
                        engine_core::activation::ACTIVATION: { "enabled": false }
                    }
                },
                DRIVER: {
                    "label": "Driver",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        SCRIPT: { "source": script_src }
                    }
                }
            }
        }))
        .unwrap();
        builder.build(scene, 47).unwrap()
    };

    let mut eng = make_engine();
    eng.step(InputState::default()).unwrap();
    let state = eng.world().resource::<ScriptState>().unwrap();
    assert!(state.last_errors.is_empty(), "{:?}", state.last_errors);
    let vars = &state.entity_vars[DRIVER];
    assert_eq!(vars["zero_hit"], ScriptValue::Bool(false));
    assert_eq!(vars["hit_a"], ScriptValue::Bool(true));
    assert_eq!(vars["hit_clamped"], ScriptValue::Bool(true));
    assert_eq!(
        eng.world().get::<CameraShake2d>(CAM_2D).unwrap().trauma,
        1.0
    );
    assert_eq!(
        eng.world().get::<CameraShake3d>(CAM_3D).unwrap().trauma,
        1.0
    );
    assert_eq!(
        eng.world()
            .get::<CameraShake3d>(CAM_INACTIVE)
            .unwrap()
            .trauma,
        0.0
    );

    // Scene with no camera shake components returns false cleanly.
    let mut empty_b = EngineBuilder::new();
    empty_b.add_plugin(ScriptPlugin).unwrap();
    let empty_scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e9470000-0000-4000-8000-000000000010",
        "label": "No Shake",
        "entities": {
            DRIVER: {
                "label": "Driver",
                "parent": null,
                "components": {
                    engine_model::TRANSFORM: {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    SCRIPT: { "source": "set_var(\"none\", trigger_camera_shake(0.5));" }
                }
            }
        }
    }))
    .unwrap();
    let mut empty_eng = empty_b.build(empty_scene, 1).unwrap();
    empty_eng.step(InputState::default()).unwrap();
    assert_eq!(
        empty_eng
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars[DRIVER]["none"],
        ScriptValue::Bool(false)
    );

    // Validation error paths via MockHost.
    let mut host = MockHost::default();
    host.vars.insert("nan".into(), ScriptValue::Float(f64::NAN));
    host.vars
        .insert("inf".into(), ScriptValue::Float(f64::INFINITY));
    for (src, code) in [
        (
            "let x = trigger_camera_shake(get_var(\"nan\"));",
            "script_non_finite",
        ),
        (
            "let x = trigger_camera_shake(get_var(\"inf\"));",
            "script_non_finite",
        ),
        ("let x = trigger_camera_shake(-0.1);", "script_type_error"),
        (
            "let x = trigger_camera_shake(\"hard\");",
            "script_type_error",
        ),
        ("let x = trigger_camera_shake();", "script_arity_error"),
        (
            "let x = trigger_camera_shake(0.5, 1.0);",
            "script_arity_error",
        ),
    ] {
        let p = parse_program(src).unwrap();
        let (err, used) = evaluate_program(&p, &mut host, DEFAULT_SCRIPT_FUEL).unwrap_err();
        assert_eq!(err.code, code, "src={src} err={err:?}");
        assert!(used > 0);
    }
}

#[test]
fn wave50_script_host_inplace_mutations_error_atomicity_and_bounded_scratch() {
    const DRIVER_A: &str = "e9500000-0000-4000-8000-000000000001";
    const DRIVER_B: &str = "e9500000-0000-4000-8000-000000000002";
    const TARGET: &str = "e9500000-0000-4000-8000-000000000003";
    const ERR_ENT: &str = "e9500000-0000-4000-8000-000000000004";

    let build_scene = || -> Scene {
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e9500000-0000-4000-8000-000000000000",
            "label": "Wave50 Script Host Perf",
            "entities": {
                DRIVER_A: {
                    "label": "Runner_A",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.material@1": {
                            "color": [0.2, 0.3, 0.4],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "emissive": [0.0, 0.0, 0.0]
                        },
                        "engine.sprite@1": {
                            "texture": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            "size": [1.0, 1.0],
                            "tint": [1.0, 1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": r#"
                                let n = tick();
                                translate(0.25, 0.0, 0.0);
                                set_rotation(0.1 * n);
                                set_rotation_euler(0.05, 0.1 * n, 0.0);
                                set_scale(1.0 + 0.01 * n, 1.0, 1.0);
                                set_color(0.5, 0.6, 0.7);
                                set_emissive(0.1, 0.2, 0.3);
                                set_sprite_tint(0.9, 0.8, 0.7, 1.0);
                                set_entity_pos("e9500000-0000-4000-8000-000000000003", 5.0, 0.0, 0.0);
                                look_at(5.0, 0.0, 0.0);
                                set_var("cnt", entity_count());
                                set_var("near", find_nearest_entity("Target_", 20.0));
                                set_var("in_rad", count_entities_in_radius(5.0, 0.0, 0.0, 1.0));
                                set_var("found", find_entity_in_radius(5.0, 0.0, 0.0, 1.0, 0));
                                set_var("with_mat", find_nearest_with_component("engine.material@1", 20.0));
                            "#
                        }
                    }
                },
                DRIVER_B: {
                    "label": "Runner_B",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [2.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": r#"
                                let t = tick();
                                set_pos(2.0 + 0.1 * t, 0.0, 0.0);
                                if t >= 3 {
                                    despawn_self();
                                }
                            "#
                        }
                    }
                },
                TARGET: {
                    "label": "Target_One",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [4.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.material@1": {
                            "color": [0.8, 0.2, 0.2],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "emissive": [0.0, 0.0, 0.0]
                        }
                    }
                },
                ERR_ENT: {
                    "label": "ErrorGuard",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [1.0, 2.0, 3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        SCRIPT: {
                            "source": "translate(1000000.0, 0.0, 0.0);"
                        }
                    }
                }
            }
        }))
        .unwrap()
    };

    let run_once = || -> (String, ScriptState, Transform, Transform) {
        let mut b = EngineBuilder::new();
        b.add_plugin(FeaturesPlugin).unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        let mut eng = b.build(build_scene(), 1).unwrap();
        // Warmup 2 ticks so steady-state scratch stabilizes, then advance through despawn and beyond.
        eng.advance(2, InputState::default()).unwrap();
        let caps_after_warmup = host::script_step_scratch_caps();
        eng.advance(8, InputState::default()).unwrap();
        let caps_after_steady = host::script_step_scratch_caps();
        assert_eq!(caps_after_steady, caps_after_warmup);

        let state = eng.world().resource::<ScriptState>().unwrap().clone();
        let driver_a_tf = eng.world().get::<Transform>(DRIVER_A).unwrap().clone();
        let err_ent_tf = eng.world().get::<Transform>(ERR_ENT).unwrap().clone();
        (eng.state_hash().unwrap(), state, driver_a_tf, err_ent_tf)
    };

    let (hash1, state1, driver_tf1, err_tf1) = run_once();
    let (hash2, state2, driver_tf2, err_tf2) = run_once();

    // Bit-exact determinism across independent runs.
    assert_eq!(hash1, hash2);
    assert_eq!(state1, state2);
    assert_eq!(driver_tf1, driver_tf2);
    assert_eq!(err_tf1, err_tf2);

    // Error atomicity: invalid translate left ERR_ENT's Transform completely untouched.
    assert_eq!(err_tf1.translation, [1.0, 2.0, 3.0]);
    assert!(
        state1.last_errors.iter().any(|e| e.entity_id == ERR_ENT),
        "expected error recorded for ERR_ENT: {:?}",
        state1.last_errors
    );

    // DRIVER_B despawned on tick 3 => pruned from steady-state last_fuel_used.
    assert!(state1.last_fuel_used.contains_key(DRIVER_A));
    assert!(!state1.last_fuel_used.contains_key(DRIVER_B));

    // Spatial queries & in-place mutations took effect cleanly.
    assert!(
        !state1.last_errors.iter().any(|e| e.entity_id == DRIVER_A),
        "unexpected DRIVER_A errors: {:?}",
        state1.last_errors
    );
    let vars = &state1.entity_vars[DRIVER_A];
    assert_eq!(vars["cnt"], ScriptValue::Int(3));
    assert_eq!(vars["near"], ScriptValue::Str(TARGET.into()));
    assert_eq!(vars["in_rad"], ScriptValue::Int(1));
    assert_eq!(vars["found"], ScriptValue::Str(TARGET.into()));
    assert_eq!(vars["with_mat"], ScriptValue::Str(TARGET.into()));
    assert!((driver_tf1.translation[0] - 2.5).abs() < 1e-4);
}
