//! Authoring-time effect analysis over resolved calls, before bytecode fusion.
//! Include *all* function bodies and branches, even if a dry run misses them.
use super::compiler::{CallTarget, CompiledProgram, EntityBuiltin, IRExpr, WorldBuiltin};
use super::parser::ParseError;
use engine_core::effects::Effects;

pub(super) fn analyze(
    program: &CompiledProgram,
    policy: Option<&Effects>,
) -> Result<Effects, ParseError> {
    let mut all = Effects::default();
    for expr in &program.exprs {
        let IRExpr::Call {
            target,
            arg_start,
            arg_len,
            span,
        } = *expr
        else {
            continue;
        };
        let mut call = Effects::default();
        let name = match target {
            CallTarget::Math(_) | CallTarget::Geometry(_) | CallTarget::UserFn(_) => continue,
            CallTarget::Unknown(idx) => {
                call.opaque = true;
                &program.strings[idx as usize]
            }
            CallTarget::Entity(builtin) => {
                entity(&mut call, builtin, arg_len);
                builtin.name()
            }
            CallTarget::World(builtin) => {
                let key = if arg_len != 0 {
                    let id = program.call_args[arg_start as usize];
                    match program.exprs[id.0 as usize] {
                        IRExpr::Str(idx) => Some(program.strings[idx as usize].as_ref()),
                        _ => None,
                    }
                } else {
                    None
                };
                world(&mut call, builtin, arg_len, key);
                builtin.name()
            }
        };
        if let Some(policy) = policy {
            let denied = call.violations(policy);
            if !denied.is_empty() {
                return Err(ParseError {
                    line: span.line,
                    col: span.col,
                    message: format!(
                        "{name} exceeds @kiln-effects: {}",
                        serde_json::json!(denied)
                    ),
                });
            }
        }
        all.include(&call);
    }
    Ok(all)
}

fn entity(e: &mut Effects, builtin: EntityBuiltin, argc: u16) {
    use EntityBuiltin::*;
    match builtin {
        Tick | Dt => e.read("tick"),
        EntityId
        | GetLabel
        | GetParent
        | GetChildrenCount
        | HasComponent
        | CountEntitiesWithComponent
        | FindEntityByLabel
        | IsActive
        | EntityCount => e.read("entities"),
        GetPos | GetRotation | GetScale => e.read("self.transform"),
        GetPosX | GetPosY | GetPosZ if argc == 0 => e.read("self.transform"),
        GetPosX
        | GetPosY
        | GetPosZ
        | GetEntityPos
        | GetEntityRotation
        | GetEntityScale
        | DistanceTo
        | Distance
        | FindNearestEntity
        | CountEntitiesInRadius
        | FindEntityInRadius
        | FindNearestWithComponent => {
            e.read("entities");
            e.read("world.transform");
        }
        MoveTowardEntity => {
            e.read("entities");
            e.read("world.transform");
            e.write("self.transform");
        }
        SetPos | Translate | MoveBy | SetRotation | SetRotationEuler | LookAt | SetScale => {
            e.write("self.transform");
        }
        SetEntityPos => {
            e.read("entities");
            e.write("world.transform");
        }
        SetVisible => {
            // Presentation visibility and both UI element/state flags may change.
            e.read("entities");
            e.write("visual");
            e.write("ui");
        }
        SetActive => e.write("entities"),
        SpawnPrimitive => {
            e.write("entities");
            e.write("world.transform");
            e.write("visual");
        }
        DespawnEntity | DespawnSelf => {
            // Entity removal also flushes cooldowns and erases local variables.
            e.write("entities");
            e.write("cooldowns");
            e.write("vars");
        }
    }
}

fn world(e: &mut Effects, builtin: WorldBuiltin, argc: u16, key: Option<&str>) {
    use WorldBuiltin::*;
    match builtin {
        Str => {}
        PlayCue => {
            // An active spatial mixer can consume the cue immediately.
            e.read("entities");
            e.read("tick");
            e.read("self.transform");
            e.write("audio");
            e.emit("cue");
        }
        EmitSignal => e.emit("signal"),
        EmitEvent => {
            e.read("entities");
            e.read("tick");
            e.emit("event");
        }
        HasSignal => e.read("signals"),
        ActionPressed | InputDown | InputPressed | IsPressed | GetInputAxis | InputAxis
        | ActionValue => e.read("input"),
        RandF32 if argc == 0 => e.write("rng"),
        RandRange if argc == 2 => e.write("rng"),
        RandInt if argc == 2 => {
            // Unseeded integer draws mix entity identity and the VM draw counter.
            e.read("entities");
            e.read("tick");
            e.write("rng");
        }
        RandInt | RandF32 | RandRange => e.read("tick"),
        CooldownReady => {
            e.read("entities");
            e.read("tick");
            e.write("cooldowns");
        }
        GetVar => e.read("vars"),
        SetVar => e.write("vars"),
        GetParam => e.read("params"),
        GetVarOr | GetGlobal | GameGet => {
            if builtin == GetVarOr {
                e.read("vars");
            }
            e.read("globals");
            if key.is_none_or(|name| name.starts_with("__cd:")) {
                e.read("cooldowns");
            }
        }
        SetGlobal | GameSet | GameAdd => {
            e.write("globals");
            if key.is_none_or(|name| name.starts_with("__cd:")) {
                e.write("cooldowns");
            }
        }
        SetColor | SetEmissive | SetSpriteTint => e.write("visual"),
        SetUiText => {
            e.read("entities");
            e.write("ui");
        }
        TriggerCameraShake => e.write("camera"),
    }
}

