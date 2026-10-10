use engine_core::{
    EngineBuilder, EngineWorld, InputState, Sprite, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;

pub const ACTOR: &str = "99000000-0000-4000-8000-000000000001";
pub const ANCHOR: &str = "99000000-0000-4000-8000-000000000002";
pub fn source() -> SpriteAnimation {
    SpriteAnimation {
        frames: BTreeMap::from([
            (
                "idle".into(),
                SpriteAnimationFrame {
                    uv_rect: [0., 0., 0.25, 0.5],
                    pivot: [0.25, 0.],
                    size: None,
                    flip_x: false,
                    flip_y: false,
                },
            ),
            (
                "stride".into(),
                SpriteAnimationFrame {
                    uv_rect: [0.25, 0., 0.75, 0.5],
                    pivot: [0.75, 0.25],
                    size: Some([3., 2.]),
                    flip_x: true,
                    flip_y: false,
                },
            ),
        ]),
        clips: BTreeMap::from([
            (
                "walk".into(),
                SpriteAnimationClip {
                    frames: vec![
                        SpriteAnimationStep {
                            frame: "idle".into(),
                            duration_ticks: 2,
                            marker: Some("left".into()),
                        },
                        SpriteAnimationStep {
                            frame: "stride".into(),
                            duration_ticks: 3,
                            marker: Some("right".into()),
                        },
                    ],
                    looped: true,
                },
            ),
            (
                "attack".into(),
                SpriteAnimationClip {
                    frames: vec![
                        SpriteAnimationStep {
                            frame: "stride".into(),
                            duration_ticks: 1,
                            marker: Some("hit".into()),
                        },
                        SpriteAnimationStep {
                            frame: "idle".into(),
                            duration_ticks: 2,
                            marker: None,
                        },
                    ],
                    looped: false,
                },
            ),
        ]),
        initial_clip: "walk".into(),
        autoplay: true,
    }
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "99000000-0000-4000-8000-000000000000".into(),
        label: "Sprite fixture".into(),
        entities: BTreeMap::from([
            (
                ANCHOR.into(),
                EntityDef {
                    label: "Anchor".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation: [2., 3., 0.],
                            ..Default::default()
                        })
                        .unwrap(),
                    )]),
                },
            ),
            (
                ACTOR.into(),
                EntityDef {
                    label: "Animated actor".into(),
                    parent: Some(ANCHOR.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            "engine.sprite@1".into(),
                            serde_json::to_value(Sprite {
                                texture: "a".repeat(64),
                                size: [2., 2.],
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                        (
                            SPRITE_ANIMATION.into(),
                            serde_json::to_value(source()).unwrap(),
                        ),
                    ]),
                },
            ),
        ]),
    }
}
pub fn input(action: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(action.into(), 1.)]),
        messages: Vec::new(),
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("pause") > 0. {
        sprite_pause(world, ACTOR)?;
    }
    if context.input.action("play") > 0. {
        sprite_play(world, ACTOR)?;
    }
    if context.input.action("restart") > 0. {
        sprite_restart(world, ACTOR)?;
    }
    if context.input.action("attack") > 0. {
        sprite_set_clip(world, ACTOR, "attack", false)?;
    }
    if context.input.action("walk") > 0. {
        sprite_set_clip(world, ACTOR, "walk", false)?;
    }
    if context.input.action("seek") > 0. {
        sprite_seek(world, ACTOR, 2)?;
    }
    if context.input.action("flip") > 0. {
        sprite_set_flips(world, ACTOR, true, true)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for name in ["pause", "play", "restart", "attack", "walk", "seek", "flip"] {
        builder.register_action(name, "Sprite fixture control", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("sprite_fixture.controls").before("features.sprite_animation"),
        controls,
    )?;
    Ok(builder)
}
