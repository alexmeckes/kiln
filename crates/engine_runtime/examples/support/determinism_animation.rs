use super::*;
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_PARAMETERS, AnimationBlendState, JOINT, RIG, TWO_BONE_IK,
    TwoBoneIkState,
};

const RIG_ID: &str = "dc020000-0000-4000-8000-000000000020";
const ROOT: &str = "dc020000-0000-4000-8000-000000000021";
const MID: &str = "dc020000-0000-4000-8000-000000000022";
const TIP: &str = "dc020000-0000-4000-8000-000000000023";
const POLE: &str = "dc020000-0000-4000-8000-000000000024";

fn clip(peak: [f32; 3]) -> Value {
    json!({"duration_ticks":16, "looped":true, "tracks":[{
        "joint":"root", "property":"translation", "keys":[
            {"tick":0,"value":[0,0,0]}, {"tick":8,"value":peak}, {"tick":16,"value":[0,0,0]}
        ]
    }]})
}

pub fn add(scene: &mut Scene) {
    scene.entities.insert(
        RIG_ID.into(),
        entity(
            "Rig",
            [
                (TRANSFORM, json!(Transform::default())),
                (
                    RIG,
                    json!({"clips":{"idle":clip([0.,0.25,0.]),"run":clip([0.,0.,0.5])}}),
                ),
                (ANIMATION_PARAMETERS, json!({"values":{"speed":0.625}})),
                (
                    ANIMATION_BLEND_GRAPH,
                    json!({"root":"move", "autoplay":true, "nodes":{
                        "idle":{"kind":"clip","clip":"idle"},
                        "run":{"kind":"clip","clip":"run"},
                        "move":{"kind":"blend_1d","parameter":"speed","samples":[
                            {"position":0.0,"node":"idle"},{"position":1.0,"node":"run"}
                        ]}
                    }}),
                ),
            ],
        ),
    );
    for (id, parent, name, y) in [
        (ROOT, RIG_ID, "root", 0.),
        (MID, ROOT, "mid", 1.),
        (TIP, MID, "tip", 1.),
    ] {
        let rest = pose([0., y, 0.], [1.; 3]);
        let mut joint = entity(
            name,
            [
                (JOINT, json!({"rig":RIG_ID,"name":name,"rest":rest})),
                (TRANSFORM, rest),
            ],
        );
        joint.parent = Some(parent.into());
        scene.entities.insert(id.into(), joint);
    }
    scene.entities.insert(
        POLE.into(),
        entity(
            "IK pole",
            [
                (TRANSFORM, pose([0., 1., 1.], [1.; 3])),
                (
                    TWO_BONE_IK,
                    json!({
                        "rig":RIG_ID,"root_joint":ROOT,"middle_joint":MID,"tip_joint":TIP,
                        "target":gameplay::DRIVER,"pole":POLE,"weight":0.8,"enabled":true
                    }),
                ),
            ],
        ),
    );
}

pub fn verify(engine: &Engine) -> Result<(), String> {
    let world = engine.world();
    let blend = world
        .get::<AnimationBlendState>(RIG_ID)
        .ok_or("missing blend")?;
    let weights = blend.weights.get("move").ok_or("missing blend weights")?;
    let root = world.get::<Transform>(ROOT).ok_or("missing root")?;
    // Each clip animates a different axis. IK changes rotations only.
    if weights.get("run") != Some(&0.625)
        || weights.get("idle") != Some(&0.375)
        || root.translation[1] <= 0.
        || root.translation[2] <= 0.
    {
        return Err(format!(
            "missing blended contributions: {weights:?}, {root:?}"
        ));
    }
    let ik = world.get::<TwoBoneIkState>(POLE).ok_or("missing IK")?;
    let mid = world.get::<Transform>(MID).ok_or("missing middle joint")?;
    if ik.singular
        || ik.clamped
        || ik.tip_in_rig[0] <= 0.
        || mid.rotation == Transform::default().rotation
    {
        return Err(format!(
            "chain did not bend toward the scripted target: {ik:?}"
        ));
    }
    Ok(())
}
