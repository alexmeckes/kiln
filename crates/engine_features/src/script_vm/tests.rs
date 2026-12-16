use super::*;
use crate::FeaturesPlugin;
use engine_core::{Engine, EngineBuilder, InputState, Transform, canonical_hash};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
const ENTITY_A: &str = "e1000000-0000-4000-8000-000000000001";
const ENTITY_B: &str = "e1000000-0000-4000-8000-000000000002";

#[derive(Default)]
struct MockHost {
    id: String,
    tick: u64,
    dt: f64,
    pos: [f64; 3],
    rot_yaw: f64,
    scale: [f64; 3],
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

fn eval_standalone(source: &str, fuel: u32) -> Result<EvalOutcome, (EvalError, u32)> {
    let program = parse_program(source).expect("valid script");
    let mut host = MockHost {
        tick: 7,
        dt: 1.0 / 60.0,
        active: true,
        ..Default::default()
    };
    evaluate_program(&program, &mut host, fuel)
}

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

#[test]
fn lexer_parser_syntax_errors_report_exact_line_and_column() {
    let err = parse_program("let x = 1;\nlet y = 2\nlet z = 3;").unwrap_err();
    assert_eq!(err.line, 3);
    assert_eq!(err.col, 1);
    assert!(err.to_string().contains("3:1"), "{err}");

    let err = parse_program("// comment\nlet s = \"unclosed;").unwrap_err();
    assert_eq!(err.line, 2);
    assert_eq!(err.col, 9);

    let err = parse_program("let x = 1 @ 2;").unwrap_err();
    assert_eq!(err.line, 1);
    assert_eq!(err.col, 11);

    let err = parse_program("fn f(a, a) { return a; }").unwrap_err();
    assert_eq!(err.line, 1);
    assert!(err.message.contains("duplicate parameter"));

    let err = parse_program("fn f() {} fn f() {}").unwrap_err();
    assert!(err.message.contains("duplicate function"));

    // Deeply nested expression fails cleanly at MAX_AST_DEPTH instead of stack overflow.
    let deep = format!(
        "let x = {}1{};",
        "(".repeat(MAX_AST_DEPTH + 4),
        ")".repeat(MAX_AST_DEPTH + 4)
    );
    let err = parse_program(&deep).unwrap_err();
    assert!(err.message.contains("nesting depth"), "{err}");

    // Scene validation rejects syntax-invalid engine.script@1 at load time.
    let bad_scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "Broken",
            [0.0; 3],
            ScriptComponent {
                source: "let x = 1 +\n;".into(),
                ..Default::default()
            },
        ),
    )]);
    let err = build_engine(bad_scene)
        .err()
        .expect("syntax error must reject scene");
    assert!(err.contains("script syntax error at 2:1"), "{err}");
}

#[test]
fn script_value_json_roundtrip_and_bounds_validation() {
    let values = [
        ScriptValue::Null,
        ScriptValue::Bool(true),
        ScriptValue::Bool(false),
        ScriptValue::Int(0),
        ScriptValue::Int(-42),
        ScriptValue::Int(MAX_SAFE_INT),
        ScriptValue::Float(0.0),
        ScriptValue::Float(1.0),
        ScriptValue::Float(3.25),
        ScriptValue::Str("orbit_ready".into()),
        ScriptValue::Vec2([1.5, -2.5]),
        ScriptValue::Vec3([0.25, 1.0, -4.5]),
    ];
    for value in &values {
        validate_script_value(value).unwrap();
        let encoded = serde_json::to_value(value).unwrap();
        let decoded: ScriptValue = serde_json::from_value(encoded).unwrap();
        assert_eq!(&decoded, value);
    }

    // Reject NaN, Inf, oversize ints, control chars, and fuel out of range.
    assert!(validate_script_value(&ScriptValue::Float(f64::NAN)).is_err());
    assert!(validate_script_value(&ScriptValue::Float(f64::INFINITY)).is_err());
    assert!(validate_script_value(&ScriptValue::Vec2([1.0, f64::NAN])).is_err());
    assert!(validate_script_value(&ScriptValue::Vec3([0.0, f64::NEG_INFINITY, 0.0])).is_err());
    assert!(validate_script_value(&ScriptValue::Int(MAX_SAFE_INT + 1)).is_err());
    assert!(validate_script_value(&ScriptValue::Str("bad\nline".into())).is_err());
    assert!(
        validate_script_value(&ScriptValue::Str("a".repeat(MAX_SCRIPT_STRING_BYTES + 1))).is_err()
    );

    let bad_fuel = ScriptComponent {
        source: "let x = 1;".into(),
        fuel_limit: MIN_SCRIPT_FUEL - 1,
        ..Default::default()
    };
    assert!(validate_script_component(&bad_fuel).is_err());
    let huge_fuel = ScriptComponent {
        source: "let x = 1;".into(),
        fuel_limit: MAX_SCRIPT_FUEL + 1,
        ..Default::default()
    };
    assert!(validate_script_component(&huge_fuel).is_err());
}