#[cfg(test)]
mod tests {
    use crate::script_vm::{analyze_effects, dry_run_script, parse_program};

    #[test]
    fn resolved_calls_cover_unused_functions_and_never_depend_on_inputs() {
        let source = r#"
            fn set_global(a, b) { return a + b; }
            fn unused() { if false { set_pos(1,2,3); play_cue("hit"); } }
            let value = set_global(1, 2);
            if cooldown_ready("hit", 20) { game_add("score", 1); }
            let noise = rand_f32(1);
        "#;
        let effects = analyze_effects(source).unwrap();
        assert_eq!(
            effects.writes.into_iter().collect::<Vec<_>>(),
            ["audio", "cooldowns", "globals", "self.transform"]
        );
        assert_eq!(
            effects.reads.into_iter().collect::<Vec<_>>(),
            ["entities", "tick"]
        );
        assert!(effects.emits.contains("cue"));
        assert!(
            analyze_effects("rand_f32();")
                .unwrap()
                .writes
                .contains("rng")
        );
        assert!(
            analyze_effects("rand_int(0, 4);")
                .unwrap()
                .writes
                .contains("rng")
        );
        assert!(
            !analyze_effects("rand_int(42, 0, 4);")
                .unwrap()
                .writes
                .contains("rng")
        );
        assert!(
            analyze_effects("set_global(get_param(\"k\", \"k\"), 1);")
                .unwrap()
                .writes
                .contains("cooldowns")
        );
        assert!(
            analyze_effects("fn set_global() { return 1; } set_global();")
                .unwrap()
                .is_empty()
        );
        assert!(analyze_effects("some_future_fn();").unwrap().opaque);
    }

    #[test]
    fn policies_include_conditional_host_writes_and_entity_lookups() {
        for (source, required) in [
            (r#"set_visible(false);"#, &["visual", "ui"][..]),
            (r#"set_ui_text("a", "ok");"#, &["ui"][..]),
            (
                r#"spawn_primitive("cube", 0, 0, 0);"#,
                &["entities", "world.transform", "visual"][..],
            ),
            (r#"despawn_self();"#, &["entities", "vars", "cooldowns"][..]),
            (r#"set_entity_pos("a", 0, 0, 0);"#, &["world.transform"][..]),
            (r#"play_cue("shot");"#, &["audio"][..]),
        ] {
            let effects = analyze_effects(source).unwrap();
            assert!(
                effects.reads.contains("entities") || effects.writes.contains("entities"),
                "{source}"
            );
            for field in required {
                let mut policy = effects.clone();
                assert!(policy.writes.remove(*field), "{field} in {source}");
                let denied = format!("// @kiln-effects {}\n{source}", serde_json::json!(policy));
                let err = parse_program(&denied).unwrap_err();
                assert!(err.message.contains(field), "{err:?}");
            }
        }
    }

    #[test]
    fn policy_precedes_execution_and_reports_exact_source() {
        let bad =
            "// @kiln-effects {\"reads\":[\"tick\"]}\nif false { cooldown_ready(\"fire\", 3); }";
        let err = parse_program(bad).unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.message.contains("cooldowns"));
        let good = bad.replace(
            "[\"tick\"]",
            "[\"entities\",\"tick\"],\"writes\":[\"cooldowns\"]",
        );
        let report = dry_run_script(&good, Default::default(), 256, 0);
        assert!(report.valid);
        assert!(report.effects.unwrap().writes.contains("cooldowns"));
        for source in [
            "// @kiln-effects {\"write\":[\"globals\"]}",
            "// @kiln-effects {}\n// @kiln-effects {}",
            "// @kiln-effects {}\nunknown_fn();",
            "// @kiln-effects {}\nlet x = rand_range(0,1);",
        ] {
            assert!(parse_program(source).is_err(), "{source}");
        }
        assert!(parse_program(r#"let text = "// @kiln-effects {}"; set_var("k",text);"#).is_ok());
    }
}
