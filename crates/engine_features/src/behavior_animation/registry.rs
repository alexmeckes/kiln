use super::*;
use crate::{
    AnimationBlendGraph, AnimationBlendState, AnimationController, AnimationControllerState,
    AnimationMachine, AnimationParameter, AnimationParameters, BehaviorCapabilityDescriptor,
    BehaviorRegistry, BehaviorValueType, Rig, RigState, SpriteAnimation, SpriteAnimationState,
};
use engine_core::EngineWorld;
use engine_model::Scene;
use serde::{Deserialize, de::DeserializeOwned};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clip {
    clip: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpriteClip {
    clip: String,
    restart: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RigClip {
    clip: String,
    restart: bool,
    fade_ticks: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    clip: String,
    marker: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextParameter {
    name: String,
    value: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControllerState {
    state: String,
}

fn descriptor(
    name: &str,
    description: &str,
    component: &str,
    arguments: &[(&str, BehaviorValueType)],
    writes: &[&str],
) -> BehaviorCapabilityDescriptor {
    BehaviorCapabilityDescriptor {
        name: name.into(),
        version: 1,
        description: description.into(),
        arguments: arguments
            .iter()
            .map(|(name, kind)| ((*name).into(), *kind))
            .collect(),
        required_component: Some(component.into()),
        reads: match component {
            crate::SPRITE_ANIMATION => vec![
                component,
                crate::SPRITE_ANIMATION_STATE,
                ANIMATION_OBSERVATIONS,
            ],
            crate::RIG => vec![
                component,
                crate::RIG_STATE,
                crate::ANIMATION_BLEND_GRAPH,
                crate::ANIMATION_MACHINE,
                crate::ANIMATION_CONTROLLER,
                crate::ANIMATION_BLEND_STATE,
                crate::ANIMATION_CONTROLLER_STATE,
                ANIMATION_OBSERVATIONS,
            ],
            crate::ANIMATION_CONTROLLER => vec![component, crate::ANIMATION_CONTROLLER_STATE],
            _ => vec![component],
        }
        .into_iter()
        .map(str::to_owned)
        .collect(),
        writes: writes.iter().map(|name| (*name).into()).collect(),
    }
}
fn component<T: DeserializeOwned>(scene: &Scene, id: &str, key: &str) -> Result<T, String> {
    serde_json::from_value(
        scene
            .entities
            .get(id)
            .and_then(|entity| entity.components.get(key))
            .ok_or("Animation behavior target component missing")?
            .clone(),
    )
    .map_err(|error| error.to_string())
}
fn name(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 96 || value.chars().any(char::is_control) {
        Err("Animation names require 1..96 printable bytes".into())
    } else {
        Ok(())
    }
}
fn sprite_clip(scene: &Scene, id: &str, clip: &str) -> Result<(), String> {
    if component::<SpriteAnimation>(scene, id, crate::SPRITE_ANIMATION)?
        .clips
        .contains_key(clip)
    {
        Ok(())
    } else {
        Err(format!("Unknown sprite animation clip {clip}"))
    }
}
fn rig_clip(scene: &Scene, id: &str, clip: &str) -> Result<(), String> {
    if component::<Rig>(scene, id, crate::RIG)?
        .clips
        .contains_key(clip)
    {
        Ok(())
    } else {
        Err(format!("Unknown rig animation clip {clip}"))
    }
}
fn plain_rig_scene(scene: &Scene, id: &str) -> Result<(), String> {
    let components = &scene.entities[id].components;
    if [
        crate::ANIMATION_BLEND_GRAPH,
        crate::ANIMATION_CONTROLLER,
        crate::ANIMATION_MACHINE,
    ]
    .iter()
    .any(|key| components.contains_key(*key))
    {
        Err("Direct behavior rig playback conflicts with animation graph/controller/machine authority; set animation parameters instead".into())
    } else {
        Ok(())
    }
}
fn plain_rig(world: &EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<AnimationBlendGraph>(id).is_some()
        || world.get::<AnimationController>(id).is_some()
        || world.get::<AnimationMachine>(id).is_some()
    {
        Err("Direct behavior rig playback conflicts with animation graph/controller/machine authority".into())
    } else {
        Ok(())
    }
}
fn rig_event_source_scene(scene: &Scene, id: &str, clip: &str) -> Result<(), String> {
    rig_clip(scene, id, clip)?;
    if scene.entities[id]
        .components
        .contains_key(crate::ANIMATION_BLEND_GRAPH)
    {
        return Err("Standalone blend graphs have no authoritative event source".into());
    }
    if scene.entities[id]
        .components
        .contains_key(crate::ANIMATION_CONTROLLER)
    {
        let controller: AnimationController = component(scene, id, crate::ANIMATION_CONTROLLER)?;
        if !controller_event_clips(&controller).contains(clip) {
            return Err("Clip is not an explicit animation controller event source".into());
        }
    }
    Ok(())
}
pub(super) fn controller_emits_clip(controller: &AnimationController, clip_name: &str) -> bool {
    use crate::{AnimationEventPolicy, BlendNode};
    for state in controller.states.values() {
        let Some(graph) = controller.graphs.get(&state.graph) else {
            continue;
        };
        let leaf_matches = |leaf: &str| {
            matches!(
                graph.nodes.get(leaf),
                Some(BlendNode::Clip { clip }) if clip == clip_name
            )
        };
        match &state.events {
            AnimationEventPolicy::None => {}
            AnimationEventPolicy::Leaf { leaf } => {
                if leaf_matches(leaf) {
                    return true;
                }
            }
            AnimationEventPolicy::Sources { sources, .. } => {
                if sources.iter().any(|source| leaf_matches(&source.leaf)) {
                    return true;
                }
            }
        }
    }
    false
}
pub(super) fn controller_event_clips(
    controller: &AnimationController,
) -> std::collections::BTreeSet<String> {
    use crate::{AnimationEventPolicy, BlendNode};
    let mut clips = std::collections::BTreeSet::new();
    for state in controller.states.values() {
        let Some(graph) = controller.graphs.get(&state.graph) else {
            continue;
        };
        let mut insert_leaf = |leaf: &str| {
            if let Some(BlendNode::Clip { clip }) = graph.nodes.get(leaf) {
                clips.insert(clip.clone());
            }
        };
        match &state.events {
            AnimationEventPolicy::None => {}
            AnimationEventPolicy::Leaf { leaf } => insert_leaf(leaf),
            AnimationEventPolicy::Sources { sources, .. } => {
                for source in sources {
                    insert_leaf(&source.leaf);
                }
            }
        }
    }
    clips
}
fn producer(world: &EngineWorld, id: &str, sprite: bool) -> AnimationProducer {
    if sprite {
        AnimationProducer::Sprite
    } else if world.get::<AnimationController>(id).is_some() {
        AnimationProducer::Controller
    } else {
        AnimationProducer::Rig
    }
}

/// Install alongside the other builtin capabilities. Every write delegates to
/// its subsystem's existing control API, preserving its ownership and sampling.
pub fn register_animation_behaviors(registry: &mut BehaviorRegistry) -> Result<(), String> {
    super::tiles::register(registry)?;
    use BehaviorValueType::{Bool, Integer, Text};
    let sprite_selection = descriptor(
        "sprite.set_clip",
        "Select and play a sprite clip; selecting the current clip preserves progress unless restart is true.",
        crate::SPRITE_ANIMATION,
        &[("clip", Text), ("restart", Bool)],
        &[crate::SPRITE_ANIMATION_STATE, ANIMATION_OBSERVATIONS],
    );
    registry.register_command(
        sprite_selection,
        |args: &SpriteClip| name(&args.clip),
        |scene, id, args| sprite_clip(scene, id, &args.clip),
        |world, id, args, _| crate::sprite_set_clip(world, id, &args.clip, args.restart),
    )?;
    for (capability, description, control) in [
        (
            "sprite.play",
            "Resume the current sprite clip without restarting a finished one-shot.",
            crate::sprite_play as fn(&mut EngineWorld, &str) -> Result<(), String>,
        ),
        (
            "sprite.pause",
            "Pause the current sprite clock.",
            crate::sprite_pause,
        ),
        (
            "sprite.restart",
            "Restart and play the selected sprite clip.",
            crate::sprite_restart,
        ),
    ] {
        registry.register_command(
            descriptor(
                capability,
                description,
                crate::SPRITE_ANIMATION,
                &[],
                &[crate::SPRITE_ANIMATION_STATE, ANIMATION_OBSERVATIONS],
            ),
            |_: &Empty| Ok(()),
            |_, _, _| Ok(()),
            move |world, id, _, _| control(world, id),
        )?;
    }
    let rig_writes = &[
        crate::RIG_STATE,
        crate::TWO_BONE_IK_STATE,
        "engine.transform3d@1",
        ANIMATION_OBSERVATIONS,
    ];
    let selection = descriptor(
        "rig.set_clip",
        "Select a plain rig clip with a bounded crossfade; controller/graph/machine owners require parameter control.",
        crate::RIG,
        &[("clip", Text), ("restart", Bool), ("fade_ticks", Integer)],
        rig_writes,
    );
    registry.register_command(
        selection,
        |args: &RigClip| {
            name(&args.clip)?;
            if args.fade_ticks > 3600 {
                Err("Rig fade exceeds 3600 ticks".into())
            } else {
                Ok(())
            }
        },
        |scene, id, args| {
            plain_rig_scene(scene, id)?;
            rig_clip(scene, id, &args.clip)
        },
        |world, id, args, _| {
            plain_rig(world, id)?;
            if args.restart {
                crate::restart_rig(world, id, &args.clip, args.fade_ticks)
            } else {
                crate::play_rig(world, id, &args.clip, args.fade_ticks)
            }
        },
    )?;
    for (capability, description, control) in [
        (
            "rig.play",
            "Resume the selected plain rig clip; a completed one-shot stays complete.",
            rig_resume as fn(&mut EngineWorld, &str) -> Result<(), String>,
        ),
        (
            "rig.pause",
            "Pause a plain rig's retained clock.",
            crate::pause_rig,
        ),
        (
            "rig.restart",
            "Restart the selected plain rig clip with no crossfade.",
            rig_restart,
        ),
    ] {
        registry.register_command(
            descriptor(capability, description, crate::RIG, &[], rig_writes),
            |_: &Empty| Ok(()),
            |scene, id, _| plain_rig_scene(scene, id),
            move |world, id, _, _| {
                plain_rig(world, id)?;
                control(world, id)
            },
        )?;
    }
    registry.register_command(
        descriptor(
            "animation.text",
            "Set an existing typed text animation parameter for controller or machine decisions.",
            crate::ANIMATION_PARAMETERS,
            &[("name", Text), ("value", Text)],
            &[crate::ANIMATION_PARAMETERS],
        ),
        |args: &TextParameter| {
            name(&args.name)?;
            if crate::animation_machine::valid_parameter(&AnimationParameter::Text(
                args.value.clone(),
            )) {
                Ok(())
            } else {
                Err("Animation text parameter exceeds 128 printable bytes".into())
            }
        },
        |scene, id, args| match component::<AnimationParameters>(
            scene,
            id,
            crate::ANIMATION_PARAMETERS,
        )?
        .values
        .get(&args.name)
        {
            Some(AnimationParameter::Text(_)) => Ok(()),
            _ => Err("Animation text parameter is missing or has a different type".into()),
        },
        |world, id, args, _| {
            let values = &mut world
                .get_mut::<AnimationParameters>(id)
                .ok_or("Animation parameters missing")?
                .values;
            let value = values
                .get_mut(&args.name)
                .ok_or("Animation parameter missing")?;
            if !matches!(value, AnimationParameter::Text(_)) {
                return Err("Animation parameter type mismatch".into());
            }
            *value = AnimationParameter::Text(args.value.clone());
            Ok(())
        },
    )?;
    for sprite in [true, false] {
        register_conditions(registry, sprite)?;
    }
    registry.register_condition(
        descriptor(
            "animation.controller_state",
            "Compare the authoritative selected controller state.",
            crate::ANIMATION_CONTROLLER,
            &[("state", Text)],
            &[],
        ),
        |args: &ControllerState| name(&args.state),
        |scene, id, args| {
            if component::<AnimationController>(scene, id, crate::ANIMATION_CONTROLLER)?
                .states
                .contains_key(&args.state)
            {
                Ok(())
            } else {
                Err("Unknown controller state".into())
            }
        },
        |world, id, args, _| {
            Ok(world
                .get::<AnimationControllerState>(id)
                .is_some_and(|state| state.state == args.state))
        },
    )?;
    Ok(())
}
fn rig_resume(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(state) = world.get::<RigState>(id)
        && let Some(clip) = state
            .clip
            .as_ref()
            .and_then(|clip| world.get::<Rig>(id)?.clips.get(clip))
        && !clip.looped
        && state.position_ticks == clip.duration_ticks
        && state.blend.is_none()
    {
        return Ok(());
    }
    crate::resume_rig(world, id)
}
fn rig_restart(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let clip = world
        .get::<RigState>(id)
        .and_then(|state| state.clip.clone())
        .or_else(|| world.get::<Rig>(id).and_then(|rig| rig.autoplay.clone()))
        .ok_or("Rig restart requires a selected clip")?;
    crate::restart_rig(world, id, &clip, 0)
}
fn register_conditions(registry: &mut BehaviorRegistry, sprite: bool) -> Result<(), String> {
    use BehaviorValueType::Text;
    let prefix = if sprite { "sprite" } else { "rig" };
    let component_name = if sprite {
        crate::SPRITE_ANIMATION
    } else {
        crate::RIG
    };
    for finished in [false, true] {
        let capability = format!("{prefix}.{}", if finished { "finished" } else { "clip" });
        let description = if finished {
            "The named selected nonloop clip reached its endpoint. Controllers consider explicitly admitted event-source leaves using sampled parameters, independently of visual weights."
        } else {
            "The named clip is selected, or is an explicitly admitted controller event-source leaf. Standalone graphs have no unique clip authority."
        };
        registry.register_condition(
            descriptor(
                &capability,
                description,
                component_name,
                &[("clip", Text)],
                &[],
            ),
            |args: &Clip| name(&args.clip),
            move |scene, id, args| {
                if sprite {
                    sprite_clip(scene, id, &args.clip)
                } else {
                    rig_event_source_scene(scene, id, &args.clip)
                }
            },
            move |world, id, args, _| playback_matches(world, id, &args.clip, sprite, finished),
        )?;
    }
    registry.register_condition(
        descriptor(
            &format!("{prefix}.playing"),
            "The authoritative playback clock is advancing.",
            component_name,
            &[],
            &[],
        ),
        |_: &Empty| Ok(()),
        |_, _, _| Ok(()),
        move |world, id, _, _| {
            Ok(if sprite {
                world
                    .get::<SpriteAnimationState>(id)
                    .is_some_and(|state| state.playing)
            } else if let Some(state) = world.get::<AnimationBlendState>(id) {
                state.playing
            } else {
                world.get::<RigState>(id).is_some_and(|state| state.playing)
            })
        },
    )?;
    let marker_descriptor = descriptor(
        &format!("{prefix}.marker"),
        "A named marker occurred in the exact prior completed tick. Multiple observers are independent; occurrences are presence, not counts.",
        component_name,
        &[("clip", Text), ("marker", Text)],
        &[],
    );
    registry.register_condition(
        marker_descriptor,
        |args: &Marker| {
            name(&args.clip)?;
            name(&args.marker)
        },
        move |scene, id, args| {
            if sprite {
                sprite_clip(scene, id, &args.clip)?;
                let source = component::<SpriteAnimation>(scene, id, crate::SPRITE_ANIMATION)?;
                if source.clips[&args.clip]
                    .frames
                    .iter()
                    .any(|step| step.marker.as_deref() == Some(&args.marker))
                {
                    Ok(())
                } else {
                    Err("Unknown sprite clip marker".into())
                }
            } else {
                rig_event_source_scene(scene, id, &args.clip)?;
                let source = component::<Rig>(scene, id, crate::RIG)?;
                if source.clips[&args.clip]
                    .markers
                    .iter()
                    .any(|marker| marker.name == args.marker)
                {
                    Ok(())
                } else {
                    Err("Unknown rig clip marker".into())
                }
            }
        },
        move |world, id, args, context| {
            Ok(animation_occurred(
                world,
                id,
                producer(world, id, sprite),
                &args.clip,
                AnimationOccurrenceKind::Marker,
                Some(&args.marker),
                context.tick,
            ))
        },
    )?;
    for (suffix, kind) in [
        ("looped", AnimationOccurrenceKind::Looped),
        ("finished_event", AnimationOccurrenceKind::Finished),
    ] {
        let event_descriptor = descriptor(
            &format!("{prefix}.{suffix}"),
            "The named clip produced this occurrence in the exact prior completed tick; never consumes shared observations.",
            component_name,
            &[("clip", Text)],
            &[],
        );
        registry.register_condition(
            event_descriptor,
            |args: &Clip| name(&args.clip),
            move |scene, id, args| {
                let looped = if sprite {
                    sprite_clip(scene, id, &args.clip)?;
                    component::<SpriteAnimation>(scene, id, crate::SPRITE_ANIMATION)?.clips
                        [&args.clip]
                        .looped
                } else {
                    rig_event_source_scene(scene, id, &args.clip)?;
                    component::<Rig>(scene, id, crate::RIG)?.clips[&args.clip].looped
                };
                if looped != (kind == AnimationOccurrenceKind::Looped) {
                    Err("Animation occurrence conflicts with clip loop mode".into())
                } else {
                    Ok(())
                }
            },
            move |world, id, args, context| {
                Ok(animation_occurred(
                    world,
                    id,
                    producer(world, id, sprite),
                    &args.clip,
                    kind,
                    None,
                    context.tick,
                ))
            },
        )?;
    }
    Ok(())
}
fn playback_matches(
    world: &EngineWorld,
    id: &str,
    clip: &str,
    sprite: bool,
    finished: bool,
) -> Result<bool, String> {
    if sprite {
        let Some(state) = world.get::<SpriteAnimationState>(id) else {
            return Ok(false);
        };
        let Some(source) = world
            .get::<SpriteAnimation>(id)
            .and_then(|source| source.clips.get(clip))
        else {
            return Ok(false);
        };
        Ok(state.clip == clip
            && (!finished || (!source.looped && state.position_ticks == source.duration_ticks())))
    } else {
        let Some(source) = world
            .get::<Rig>(id)
            .and_then(|source| source.clips.get(clip))
        else {
            return Ok(false);
        };
        if let Some(controller) = world.get::<AnimationController>(id) {
            let Some(state) = world.get::<AnimationControllerState>(id) else {
                return Ok(false);
            };
            let blend = world
                .get::<AnimationBlendState>(id)
                .ok_or("Controller playback clocks missing")?;
            let node = controller
                .states
                .get(&state.state)
                .ok_or("Controller state missing")?;
            Ok(
                crate::animation_controller::event_leaves(node, &state.sampled_parameters)?
                    .into_iter()
                    .any(|leaf| {
                        blend.clips.get(leaf).is_some_and(|clock| {
                            clock.clip == clip
                                && (!finished
                                    || (!source.looped
                                        && clock.position_ticks == source.duration_ticks))
                        })
                    }),
            )
        } else if world.get::<AnimationBlendGraph>(id).is_some() {
            Err("Standalone blend graphs have no unique clip authority".into())
        } else {
            Ok(world.get::<RigState>(id).is_some_and(|state| {
                state.clip.as_deref() == Some(clip)
                    && (!finished
                        || (!source.looped
                            && state.position_ticks == source.duration_ticks
                            && state.blend.is_none()))
            }))
        }
    }
}