#[test]
fn arithmetic_vectors_and_libm_math_determinism() {
    let src = r#"
        // Arithmetic, precedence, compound assignment, short-circuit logic
        let a = 2 + 3 * 4;
        a += 6;
        a -= 5;
        a *= 2;
        a /= 3;
        let rem = a % 4;
        let sc_and = false && (1 / 0 == 0);
        let sc_or = true || (1 / 0 == 0);

        // Vec2 & Vec3 component math + field access
        let v2 = (vec2(3.0, 4.0) + vec2(0.0, 0.0)) * 2.0 / 2.0;
        let n2 = normalize(v2);
        let z3 = normalize(vec3(0.0, 0.0, 0.0));
        let v3 = vec3(1.0, 2.0, 3.0) + vec3(3.0, 2.0, 1.0);
        let d3 = dot(v3, vec3(1.0, 0.5, 0.25));

        // libm builtins
        let s = sin(0.5);
        let c = cos(0.5);
        let t = tan(0.25);
        let ang = atan2(1.0, 1.0);
        let sq = sqrt(9.0);
        let cl = clamp(lerp(0.0, 10.0, 0.35), 1.0, 3.0);
        let fl = floor(2.9) + ceil(2.1) + round(2.5) + abs(-4.0) + min(2, 5) + max(2, 5);

        if sc_and || !sc_or {
            return -1.0;
        }
        return vec3(
            s + c + t + ang,
            len(v2) + n2.x + n2.y + z3.z + d3 + sq + cl,
            fl + rem
        );
    "#;
    let outcome = eval_standalone(src, DEFAULT_SCRIPT_FUEL).unwrap();
    let expected = ScriptValue::Vec3([
        libm::sin(0.5) + libm::cos(0.5) + libm::tan(0.25) + libm::atan2(1.0, 1.0),
        5.0 + 0.6 + 0.8 + 0.0 + 7.0 + 3.0 + 3.0,
        (2.0 + 3.0 + 3.0 + 4.0 + 2.0 + 5.0) + 2.0,
    ]);
    assert_eq!(outcome.value, expected);
    assert!(outcome.fuel_used > 0 && outcome.fuel_used < DEFAULT_SCRIPT_FUEL);

    // Runtime domain errors: div-by-zero and sqrt of negative.
    let (err, _) = eval_standalone("let x = 10 / 0;", 256).unwrap_err();
    assert_eq!(err.code, "script_div_by_zero");
    let (err, _) = eval_standalone("let x = sqrt(-1.0);", 256).unwrap_err();
    assert_eq!(err.code, "script_non_finite");
}

