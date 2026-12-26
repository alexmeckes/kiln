use super::*;
use crate::{
    AnimationParameter, AnimationParameters, AudioMixer, AudioPlayOptions, Sequence, SequenceState,
};
use BehaviorValueType::{Bool, Integer, Number, Text};
use engine_model::Scene;
use serde::de::DeserializeOwned;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Burst {
    count: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sound {
    cue: String,
    gain: f32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NumberParameter {
    name: String,
    value: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoolParameter {
    name: String,
    value: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntegerParameter {
    name: String,
    value: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextParameter {
    name: String,
    value: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoolValue {
    value: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Numbers {
    left: f64,
    right: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Integers {
    left: i64,
    right: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Texts {
    left: String,
    right: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextValue {
    value: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NumberValue {
    value: f64,
}

fn descriptor(
    name: &str,
    description: &str,
    component: Option<&str>,
    arguments: &[(&str, BehaviorValueType)],
    writes: &[&str],
) -> BehaviorCapabilityDescriptor {
    let mut reads: Vec<String> = component.into_iter().map(str::to_owned).collect();
    match name {
        "sequence.playing" => reads.push(crate::SEQUENCE_STATE.into()),
        _ if name.starts_with("gpu_particles.") => {
            reads.push(engine_model::gpu_particles::GPU_PARTICLE_STATE.into())
        }
        "ui.toggle_equals" | "ui.number_greater" | "ui.text_equals" => {
            reads.push(crate::UI_WIDGET_STATE.into())
        }
        "ui.set_locale" => reads.push(crate::UI_LOCALE_STATE.into()),
        _ => {}
    }
    BehaviorCapabilityDescriptor {
        name: name.into(),
        version: 1,
        description: description.into(),
        arguments: arguments
            .iter()
            .map(|(name, kind)| ((*name).into(), *kind))
            .collect(),
        required_component: component.map(str::to_owned),
        reads,
        writes: writes.iter().map(|value| (*value).into()).collect(),
    }
}
fn component<T: DeserializeOwned>(scene: &Scene, id: &str, name: &str) -> Result<T, String> {
    serde_json::from_value(
        scene
            .entities
            .get(id)
            .and_then(|entity| entity.components.get(name))
            .ok_or("Behavior target component missing")?
            .clone(),
    )
    .map_err(|error| error.to_string())
}
fn parameter(
    view: &registry::BehaviorSceneView<'_, '_>,
    id: &str,
    name: &str,
    boolean: bool,
) -> Result<(), String> {
    let source = view.component::<AnimationParameters>(id, crate::ANIMATION_PARAMETERS)?;
    match (source.values.get(name), boolean) {
        (Some(AnimationParameter::Bool(_)), true)
        | (Some(AnimationParameter::Number(_)), false) => Ok(()),
        _ => Err("Animation parameter must exist with the declared type".into()),
    }
}
fn set_parameter(
    world: &mut engine_core::EngineWorld,
    id: &str,
    name: &str,
    value: AnimationParameter,
) -> Result<(), String> {
    let mut candidate = world
        .get::<AnimationParameters>(id)
        .ok_or("Animation parameters missing")?
        .clone();
    match (candidate.values.get(name), &value) {
        (Some(AnimationParameter::Bool(_)), AnimationParameter::Bool(_))
        | (Some(AnimationParameter::Number(_)), AnimationParameter::Number(_)) => {}
        _ => return Err("Animation parameter must exist and retain its type".into()),
    }
    candidate.values.insert(name.into(), value);
    crate::animation_machine::validate_parameters(&candidate)?;
    world.insert(id, candidate)
}
pub(super) fn registry() -> BehaviorRegistry {
    let mut registry = BehaviorRegistry::default();
    register_sequence_commands(&mut registry);
    register_particle_commands(&mut registry);
    register_trail_commands(&mut registry);
    register_gpu_commands(&mut registry);
    register_audio_commands(&mut registry);
    register_animation_commands(&mut registry);
    crate::register_animation_behaviors(&mut registry)
        .expect("Builtin animation behavior descriptors must be valid");
    register_signal_commands(&mut registry);
    register_scalar_conditions(&mut registry);
    register_sequence_conditions(&mut registry);
    register_ui_capabilities(&mut registry);
    register_parameter_commands(&mut registry);
    regions::register_controls(&mut registry);
    crate::perception::register_behaviors(&mut registry).expect("builtin perception contracts");
    registry
}

fn register_sequence_commands(registry: &mut BehaviorRegistry) {
    for (name, play) in [("sequence.play", true), ("sequence.pause", false)] {
        registry
            .register_command(
                descriptor(
                    name,
                    "Control an existing sequence through its public transport; retain exclusive property ownership.",
                    Some(crate::SEQUENCE),
                    &[],
                    &[crate::SEQUENCE_STATE],
                ),
                |_: &Empty| Ok(()),
                |_, _, _: &Empty| Ok(()),
                move |world, id, _: &Empty, _| {
                    if play {
                        crate::play_sequence(world, id)
                    } else {
                        crate::pause_sequence(world, id)
                    }
                },
            )
            .unwrap();
    }
    registry
        .register_command(
            descriptor(
                "sequence.section",
                "Start a named sequence section.",
                Some(crate::SEQUENCE),
                &[("name", Text)],
                &[crate::SEQUENCE_STATE],
            ),
            |args: &Name| {
                if validation::name(&args.name) {
                    Ok(())
                } else {
                    Err("Invalid sequence section name".into())
                }
            },
            |scene, id, args| {
                if component::<Sequence>(scene, id, crate::SEQUENCE)?
                    .sections
                    .contains_key(&args.name)
                {
                    Ok(())
                } else {
                    Err("Unknown sequence section".into())
                }
            },
            |world, id, args, _| crate::play_sequence_section(world, id, Some(&args.name)),
        )
        .unwrap();
}

fn register_particle_commands(registry: &mut BehaviorRegistry) {
    registry
        .register_command(
            descriptor(
                "particles.burst",
                "Request an emitter-frame burst through the bounded particle queue.",
                Some(crate::PARTICLE_EMITTER),
                &[("count", Integer)],
                &[crate::PARTICLE_STATE],
            ),
            |args: &Burst| {
                if (1..=8192).contains(&args.count) {
                    Ok(())
                } else {
                    Err("Particle count must be 1..8192".into())
                }
            },
            |_, _, _| Ok(()),
            |world, id, args, _| crate::emit_particles(world, id, args.count, None),
        )
        .unwrap();
    for (name, play) in [("particles.play", true), ("particles.pause", false)] {
        registry
            .register_command(
                descriptor(
                    name,
                    "Control the existing particle transport.",
                    Some(crate::PARTICLE_EMITTER),
                    &[],
                    &[crate::PARTICLE_STATE],
                ),
                |_: &Empty| Ok(()),
                |_, _, _: &Empty| Ok(()),
                move |world, id, _: &Empty, _| {
                    if play {
                        crate::play_particles(world, id)
                    } else {
                        crate::pause_particles(world, id)
                    }
                },
            )
            .unwrap();
    }
}

fn validate_gpu_target(scene: &Scene, id: &str) -> Result<(), String> {
    let source: engine_model::gpu_particles::GpuParticleEmitter =
        component(scene, id, engine_model::gpu_particles::GPU_PARTICLE_EMITTER)?;
    source.validate()?;
    if source.emission.is_none() {
        return Err("GPU capabilities require finite emission".into());
    }
    Ok(())
}
fn register_gpu_commands(registry: &mut BehaviorRegistry) {
    use crate::gpu_particles::{GpuParticleControl, control_gpu_particles};
    use engine_model::gpu_particles::{GPU_PARTICLE_EMITTER, GPU_PARTICLE_STATE};
    registry
        .register_command(
            descriptor(
                "gpu_particles.burst",
                "Queue a finite burst; the GPU consumer samples its final pose after movement.",
                Some(GPU_PARTICLE_EMITTER),
                &[("count", Integer)],
                &[GPU_PARTICLE_STATE],
            ),
            |args: &Burst| GpuParticleControl::Burst { count: args.count }.validate(),
            |scene, id, _: &Burst| validate_gpu_target(scene, id),
            |world, id, args, _| {
                control_gpu_particles(world, id, GpuParticleControl::Burst { count: args.count })
            },
        )
        .expect("Builtin GPU burst descriptor");
    for control in [
        GpuParticleControl::Drain,
        GpuParticleControl::Stop,
        GpuParticleControl::Restart,
    ] {
        registry.register_command(
            descriptor(&format!("gpu_particles.{}",control.name()), "Control finite GPU intent. Drain clears pending requests and lets live batches expire; stop clears both; restart repins and reapplies autoplay. No immediate births or callbacks.", Some(GPU_PARTICLE_EMITTER), &[], &[GPU_PARTICLE_STATE]),
            |_: &Empty| Ok(()),
            |scene,id,_: &Empty| validate_gpu_target(scene,id),
            move |world,id,_: &Empty,_| control_gpu_particles(world,id,control),
        ).expect("Builtin GPU control descriptor");
    }
    registry.register_condition(
        descriptor("gpu_particles.finished", "Read completed prior-tick finite state: no live/pending particles or future automatic births.", Some(GPU_PARTICLE_EMITTER), &[], &[]),
        |_: &Empty| Ok(()),
        |scene,id,_: &Empty| validate_gpu_target(scene,id),
        |world,id,_: &Empty,_| crate::gpu_particles::gpu_particles_finished(world,id),
    ).expect("Builtin GPU finished descriptor");
}

fn register_trail_commands(registry: &mut BehaviorRegistry) {
    // Controls delegate to the typed transport. They never sample history or
    // write transforms; the ordered trail consumer owns those fixed-tick reads.
    for (name, control) in [
        (
            "trails.play",
            crate::play_trail as fn(&mut engine_core::EngineWorld, &str) -> Result<(), String>,
        ),
        ("trails.pause", crate::pause_trail),
        ("trails.stop", crate::stop_trail),
        ("trails.restart", crate::restart_trail),
        ("trails.break", crate::break_trail),
    ] {
        registry.register_command(
            descriptor(
                name,
                "Control bounded trail history through its typed transport. Play resumes with a break; pause freezes; stop drains; restart clears and binds current source; break disconnects the next sample.",
                Some(crate::TRAIL_EMITTER),
                &[],
                &[crate::TRAIL_STATE],
            ),
            |_: &Empty| Ok(()),
            |_, _, _: &Empty| Ok(()),
            move |world, id, _: &Empty, _| control(world, id),
        ).expect("Builtin trail behavior descriptors must be valid");
    }
}

fn register_audio_commands(registry: &mut BehaviorRegistry) {
    registry
        .register_builtin_command_with_view(
            descriptor(
                "audio.play",
                "Request a nonspatial mixer cue. Admission/cooldown/steal decisions stay in the audio mixer receipt.",
                Some(crate::AUDIO_MIXER),
                &[("cue", Text), ("gain", Number)],
                &[crate::AUDIO_MIXER_STATE],
            ),
            |args: &Sound| {
                if validation::name(&args.cue)
                    && args.gain.is_finite()
                    && (0.0..=4.0).contains(&args.gain)
                {
                    Ok(())
                } else {
                    Err("Audio requires a cue and gain 0..4".into())
                }
            },
            |view, id, args| {
                let mixer = view.component::<AudioMixer>(id, crate::AUDIO_MIXER)?;
                let cue = mixer.cues.get(&args.cue).ok_or("Unknown audio cue")?;
                if cue.spatial.is_some() {
                    return Err("audio.play requires a nonspatial cue".into());
                }
                Ok(())
            },
            |world, id, args, _| {
                crate::play_cue(
                    world,
                    id,
                    &args.cue,
                    AudioPlayOptions { gain: args.gain, position: None },
                )
                .map(|_| ())
            },
        )
        .unwrap();
}

fn register_animation_commands(registry: &mut BehaviorRegistry) {
    registry
        .register_builtin_command_with_view(
            descriptor(
                "animation.number",
                "Set an existing numeric animation parameter before animation decisions.",
                Some(crate::ANIMATION_PARAMETERS),
                &[("name", Text), ("value", Number)],
                &[crate::ANIMATION_PARAMETERS],
            ),
            |args: &NumberParameter| {
                if validation::name(&args.name)
                    && args.value.is_finite()
                    && args.value.abs() <= 1e12
                {
                    Ok(())
                } else {
                    Err("Invalid animation parameter".into())
                }
            },
            |view, id, args| parameter(view, id, &args.name, false),
            |world, id, args, _| {
                set_parameter(
                    world,
                    id,
                    &args.name,
                    AnimationParameter::Number(args.value),
                )
            },
        )
        .unwrap();
    registry
        .register_builtin_command_with_view(
            descriptor(
                "animation.bool",
                "Set an existing boolean animation parameter before animation decisions.",
                Some(crate::ANIMATION_PARAMETERS),
                &[("name", Text), ("value", Bool)],
                &[crate::ANIMATION_PARAMETERS],
            ),
            |args: &BoolParameter| {
                if validation::name(&args.name) {
                    Ok(())
                } else {
                    Err("Invalid animation parameter".into())
                }
            },
            |view, id, args| parameter(view, id, &args.name, true),
            |world, id, args, _| {
                set_parameter(world, id, &args.name, AnimationParameter::Bool(args.value))
            },
        )
        .unwrap();
}

fn register_signal_commands(registry: &mut BehaviorRegistry) {
    registry
        .register_command(
            descriptor(
                "signal.broadcast",
                "Broadcast a named signal from the target entity to all behaviors on the next tick.",
                None,
                &[("name", Text)],
                &[BEHAVIOR_SIGNALS],
            ),
            |args: &Name| {
                if validation::name(&args.name) {
                    Ok(())
                } else {
                    Err("Invalid behavior signal name".into())
                }
            },
            |_, _, _| Ok(()),
            |world, id, args, _| emit_behavior_signal(world, id, None, &args.name).map(|_| ()),
        )
        .unwrap();
}

fn register_scalar_conditions(registry: &mut BehaviorRegistry) {
    registry
        .register_condition(
            descriptor(
                "bool.true",
                "Require a true scalar value or parameter.",
                None,
                &[("value", Bool)],
                &[],
            ),
            |_: &BoolValue| Ok(()),
            |_, _, _| Ok(()),
            |_, _, args, _| Ok(args.value),
        )
        .unwrap();
    registry
        .register_condition(
            descriptor(
                "number.greater",
                "Compare two explicit finite numeric values.",
                None,
                &[("left", Number), ("right", Number)],
                &[],
            ),
            |_: &Numbers| Ok(()),
            |_, _, _| Ok(()),
            |_, _, args, _| Ok(args.left > args.right),
        )
        .unwrap();
    registry
        .register_condition(
            descriptor(
                "integer.greater",
                "Compare two bounded integer values.",
                None,
                &[("left", Integer), ("right", Integer)],
                &[],
            ),
            |_: &Integers| Ok(()),
            |_, _, _| Ok(()),
            |_, _, args, _| Ok(args.left > args.right),
        )
        .unwrap();
    registry
        .register_condition(
            descriptor(
                "text.equals",
                "Compare exact case-sensitive bounded text values.",
                None,
                &[("left", Text), ("right", Text)],
                &[],
            ),
            |_: &Texts| Ok(()),
            |_, _, _| Ok(()),
            |_, _, args, _| Ok(args.left == args.right),
        )
        .unwrap();
}

fn register_sequence_conditions(registry: &mut BehaviorRegistry) {
    registry
        .register_condition(
            descriptor(
                "sequence.playing",
                "Observe sequence transport after the previous completed producer tick.",
                Some(crate::SEQUENCE),
                &[("value", Bool)],
                &[],
            ),
            |_: &BoolValue| Ok(()),
            |_, _, _| Ok(()),
            |world, id, args, _| {
                Ok(world
                    .get::<SequenceState>(id)
                    .ok_or("Sequence state missing")?
                    .playing
                    == args.value)
            },
        )
        .unwrap();
}

fn register_ui_capabilities(registry: &mut BehaviorRegistry) {
    registry
        .register_condition(
            descriptor(
                "ui.toggle_equals",
                "Read the authoritative toggle value after widget input admission.",
                Some(crate::UI_WIDGET),
                &[("value", Bool)],
                &[],
            ),
            |_: &BoolValue| Ok(()),
            |scene, id, _| {
                let widget: crate::UiWidget = component(scene, id, crate::UI_WIDGET)?;
                if matches!(widget.initial_value(), crate::UiValue::Toggle(_)) {
                    Ok(())
                } else {
                    Err("UI condition requires a toggle".into())
                }
            },
            |world, id, args, _| match &world
                .get::<crate::UiWidgetState>(id)
                .ok_or("UI widget state missing")?
                .value
            {
                crate::UiValue::Toggle(value) => Ok(*value == args.value),
                _ => Err("UI condition requires a toggle".into()),
            },
        )
        .unwrap();
    registry
        .register_condition(
            descriptor(
                "ui.number_greater",
                "Read the authoritative numeric widget value after input admission.",
                Some(crate::UI_WIDGET),
                &[("value", Number)],
                &[],
            ),
            |_: &NumberValue| Ok(()),
            |scene, id, _| {
                let widget: crate::UiWidget = component(scene, id, crate::UI_WIDGET)?;
                if matches!(widget.initial_value(), crate::UiValue::Number(_)) {
                    Ok(())
                } else {
                    Err("UI condition requires a numeric widget".into())
                }
            },
            |world, id, args, _| match &world
                .get::<crate::UiWidgetState>(id)
                .ok_or("UI widget state missing")?
                .value
            {
                crate::UiValue::Number(value) => Ok(*value > args.value),
                _ => Err("UI condition requires a numeric widget".into()),
            },
        )
        .unwrap();
    registry
        .register_condition(
            descriptor(
                "ui.text_equals",
                "Read exact text or single selection after widget input admission.",
                Some(crate::UI_WIDGET),
                &[("value", Text)],
                &[],
            ),
            |_: &TextValue| Ok(()),
            |scene, id, _| {
                let widget: crate::UiWidget = component(scene, id, crate::UI_WIDGET)?;
                if matches!(
                    widget.initial_value(),
                    crate::UiValue::Text(_) | crate::UiValue::Selection(_)
                ) {
                    Ok(())
                } else {
                    Err("UI condition requires text or a single selection".into())
                }
            },
            |world, id, args, _| match &world
                .get::<crate::UiWidgetState>(id)
                .ok_or("UI widget state missing")?
                .value
            {
                crate::UiValue::Text(value) | crate::UiValue::Selection(value) => {
                    Ok(*value == args.value)
                }
                _ => Err("UI condition requires text or selection".into()),
            },
        )
        .unwrap();
    registry
        .register_command(
            descriptor(
                "ui.set_locale",
                "Select an existing locale after validating every dependent localized label.",
                Some(crate::UI_LOCALE),
                &[("name", Text)],
                &[crate::UI_LOCALE_STATE],
            ),
            |args: &Name| {
                if validation::name(&args.name) {
                    Ok(())
                } else {
                    Err("Invalid locale name".into())
                }
            },
            |scene, id, args| {
                let locale: crate::UiLocale = component(scene, id, crate::UI_LOCALE)?;
                if locale.dictionaries.contains_key(&args.name) {
                    Ok(())
                } else {
                    Err("Unknown locale".into())
                }
            },
            |world, id, args, _| {
                let revision = world
                    .get::<crate::UiLocaleState>(id)
                    .ok_or("Locale state missing")?
                    .revision;
                crate::set_ui_locale(world, id, revision, &args.name)
            },
        )
        .unwrap();
}

fn register_parameter_commands(registry: &mut BehaviorRegistry) {
    registry
        .register_command(
            descriptor(
                "behavior.set_bool",
                "Set an existing typed behavior parameter through complete source validation.",
                Some(BEHAVIOR),
                &[("name", Text), ("value", Bool)],
                &[BEHAVIOR_STATE],
            ),
            |args: &BoolParameter| {
                if !validation::name(&args.name) {
                    return Err("Invalid behavior parameter name".into());
                }
                BehaviorValue::Bool(args.value).validate()
            },
            |scene, id, args| validate_behavior_parameter(scene, id, &args.name, Bool),
            |world, id, args, _| {
                set_behavior_parameter(world, id, &args.name, BehaviorValue::Bool(args.value))
            },
        )
        .unwrap();
    registry
        .register_command(
            descriptor(
                "behavior.set_integer",
                "Set an existing typed behavior parameter through complete source validation.",
                Some(BEHAVIOR),
                &[("name", Text), ("value", Integer)],
                &[BEHAVIOR_STATE],
            ),
            |args: &IntegerParameter| {
                if !validation::name(&args.name) {
                    return Err("Invalid behavior parameter name".into());
                }
                BehaviorValue::Integer(args.value).validate()
            },
            |scene, id, args| validate_behavior_parameter(scene, id, &args.name, Integer),
            |world, id, args, _| {
                set_behavior_parameter(world, id, &args.name, BehaviorValue::Integer(args.value))
            },
        )
        .unwrap();
    registry
        .register_command(
            descriptor(
                "behavior.set_number",
                "Set an existing typed behavior parameter through complete source validation.",
                Some(BEHAVIOR),
                &[("name", Text), ("value", Number)],
                &[BEHAVIOR_STATE],
            ),
            |args: &NumberParameter| {
                if !validation::name(&args.name) {
                    return Err("Invalid behavior parameter name".into());
                }
                BehaviorValue::Number(args.value).validate()
            },
            |scene, id, args| validate_behavior_parameter(scene, id, &args.name, Number),
            |world, id, args, _| {
                set_behavior_parameter(world, id, &args.name, BehaviorValue::Number(args.value))
            },
        )
        .unwrap();
    registry
        .register_command(
            descriptor(
                "behavior.set_text",
                "Set an existing typed behavior parameter through complete source validation.",
                Some(BEHAVIOR),
                &[("name", Text), ("value", Text)],
                &[BEHAVIOR_STATE],
            ),
            |args: &TextParameter| {
                if !validation::name(&args.name) {
                    return Err("Invalid behavior parameter name".into());
                }
                BehaviorValue::Text(args.value.clone()).validate()
            },
            |scene, id, args| validate_behavior_parameter(scene, id, &args.name, Text),
            |world, id, args, _| {
                set_behavior_parameter(
                    world,
                    id,
                    &args.name,
                    BehaviorValue::Text(args.value.clone()),
                )
            },
        )
        .unwrap();
}

fn validate_behavior_parameter(
    scene: &Scene,
    id: &str,
    name: &str,
    expected: BehaviorValueType,
) -> Result<(), String> {
    let behavior: Behavior = component(scene, id, BEHAVIOR)?;
    if behavior
        .parameters
        .get(name)
        .is_some_and(|value| value.value_type() == expected)
    {
        Ok(())
    } else {
        Err("Behavior parameter must exist with the declared type".into())
    }
}
