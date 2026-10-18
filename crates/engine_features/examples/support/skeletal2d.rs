use engine_core::{
    EngineBuilder, InputState, SPRITE_SKIN2D, Sprite, SpriteVertex2d, SystemDescriptor, Transform,
    deform_sprite_skin, prepare_sprite_skin2d,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const OWNER: &str = "76000000-0000-4000-8000-000000000001";
pub const RIG_ID: &str = "76000000-0000-4000-8000-000000000002";
pub const ROOT: &str = "76000000-0000-4000-8000-000000000003";
pub const TIP: &str = "76000000-0000-4000-8000-000000000004";
pub const CAMERA: &str = "76000000-0000-4000-8000-000000000005";
fn entity(t: Transform) -> EntityDef {
    EntityDef {
        label: "Weighted2D proof".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(t))]),
    }
}
pub fn scene(graph: bool) -> Result<Scene, String> {
    let mut owner = entity(Transform::default());
    owner.components.insert(
        "engine.sprite@1".into(),
        json!(Sprite {
            texture: "a".repeat(64),
            uv_rect: [0., 0., 0.5, 1.],
            ..Default::default()
        }),
    );
    let mut rig = entity(Transform::default());
    rig.components.insert(RIG.into(),json!({"autoplay":if graph{None}else{Some("bend")},"clips":{
        "bend":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"tip","property":"rotation","keys":[{"tick":0,"value":[0.,0.,0.,1.]},{"tick":30,"value":glam::Quat::from_rotation_z(0.9).to_array()},{"tick":60,"value":[0.,0.,0.,1.]}]}]},
        "reverse":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"tip","property":"rotation","keys":[{"tick":0,"value":glam::Quat::from_rotation_z(-0.5).to_array()},{"tick":60,"value":glam::Quat::from_rotation_z(-0.5).to_array()}]}]}
    }}));
    if graph {
        rig.components.insert(
            ANIMATION_PARAMETERS.into(),
            json!(AnimationParameters::default()),
        );
        rig.components.insert(
            ANIMATION_BLEND_GRAPH.into(),
            json!({"root":"bend","autoplay":true,"nodes":{"bend":{"kind":"clip","clip":"bend"}}}),
        );
    }
    let mut camera = entity(Transform {
        translation: [0.7, 0.4, 0.],
        ..Default::default()
    });
    camera.components.insert(
        "engine.camera2d@1".into(),
        json!({"height":3.,"minimum_width":4.}),
    );
    let mut s = Scene {
        schema_version: 1,
        id: "76000000-0000-4000-8000-000000000000".into(),
        label: "Weighted planar mesh fixture".into(),
        entities: BTreeMap::from([
            (OWNER.into(), owner),
            (RIG_ID.into(), rig),
            (CAMERA.into(), camera),
        ]),
    };
    for (id, parent, name, x) in [(ROOT, RIG_ID, "root", 0.), (TIP, ROOT, "tip", 1.)] {
        let t = Transform {
            translation: [x, 0., 0.],
            ..Default::default()
        };
        let mut e = entity(t.clone());
        e.parent = Some(parent.into());
        e.components.insert(
            JOINT.into(),
            json!(Joint {
                rig: RIG_ID.into(),
                name: name.into(),
                rest: t
            }),
        );
        s.entities.insert(id.into(), e);
    }
    let mut vertices = Vec::new();
    for x in [0., 1., 2.] {
        for y in [-0.3, 0.3] {
            vertices.push(SpriteVertex2d {
                position: [x, y],
                uv: [x / 2., if y > 0. { 0. } else { 1. }],
                joints: [0, 1, 0, 0],
                weights: [1. - x / 2., x / 2., 0., 0.],
            });
        }
    }
    let skin = prepare_sprite_skin2d(
        &s,
        OWNER,
        vec![ROOT.into(), TIP.into()],
        vertices,
        vec![[0, 2, 1], [1, 2, 3], [2, 4, 3], [3, 4, 5]],
    )?;
    s.entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .insert(SPRITE_SKIN2D.into(), json!(skin));
    Ok(s)
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    for a in ["pause", "resume", "fade"] {
        b.register_action(a, "Skeletal2D fixture control", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("skeletal.controls")
            .before("features.rig")
            .before("features.animation_blend"),
        |w, c| {
            let graph = w.get::<AnimationBlendGraph>(RIG_ID).is_some();
            if c.input.action("pause") > 0. {
                if graph {
                    pause_blend_graph(w, RIG_ID)?;
                } else {
                    pause_rig(w, RIG_ID)?;
                }
            }
            if c.input.action("resume") > 0. {
                if graph {
                    resume_blend_graph(w, RIG_ID)?;
                } else {
                    resume_rig(w, RIG_ID)?;
                }
            }
            if c.input.action("fade") > 0. && !graph {
                play_rig(w, RIG_ID, "reverse", 12)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn conformance() -> Result<Value, String> {
    let mut cases = Vec::new();
    for graph in [false, true] {
        let source = scene(graph)?;
        let mut e = builder()?.build(source.clone(), 51)?;
        let before = e.snapshot()?;
        e.advance(17, InputState::default())?;
        let saved = e.checkpoint()?;
        let mut r = builder()?.restore_checkpoint(
            source.clone(),
            serde_json::from_str(&serde_json::to_string(&saved).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )?;
        let mut frames = Vec::new();
        let mut vertices = Vec::new();
        for tick in 0..45 {
            let action = match tick {
                2 => Some("pause"),
                7 => Some("resume"),
                20 => Some("fade"),
                _ => None,
            };
            let input = InputState {
                actions: action
                    .map(|a| BTreeMap::from([(a.into(), 1.)]))
                    .unwrap_or_default(),
                messages: vec![],
            };
            e.step(input.clone())?;
            r.step(input)?;
            if e.checkpoint()? != r.checkpoint()? {
                return Err("Skeletal2D save continuation diverged".into());
            }
            let entities = e.presentation();
            let owner = entities.iter().find(|e| e.id == OWNER).unwrap();
            vertices.push(deform_sprite_skin(
                owner.sprite_skin.as_ref().unwrap(),
                glam::Mat4::from_cols_array_2d(&owner.world_matrix.unwrap()),
            )?);
            frames.push(e.snapshot()?);
        }
        if vertices[0] == vertices[44] || vertices[2] != vertices[6] {
            return Err("Skeletal fixture did not animate or preserve paused deformation".into());
        }
        if e.world().get::<engine_core::SpriteSkin2d>(OWNER).unwrap()
            != &serde_json::from_value::<engine_core::SpriteSkin2d>(
                source.entities[OWNER].components[SPRITE_SKIN2D].clone(),
            )
            .unwrap()
        {
            return Err("Sampling changed authored mesh".into());
        }
        cases.push(json!({"graph":graph,"initial":before,"frames":frames,"vertices":vertices,"checkpoint":e.checkpoint()?}));
    }
    Ok(json!({"scene":scene(false)?,"cases":cases}))
}