#[test]
fn control_flow_while_for_break_continue_and_recursion_depth() {
    let src = r#"
        fn fib(n) {
            if n <= 1 {
                return n;
            } else {
                return fib(n - 1) + fib(n - 2);
            }
        }

        let sum = 0;
        for i in 0..10 {
            if i == 3 {
                continue;
            }
            if i == 8 {
                break;
            }
            sum += i;
        }

        let w = 0;
        let acc = 0;
        while w < 5 {
            w += 1;
            if w == 2 {
                continue;
            }
            acc += w;
        }

        return fib(8) * 1000 + sum * 10 + acc;
    "#;
    let outcome = eval_standalone(src, DEFAULT_SCRIPT_FUEL).unwrap();
    // fib(8) = 21; sum = 0+1+2+4+5+6+7 = 25; acc = 1+3+4+5 = 13
    assert_eq!(outcome.value, ScriptValue::Int(21_000 + 250 + 13));

    // Auto-invoked fn on_tick() when there are no top-level statements.
    let on_tick_out = eval_standalone("fn on_tick() { return 77; }", 256).unwrap();
    assert_eq!(on_tick_out.value, ScriptValue::Int(77));

    // Infinite recursion halts cleanly at MAX_CALL_DEPTH.
    let (err, _) = eval_standalone(
        "fn boom(n) { return boom(n + 1); } boom(0);",
        MAX_SCRIPT_FUEL,
    )
    .unwrap_err();
    assert_eq!(err.code, "script_call_depth_exceeded");
}

#[test]
fn fuel_exhaustion_halts_infinite_loop_deterministically() {
    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "InfiniteLooper",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: "let i = 0; while true { i += 1; }".into(),
                    fuel_limit: 128,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (
            ENTITY_B,
            script_entity(
                "HealthyNeighbor",
                [1.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: "translate(2.0, 0.0, 0.0); set_global(\"healthy\", true);".into(),
                    fuel_limit: 256,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);
    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();

    let state = engine.world().resource::<ScriptState>().unwrap();
    assert_eq!(state.last_errors.len(), 1);
    assert_eq!(state.last_errors[0].entity_id, ENTITY_A);
    assert_eq!(state.last_errors[0].code, "script_fuel_exhausted");
    assert_eq!(state.last_fuel_used.get(ENTITY_A), Some(&128));
    assert!(state.last_fuel_used.get(ENTITY_B).copied().unwrap_or(0) > 0);
    assert_eq!(state.globals.get("healthy"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_B)
            .unwrap()
            .translation,
        [3.0, 0.0, 0.0]
    );
}

#[test]
fn engine_host_builtins_pos_actions_signals_events_active_and_despawn() {
    let script_a = r#"
        let speed = get_param("speed", 1.0);
        let count = get_var("count", 0) + 1;
        set_var("count", count);
        let p = get_pos();
        if action_pressed("boost") {
            let mult = action_value("boost");
            set_pos(p.x + speed * mult, p.y + dt() * 60.0, p.z);
            emit_signal("boosted");
            emit_event("boost_tick", tick());
        } else {
            translate(speed, 0.0, 0.0);
        }
        if count == 3 {
            set_active(false);
        }
    "#;
    let script_b = r#"
        if has_signal("boosted") {
            let seen = get_global("signals_seen", 0) + 1;
            set_global("signals_seen", seen);
            emit_event("heard_boost", seen);
            despawn_self();
        }
    "#;
    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "Actor",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: script_a.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::from([("speed".into(), ScriptValue::Float(2.0))]),
                },
            ),
        ),
        (
            ENTITY_B,
            script_entity(
                "Listener",
                [10.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: script_b.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
    ]);
    let mut engine = build_engine(scene).unwrap();

    // Tick 1: boost pressed -> A moves to (4, 1, 0) and queues "boosted" for NEXT tick (not same tick).
    let mut boost_input = InputState::default();
    boost_input.actions.insert("boost".into(), 2.0);
    engine.step(boost_input).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [4.0, 1.0, 0.0]
    );
    assert!(
        engine.world().contains(ENTITY_B),
        "signal must deliver next tick, not same tick"
    );
    {
        let st = engine.world().resource::<ScriptState>().unwrap();
        assert_eq!(st.globals.get("signals_seen"), None);
        assert_eq!(st.next_tick_signals, vec!["boosted".to_string()]);
        assert_eq!(st.last_events.len(), 1);
        assert_eq!(st.last_events[0].name, "boost_tick");
        assert_eq!(st.last_events[0].value, ScriptValue::Int(0));
    }

    // Tick 2: no boost -> A translates +2 to (6, 1, 0); B receives "boosted", emits event, and despawns itself.
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [6.0, 1.0, 0.0]
    );
    assert!(!engine.world().contains(ENTITY_B));
    {
        let st = engine.world().resource::<ScriptState>().unwrap();
        assert_eq!(st.globals.get("signals_seen"), Some(&ScriptValue::Int(1)));
        assert!(st.signals.is_empty());
        assert!(st.next_tick_signals.is_empty());
        assert_eq!(st.last_events.len(), 1);
        assert_eq!(st.last_events[0].name, "heard_boost");
    }

    // Tick 3: A reaches count == 3 and calls set_active(false); Tick 4 should skip A.
    engine.step(InputState::default()).unwrap();
    assert!(!engine.world().is_entity_active(ENTITY_A));
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [8.0, 1.0, 0.0]
    );
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_A)
            .unwrap()
            .translation,
        [8.0, 1.0, 0.0]
    );
}

