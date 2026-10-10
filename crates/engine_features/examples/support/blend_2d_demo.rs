//! A five-way locomotion fan; leaf translation also provides root-motion intent.
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
pub const ROOT: &str = "7a000000-0000-4000-8000-000000000001";
pub const HIP: &str = "7a000000-0000-4000-8000-000000000002";
pub const POSITIONS: [[f32; 2]; 5] = [[0., 0.], [1., 0.], [0., 1.], [-1., 0.], [0., -1.]];
pub fn input(values: &[(&str, f32)]) -> InputState {
    InputState {
        actions: values
            .iter()
            .map(|(name, value)| {
                (
                    name.to_string(),
                    if matches!(*name, "x" | "y") {
                        *value * 0.5
                    } else {
                        *value
                    },
                )
            })
            .collect(),
        messages: Vec::new(),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for name in ["x", "y", "pause", "resume", "sample", "seek", "restart"] {
        builder.register_action(name, "2D blend fixture control", -1., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("blend_2d.controls").before("features.animation_blend"),
        |world, context| {
            let parameters = world.get_mut::<AnimationParameters>(ROOT).unwrap();
            for name in ["x", "y"] {
                parameters.values.insert(
                    name.into(),
                    AnimationParameter::Number(context.input.action(name) as f64 * 2.),
                );
            }
            if context.input.action("pause") > 0. {
                pause_blend_graph(world, ROOT)?;
            }
            if context.input.action("resume") > 0. {
                resume_blend_graph(world, ROOT)?;
            }
            if context.input.action("sample") > 0. {
                sample_blend_graph(world, ROOT)?;
            }
            if context.input.action("seek") > 0. {
                seek_blend_graph(world, ROOT, 7)?;
            }
            if context.input.action("restart") > 0. {
                restart_blend_clip(world, ROOT, "pose_1")?;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
pub fn scene(root_motion: bool) -> Scene {
    let mut clips = BTreeMap::new();
    let mut nodes = BTreeMap::new();
    let mut samples = Vec::new();
    for (index, position) in POSITIONS.iter().enumerate() {
        let name = format!("pose_{index}");
        let rotation =
            glam::Quat::from_rotation_y(position[0] * 0.4 + position[1] * 0.2).to_array();
        clips.insert(name.clone(), json!({
            "duration_ticks":8,"looped":true,"tracks":[
                {"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,1,0]},{"tick":8,"value":[position[0]*8.,1.,position[1]*8.]}]},
                {"joint":"hip","property":"rotation","keys":[{"tick":0,"value":rotation}]},
                {"joint":"hip","property":"scale","keys":[{"tick":0,"value":[1.+index as f32*0.1,1.,1.]}]}
            ],"markers":[{"tick":2,"name":"not_emitted_by_graph"}]
        }));
        nodes.insert(name.clone(), BlendNode::Clip { clip: name.clone() });
        samples.push(BlendSample2d {
            position: *position,
            node: name,
        });
    }
    nodes.insert(
        "move".into(),
        BlendNode::Blend2d {
            parameters: ["x".into(), "y".into()],
            samples,
            triangles: vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]],
        },
    );
    let rest = Transform {
        translation: [0., 1., 0.],
        ..Default::default()
    };
    let mut components = BTreeMap::from([
        ("engine.transform3d@1".into(), json!(Transform::default())),
        (RIG.into(), json!({"clips":clips})),
        (ANIMATION_PARAMETERS.into(), json!({"values":{"x":0,"y":0}})),
        (
            ANIMATION_BLEND_GRAPH.into(),
            json!(AnimationBlendGraph {
                root: "move".into(),
                nodes,
                autoplay: true
            }),
        ),
    ]);
    if root_motion {
        components.insert(
            ROOT_MOTION.into(),
            json!({"source_joint":HIP,"axes":[true,false,true]}),
        );
    }
    Scene {
        schema_version: 1,
        id: "7a000000-0000-4000-8000-000000000000".into(),
        label: "Authored 2D locomotion fan".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "2D rig".into(),
                    parent: None,
                    components,
                },
            ),
            (
                HIP.into(),
                EntityDef {
                    label: "hip".into(),
                    parent: Some(ROOT.into()),
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(rest)),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: ROOT.into(),
                                name: "hip".into(),
                                rest
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    }
}