#[test]
fn compiled_ast_cache_and_hot_reload_preserve_entity_vars() {
    const CACHE_ENTITY: &str = "e1000000-0000-4000-8000-000000000099";
    let scene = build_script_scene(vec![(
        CACHE_ENTITY,
        script_entity(
            "HotReloadable",
            [0.0; 3],
            ScriptComponent {
                enabled: true,
                source: "let n = get_var(\"counter\", 0) + 1; set_var(\"counter\", n); translate(1.0, 0.0, 0.0);".into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::new(),
            },
        ),
    )]);
    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();
    let first_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("compiled AST cached");
    let before_steady = compiled_script_cache_stats();
    engine.advance(9, InputState::default()).unwrap();
    let after_steady = compiled_script_cache_stats();
    let steady_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("compiled AST still cached");
    assert_eq!(
        first_ptr, steady_ptr,
        "steady-state ticks must reuse the exact cached AST pointer without reparsing"
    );
    assert!(
        after_steady.hits - before_steady.hits >= 9,
        "subsequent steady-state ticks must record compiled AST cache hits"
    );
    assert_eq!(
        engine
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars
            .get(CACHE_ENTITY)
            .and_then(|m| m.get("counter")),
        Some(&ScriptValue::Int(10))
    );

    // Hot-reload the entity's script source while keeping persistent entity_vars intact.
    engine = engine
        .edited_candidate(|world| {
            world.insert(
                CACHE_ENTITY,
                ScriptComponent {
                    enabled: true,
                    source: "let n = get_var(\"counter\", 0) + 100; set_var(\"counter\", n); translate(0.0, 5.0, 0.0);".into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            )
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let reloaded_ptr = host::cached_program_ptr(CACHE_ENTITY).expect("reloaded AST cached");
    assert_ne!(
        steady_ptr, reloaded_ptr,
        "hot-reload source edit must recompile and replace the cached AST"
    );
    assert_eq!(
        engine
            .world()
            .resource::<ScriptState>()
            .unwrap()
            .entity_vars
            .get(CACHE_ENTITY)
            .and_then(|m| m.get("counter")),
        Some(&ScriptValue::Int(110))
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(CACHE_ENTITY)
            .unwrap()
            .translation,
        [10.0, 5.0, 0.0]
    );
}

#[test]
fn checkpoint_save_restore_produces_bit_exact_parity() {
    let orbit_source = r#"
        let t = get_var("angle", 0.0) + dt() * get_param("omega", 2.0);
        set_var("angle", t);
        let r = get_param("radius", 3.0);
        set_pos(cos(t) * r, sin(t) * 0.5, sin(t) * r);
        let steps = get_global("steps", 0) + 1;
        set_global("steps", steps);
        if steps % 3 == 0 {
            emit_signal("pulse");
        }
        if has_signal("pulse") {
            emit_event("pulse_ack", steps);
        }
    "#;
    let scene = build_script_scene(vec![(
        ENTITY_A,
        script_entity(
            "Orbiter",
            [3.0, 0.0, 0.0],
            ScriptComponent {
                enabled: true,
                source: orbit_source.into(),
                fuel_limit: DEFAULT_SCRIPT_FUEL,
                params: BTreeMap::from([
                    ("omega".into(), ScriptValue::Float(1.75)),
                    ("radius".into(), ScriptValue::Float(4.0)),
                ]),
            },
        ),
    )]);

    // Continuous 15-tick reference run.
    let mut continuous = build_engine(scene.clone()).unwrap();
    continuous.advance(15, InputState::default()).unwrap();

    // Split run: 5 ticks -> checkpoint -> restore -> 10 more ticks.
    let mut split = build_engine(scene.clone()).unwrap();
    split.advance(5, InputState::default()).unwrap();
    let checkpoint = split.checkpoint().unwrap();

    let mut restored = build_engine(scene).unwrap();
    restored.restore(checkpoint).unwrap();
    restored.advance(10, InputState::default()).unwrap();

    assert_eq!(
        continuous.state_hash().unwrap(),
        restored.state_hash().unwrap()
    );
    assert_eq!(
        continuous.world().resource::<ScriptState>(),
        restored.world().resource::<ScriptState>()
    );
    assert_eq!(
        continuous.world().get::<Transform>(ENTITY_A),
        restored.world().get::<Transform>(ENTITY_A)
    );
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
fn wave22_entity_transform_nearest_tiebreak_rotation_and_scale_builtins() {
    const ENTITY_C: &str = "e1000000-0000-4000-8000-000000000003";
    const ENTITY_D: &str = "e1000000-0000-4000-8000-000000000004";

    let seeker_script = r#"
        let me = entity_id();
        set_global("self_id", me);

        // Two equally distant "Enemy_" targets (ENTITY_B at +5, ENTITY_C at -5):
        // ascending UUID tie-break must pick ENTITY_B deterministically.
        let nearest = find_nearest_entity("Enemy_", 10.0);
        set_global("nearest_enemy", nearest);
        let too_close = find_nearest_entity("Enemy_", 2.0);
        set_global("none_in_range", too_close);

        let d_vec2 = distance(vec2(0.0, 0.0), vec2(3.0, 4.0));
        let d_vec3 = distance(vec3(1.0, 2.0, 2.0), vec3(1.0, 2.0, 5.0));
        let d_ent = distance(me, nearest);
        let d_missing = distance(me, "00000000-0000-4000-8000-000000000000");
        set_global("d_vec2", d_vec2);
        set_global("d_vec3", d_vec3);
        set_global("d_ent", d_ent);
        set_global("d_missing", d_missing);

        // Read/write another entity's position + missing entity returns false/null.
        let before_pos = get_entity_pos(nearest);
        set_global("enemy_before", before_pos);
        set_global("missing_pos", get_entity_pos("00000000-0000-4000-8000-000000000000"));
        set_global("moved_ok", set_entity_pos(nearest, 9.0, 0.0, 0.0));
        set_global("moved_missing", set_entity_pos("00000000-0000-4000-8000-000000000000", 1.0, 2.0, 3.0));

        // Rotation & scale round-trip via libm.
        set_rotation(1.0);
        set_global("yaw_after", get_rotation());
        set_rotation_euler(0.0, 0.5, 0.0);
        set_global("euler_yaw", get_rotation());
        set_scale(2.0, 3.0, 4.0);
        set_global("scale_after", get_scale());
    "#;

    let passive_entity = |label: &str, pos: [f32; 3]| EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: pos,
                ..Transform::default()
            }),
        )]),
    };

    let scene = build_script_scene(vec![
        (
            ENTITY_A,
            script_entity(
                "Seeker",
                [0.0, 0.0, 0.0],
                ScriptComponent {
                    enabled: true,
                    source: seeker_script.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                },
            ),
        ),
        (ENTITY_B, passive_entity("Enemy_Alpha", [5.0, 0.0, 0.0])),
        (ENTITY_C, passive_entity("Enemy_Beta", [-5.0, 0.0, 0.0])),
        (ENTITY_D, passive_entity("Ally_Close", [1.0, 0.0, 0.0])),
    ]);

    let mut engine = build_engine(scene).unwrap();
    engine.step(InputState::default()).unwrap();

    let st = engine.world().resource::<ScriptState>().unwrap();
    assert!(st.last_errors.is_empty(), "{:?}", st.last_errors);
    assert_eq!(
        st.globals.get("self_id"),
        Some(&ScriptValue::Str(ENTITY_A.into()))
    );
    assert_eq!(
        st.globals.get("nearest_enemy"),
        Some(&ScriptValue::Str(ENTITY_B.into())),
        "equal-distance tie-break must deterministically select ascending UUID"
    );
    assert_eq!(st.globals.get("none_in_range"), Some(&ScriptValue::Null));
    assert_eq!(st.globals.get("d_vec2"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(st.globals.get("d_vec3"), Some(&ScriptValue::Float(3.0)));
    assert_eq!(st.globals.get("d_ent"), Some(&ScriptValue::Float(5.0)));
    assert_eq!(st.globals.get("d_missing"), Some(&ScriptValue::Null));
    assert_eq!(
        st.globals.get("enemy_before"),
        Some(&ScriptValue::Vec3([5.0, 0.0, 0.0]))
    );
    assert_eq!(st.globals.get("missing_pos"), Some(&ScriptValue::Null));
    assert_eq!(st.globals.get("moved_ok"), Some(&ScriptValue::Bool(true)));
    assert_eq!(
        st.globals.get("moved_missing"),
        Some(&ScriptValue::Bool(false))
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(ENTITY_B)
            .unwrap()
            .translation,
        [9.0, 0.0, 0.0]
    );
    let yaw = st
        .globals
        .get("yaw_after")
        .and_then(ScriptValue::as_f64)
        .unwrap();
    assert!((yaw - 1.0).abs() < 1e-5, "yaw={yaw}");
    let euler_yaw = st
        .globals
        .get("euler_yaw")
        .and_then(ScriptValue::as_f64)
        .unwrap();
    assert!((euler_yaw - 0.5).abs() < 1e-5, "euler_yaw={euler_yaw}");
    assert_eq!(
        st.globals.get("scale_after"),
        Some(&ScriptValue::Vec3([2.0, 3.0, 4.0]))
    );
    assert_eq!(
        engine.world().get::<Transform>(ENTITY_A).unwrap().scale,
        [2.0, 3.0, 4.0]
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
                    crate::audio_mixer::AUDIO_MIXER.into(),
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
        .get::<crate::audio_mixer::AudioMixerState>(ENTITY_B)
        .unwrap();
    assert_eq!(mixer_state.voices.len(), 1);
    assert_eq!(mixer_state.voices[0].cue, "ping");
}

#[test]
fn wave22_dry_run_script_validates_profiles_fuel_and_reports_errors() {
    let report = dry_run_script(
        r#"
            let step = get_var("step", 0) + 1;
            set_var("step", step);
            let s = get_param("step_x", 1.0);
            translate(s, 0.0, 0.0);
            emit_signal("tick_done");
            emit_event("prog", step);
            play_cue("beep");
        "#,
        BTreeMap::from([("step_x".into(), ScriptValue::Float(2.5))]),
        DEFAULT_SCRIPT_FUEL,
        4,
    );
    assert!(report.valid, "{:?}", report.diagnostics);
    assert_eq!(report.ticks_run, 4);
    assert!(report.total_fuel_used > 0);
    assert!(report.max_tick_fuel > 0);
    assert_eq!(report.vars.get("step"), Some(&ScriptValue::Int(4)));
    assert_eq!(report.final_pos, [10.0, 0.0, 0.0]);
    assert_eq!(report.events.len(), 4);
    assert_eq!(report.cues.len(), 4);
    assert_eq!(report.signals.len(), 4);

    // 0-tick syntax check passes without stepping.
    let syntax_only = dry_run_script("let x = sin(0.5);", BTreeMap::new(), DEFAULT_SCRIPT_FUEL, 0);
    assert!(syntax_only.valid);
    assert_eq!(syntax_only.ticks_run, 0);

    // Over-limit ticks rejected cleanly.
    let over_ticks = dry_run_script(
        "let x = 1;",
        BTreeMap::new(),
        DEFAULT_SCRIPT_FUEL,
        MAX_DRY_RUN_TICKS + 1,
    );
    assert!(!over_ticks.valid);
    assert!(!over_ticks.diagnostics.is_empty());
}
