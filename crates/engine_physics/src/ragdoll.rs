//! Explicit full-rig authority handoff. Colliders are independent top-level
//! bodies; animation joints never acquire nested rigid-body authority.
use super::*;
use engine_features::{JOINT, Joint, RIG, Rig, RigState, pause_rig, restart_rig};
use engine_model::{Diagnostic, Scene};
use glam::{Mat4, Quat, Vec3};
pub const RAGDOLL: &str = "engine.ragdoll@1";
pub const RAGDOLL_STATE: &str = "engine.ragdoll_state@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollBone {
    pub joint: String,
    pub body: String,
    #[serde(default)]
    pub offset: JointFrame,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Ragdoll {
    pub bones: Vec<RagdollBone>,
    pub constraints: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RagdollMode {
    Animated,
    Physical,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RagdollRequest {
    Physical,
    RecoverAutomatic,
    Recover { clip: String, fade_ticks: u32 },
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollState {
    pub source: Ragdoll,
    pub mode: RagdollMode,
    pub pending: Option<RagdollRequest>,
    pub tick: u64,
    pub pose: BTreeMap<String, Transform>,
}
fn validate(r: &Ragdoll) -> Result<(), String> {
    if r.bones.is_empty() || r.bones.len() > 32 || r.constraints.len() > 64 {
        return Err("Ragdoll requires1..32 bones and at most64 constraints".into());
    }
    let mut joints = BTreeSet::new();
    let mut bodies = BTreeSet::new();
    for b in &r.bones {
        if b.joint.len() != 36
            || b.body.len() != 36
            || b.joint == b.body
            || !joints.insert(&b.joint)
            || !bodies.insert(&b.body)
            || b.offset
                .translation
                .iter()
                .any(|v| !finite_range(*v, -100., 100.))
            || !convex::unit_rotation(b.offset.rotation)
        {
            return Err("Ragdoll needs unique joint/body bindings and bounded unit offsets".into());
        }
    }
    if r.constraints.iter().collect::<BTreeSet<_>>().len() != r.constraints.len() {
        return Err("Duplicate ragdoll constraint".into());
    }
    Ok(())
}
fn validate_state(s: &RagdollState) -> Result<(), String> {
    validate(&s.source)?;
    if s.tick > engine_core::MAX_TICK
        || s.pose.len() != s.source.bones.len()
        || s.source
            .bones
            .iter()
            .any(|b| !s.pose.contains_key(&b.joint))
    {
        return Err("Invalid ragdoll receipt membership or clock".into());
    }
    for p in s.pose.values() {
        if p.translation
            .iter()
            .any(|x| !finite_range(*x, -100000., 100000.))
            || !convex::unit_rotation(p.rotation)
            || p.scale != [1.; 3]
        {
            return Err("Ragdoll poses require unit scale and bounded rigid transforms".into());
        }
    }
    if let Some(RagdollRequest::Recover { clip, fade_ticks }) = &s.pending
        && (clip.is_empty() || clip.len() > 96 || *fade_ticks > 3600)
    {
        return Err("Invalid ragdoll recovery".into());
    }
    Ok(())
}
fn blocked_rig_component(name: &str) -> bool {
    matches!(
        name,
        "engine.animation_blend_graph@1"
            | "engine.animation_controller@1"
            | "engine.two_bone_ik@1"
            | "engine.full_body_ik@1"
            | "engine.root_motion@1"
    )
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = vec![];
    let mut owned = BTreeSet::new();
    let mut count = 0;
    for (id, e) in &scene.entities {
        let Some(v) = e.components.get(RAGDOLL) else {
            continue;
        };
        count += 1;
        let result: Result<(), String> = (|| {
            let r: Ragdoll = serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
            validate(&r)?;
            let rig: Rig = serde_json::from_value(
                e.components
                    .get(RIG)
                    .ok_or("Ragdoll owner needs Rig")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            if e.components.keys().any(|k| blocked_rig_component(k))
                || rig
                    .clips
                    .values()
                    .flat_map(|c| &c.tracks)
                    .any(|t| t.property == engine_features::AnimationProperty::Scale)
            {
                return Err("Ragdoll currently requires standalone rig playback without scale tracks, graph, root motion or IK ownership".into());
            }
            let mut ancestor = Some(id.as_str());
            let mut seen = BTreeSet::new();
            while let Some(a) = ancestor {
                if !seen.insert(a) {
                    return Err("Cyclic ragdoll hierarchy".into());
                }
                let ent = scene.entities.get(a).ok_or("Missing ragdoll ancestor")?;
                if ent.components.contains_key(RIGID_BODY) {
                    return Err("Ragdoll rig cannot descend from physical authority".into());
                }
                ancestor = ent.parent.as_deref();
            }
            for modifier in scene.entities.values() {
                for component in [
                    engine_features::TWO_BONE_IK,
                    engine_features::FULL_BODY_IK,
                    engine_features::JOINT_CONSTRAINT,
                ] {
                    if modifier
                        .components
                        .get(component)
                        .is_some_and(|value| value["rig"].as_str() == Some(id))
                    {
                        return Err(
                            "Ragdoll cannot share rig authority with an external pose modifier"
                                .into(),
                        );
                    }
                }
            }
            let actual: BTreeSet<_> = scene
                .entities
                .iter()
                .filter_map(|(j, e)| {
                    e.components
                        .get(JOINT)
                        .and_then(|v| <Joint as serde::Deserialize>::deserialize(v).ok())
                        .filter(|j| j.rig == *id)
                        .map(|_| j)
                })
                .collect();
            if actual != r.bones.iter().map(|b| &b.joint).collect() {
                return Err("Ragdoll must bind every rig joint exactly once".into());
            }
            let bodies: BTreeSet<_> = r.bones.iter().map(|b| &b.body).collect();
            for b in &r.bones {
                if !owned.insert(b.body.clone()) {
                    return Err("Ragdoll bodies cannot be shared".into());
                }
                let body = scene.entities.get(&b.body).ok_or("Missing ragdoll body")?;
                let rb: RigidBody = serde_json::from_value(
                    body.components
                        .get(RIGID_BODY)
                        .ok_or("Missing rigid body")?
                        .clone(),
                )
                .map_err(|e| e.to_string())?;
                let c: Collider = serde_json::from_value(
                    body.components
                        .get(COLLIDER)
                        .ok_or("Missing ragdoll collider")?
                        .clone(),
                )
                .map_err(|e| e.to_string())?;
                if body.parent.is_some()
                    || c.sensor
                    || !matches!(rb.kind.as_str(), "dynamic" | "kinematic")
                    || body.components.contains_key(VEHICLE)
                    || body.components.contains_key(CHARACTER_CONTROLLER)
                    || body.components.contains_key(CHARACTER_PLATFORM)
                {
                    return Err("Ragdoll bodies must be independent top-level solid dynamic/kinematic bodies".into());
                }
                let parent = scene.entities[&b.joint].parent.as_ref();
                if parent != Some(id) && !r.bones.iter().any(|bone| Some(&bone.joint) == parent) {
                    return Err("Ragdoll joints require direct mapped-joint or rig parents".into());
                }
                let jt = geometry::scene_pose(scene, &b.joint).ok_or("Missing joint transform")?;
                if jt.scale.iter().any(|s| (*s - 1.).abs() > 1e-5) {
                    return Err("Ragdoll joint composed scale must be one".into());
                }
                let joint: Joint =
                    serde_json::from_value(scene.entities[&b.joint].components[JOINT].clone())
                        .map_err(|e| e.to_string())?;
                if joint.rest.scale != [1.; 3] {
                    return Err("Ragdoll rest scales must be one".into());
                }
            }
            let mut edges = vec![];
            for (jid, entity) in &scene.entities {
                if let Some(v) = entity.components.get(PHYSICS_JOINT) {
                    let j: PhysicsJoint =
                        serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
                    let touches = bodies.contains(&j.body_a) || bodies.contains(&j.body_b);
                    if touches
                        && (!bodies.contains(&j.body_a)
                            || !bodies.contains(&j.body_b)
                            || !r.constraints.contains(jid))
                    {
                        return Err(
                            "Ragdoll constraints must form a closed explicitly owned group".into(),
                        );
                    }
                    if r.constraints.contains(jid) {
                        if !touches || j.break_threshold.is_some() {
                            return Err(
                                "Ragdoll constraints must join owned bodies and cannot break"
                                    .into(),
                            );
                        }
                        edges.push((j.body_a, j.body_b));
                    }
                }
            }
            if edges.len() != r.constraints.len() {
                return Err("Missing ragdoll constraint".into());
            }
            let mut connected = BTreeSet::from([r.bones[0].body.clone()]);
            loop {
                let old = connected.len();
                for (a, b) in &edges {
                    if connected.contains(a) || connected.contains(b) {
                        connected.insert(a.clone());
                        connected.insert(b.clone());
                    }
                }
                if old == connected.len() {
                    break;
                }
            }
            if connected.len() != bodies.len() {
                return Err("Ragdoll body graph must be connected".into());
            }
            Ok(())
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "ragdoll",
                format!("/entities/{id}"),
                message,
            ));
        }
    }
    if count > 16 {
        errors.push(Diagnostic::new(
            "ragdoll_capacity",
            "/entities",
            "At most16 ragdolls",
        ));
    }
    errors
}
/// Authoring contracts without running animation or physical systems.
pub struct PhysicsRagdollTypesPlugin;
impl Plugin for PhysicsRagdollTypesPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        b.register_component::<Ragdoll>(RAGDOLL,json!({"requires":[RIG],"entity_references":["/bones/*/joint","/bones/*/body","/constraints/*"],"description":"Full standalone rig mapped to independent solid bodies. Unit-scale joint frames; explicit connected, closed unbreakable constraints. Starts animated. No graph, IK, root-motion or physical rig ancestors. At most16 rigs/32 bones each.","fields":{"bones":"1..32 {joint:UUID,body:UUID,offset:JointFrame}; body pose = joint rigid world pose * offset","constraints":"0..64 physics joint UUIDs"}}),validate)?;
        b.register_component::<RagdollState>(RAGDOLL_STATE,json!({"scope":"runtime","requires":[RAGDOLL],"entity_references":["/source/bones/*/joint","/source/bones/*/body","/source/constraints/*"],"description":"Source-bound mode, pending handoff, completed local joint poses and tick. Pose keys are live joint UUIDs.","fields":{"source":RAGDOLL,"mode":"animated|physical","pending":"Physical, RecoverAutomatic or Recover{clip,fade_ticks0..3600}","tick":"absolute tick","pose":"joint UUID to Transform"}}),validate_state)?;
        b.register_component_clock_fields::<RagdollState>(
            RAGDOLL_STATE,
            engine_core::ClockFields::new(&["/tick"]),
        )?;
        b.model_registry_mut()
            .register_scene_validator("engine.ragdoll.scene@1", validate_scene)?;
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "engine.ragdoll.scene@1",
                &[],
                &[(
                    &[RAGDOLL],
                    &[
                        RAGDOLL,
                        RIG,
                        JOINT,
                        engine_features::TWO_BONE_IK,
                        engine_features::FULL_BODY_IK,
                        engine_features::JOINT_CONSTRAINT,
                        RIGID_BODY,
                        COLLIDER,
                        "engine.transform3d@1",
                        PHYSICS_JOINT,
                    ],
                )],
                Some(&[RAGDOLL]),
            )?;
        b.model_registry_mut()
            .declare_builtin_scene_validator_watch(
                "engine.ragdoll.scene@1",
                &[
                    RAGDOLL,
                    RIG,
                    JOINT,
                    engine_features::TWO_BONE_IK,
                    engine_features::FULL_BODY_IK,
                    engine_features::JOINT_CONSTRAINT,
                    RIGID_BODY,
                    COLLIDER,
                    "engine.transform3d@1",
                    PHYSICS_JOINT,
                ],
                &[],
                true,
                true,
            )?;
        ragdoll_balance::register(b)?;
        ragdoll_recovery::register(b)?;
        Ok(())
    }
}
/// Install after FeaturesPlugin and PhysicsPlugin. The explicit adapter owns
/// ordering and validates its restricted animation/physics contract.
pub struct PhysicsRagdollPlugin;
impl Plugin for PhysicsRagdollPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        for name in ["features.rig", "physics.step"] {
            if !b.catalog()["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == name))
            {
                return Err(
                    "Install FeaturesPlugin and PhysicsPlugin before PhysicsRagdollPlugin".into(),
                );
            }
        }
        PhysicsRagdollTypesPlugin.build(b)?;
        b.add_startup_system(
            SystemDescriptor::new("physics.ragdoll.initialize")
                .before("features.initialize")
                .before("physics.initialize")
                .reads(RAGDOLL)
                .writes(RAGDOLL_STATE)
                .writes(RIGID_BODY)
                .writes(PHYSICS_JOINT)
                .writes("engine.transform3d@1"),
            initialize,
        )?;
        b.add_system(
            SystemDescriptor::new("physics.ragdoll.controls")
                .after("features.behavior")
                .before("features.rig")
                .reads(RAGDOLL)
                .writes(RAGDOLL_STATE)
                .writes(engine_features::RIG_STATE)
                .writes("engine.transform3d@1"),
            controls,
        )?;
        b.add_system(
            SystemDescriptor::new("physics.ragdoll.drive")
                .after("features.rig")
                .before("physics.step")
                .reads(RAGDOLL)
                .writes(RIGID_BODY)
                .writes(PHYSICS_JOINT)
                .writes("engine.transform3d@1"),
            drive,
        )?;
        b.add_system(
            SystemDescriptor::new("physics.ragdoll.complete")
                .after("physics.step")
                .before("features.transform_constraints")
                .before("features.trails")
                .before("features.particles")
                .before("features.follow_camera")
                .reads(RAGDOLL)
                .writes(RAGDOLL_STATE)
                .writes("engine.transform3d@1"),
            complete,
        )?;
        b.add_reconcile_system(
            SystemDescriptor::new("physics.ragdoll.reconcile")
                .before("features.reconcile")
                .before("physics.reconcile")
                .reads(RAGDOLL)
                .writes(RAGDOLL_STATE)
                .writes(RIGID_BODY)
                .writes(PHYSICS_JOINT)
                .writes("engine.transform3d@1"),
            initialize,
        )?;
        b.add_restore_validator(validate_restored);
        b.add_restore_validator(ragdoll_balance::validate_restored);
        b.add_restore_validator(ragdoll_recovery::validate_restored);
        Ok(())
    }
}
fn source(w: &EngineWorld, id: &str) -> Result<Ragdoll, String> {
    let r = w.get::<Ragdoll>(id).ok_or("Missing ragdoll")?.clone();
    validate(&r)?;
    if let Some(s) = w.get::<RagdollState>(id)
        && s.source != r
    {
        return Err("Ragdoll source changed; rebuild the closed rig explicitly".into());
    }
    Ok(r)
}
/// Queue a single explicit handoff; controls before physics.ragdoll.controls.
/// Pending requests are checkpointed; a second unconsumed request is rejected.
pub fn request_ragdoll(
    w: &mut EngineWorld,
    id: &str,
    request: RagdollRequest,
) -> Result<(), String> {
    source(w, id)?;
    if request == RagdollRequest::RecoverAutomatic {
        ragdoll_recovery::validate_request(w, id)?;
    }
    if let RagdollRequest::Recover { clip, fade_ticks } = &request
        && (*fade_ticks > 3600
            || !w
                .get::<Rig>(id)
                .ok_or("Missing rig")?
                .clips
                .contains_key(clip))
    {
        return Err("Recovery requires an existing clip and fade0..3600 ticks".into());
    }
    let s = w
        .get_mut::<RagdollState>(id)
        .ok_or("Ragdoll not initialized")?;
    if s.pending.is_some() {
        return Err("Ragdoll already has a pending handoff".into());
    }
    s.pending = Some(request);
    Ok(())
}
fn poses(w: &EngineWorld, r: &Ragdoll) -> Result<BTreeMap<String, Transform>, String> {
    r.bones
        .iter()
        .map(|b| {
            Ok((
                b.joint.clone(),
                w.get::<Transform>(&b.joint)
                    .ok_or("Missing joint pose")?
                    .clone(),
            ))
        })
        .collect()
}
fn validate_world_ragdolls(w: &EngineWorld) -> Result<(), String> {
    let mut owned = BTreeSet::new();
    let mut count = 0_usize;
    for (id, r) in w.iter::<Ragdoll>() {
        count += 1;
        validate(r)?;
        let rig = w.get::<Rig>(id).ok_or("Ragdoll owner needs Rig")?;
        if w.get::<engine_features::AnimationBlendGraph>(id).is_some()
            || w.get::<engine_features::AnimationController>(id).is_some()
            || w.get::<engine_features::AnimationMachine>(id).is_some()
            || w.get::<engine_features::TwoBoneIk>(id).is_some()
            || w.get::<engine_features::FullBodyIk>(id).is_some()
            || w.get::<engine_features::RootMotion>(id).is_some()
            || rig
                .clips
                .values()
                .flat_map(|c| &c.tracks)
                .any(|t| t.property == engine_features::AnimationProperty::Scale)
        {
            return Err("Ragdoll currently requires standalone rig playback without scale tracks, graph, root motion or IK ownership".into());
        }
        let mut ancestor = Some(id);
        let mut seen = BTreeSet::new();
        while let Some(a) = ancestor {
            if !seen.insert(a) {
                return Err("Cyclic ragdoll hierarchy".into());
            }
            if !w.contains(a) {
                return Err("Missing ragdoll ancestor".into());
            }
            if w.get::<RigidBody>(a).is_some() {
                return Err("Ragdoll rig cannot descend from physical authority".into());
            }
            ancestor = w.parent(a);
        }
        if w.iter::<engine_features::TwoBoneIk>()
            .any(|(_, v)| v.rig == id)
            || w.iter::<engine_features::FullBodyIk>()
                .any(|(_, v)| v.rig == id)
            || w.iter::<engine_features::JointConstraint>()
                .any(|(_, v)| v.rig == id)
        {
            return Err("Ragdoll cannot share rig authority with an external pose modifier".into());
        }
        let actual: BTreeSet<&str> = w
            .iter::<Joint>()
            .filter_map(|(j, joint)| (joint.rig == id).then_some(j))
            .collect();
        let bound: BTreeSet<&str> = r.bones.iter().map(|b| b.joint.as_str()).collect();
        if actual != bound {
            return Err("Ragdoll must bind every rig joint exactly once".into());
        }
        let bodies: BTreeSet<&str> = r.bones.iter().map(|b| b.body.as_str()).collect();
        for b in &r.bones {
            if !owned.insert(b.body.as_str()) {
                return Err("Ragdoll bodies cannot be shared".into());
            }
            if !w.contains(&b.body) {
                return Err("Missing ragdoll body".into());
            }
            let rb = w.get::<RigidBody>(&b.body).ok_or("Missing rigid body")?;
            let c = w
                .get::<Collider>(&b.body)
                .ok_or("Missing ragdoll collider")?;
            if w.parent(&b.body).is_some()
                || c.sensor
                || !matches!(rb.kind.as_str(), "dynamic" | "kinematic")
                || w.get::<crate::Vehicle>(&b.body).is_some()
                || w.get::<crate::CharacterController>(&b.body).is_some()
                || w.get::<crate::CharacterPlatform>(&b.body).is_some()
            {
                return Err(
                    "Ragdoll bodies must be independent top-level solid dynamic/kinematic bodies"
                        .into(),
                );
            }
            let parent = w.parent(&b.joint);
            if parent != Some(id)
                && !r
                    .bones
                    .iter()
                    .any(|bone| Some(bone.joint.as_str()) == parent)
            {
                return Err("Ragdoll joints require direct mapped-joint or rig parents".into());
            }
            let jt = w
                .world_transform(&b.joint)
                .map_err(|_| "Missing joint transform".to_owned())?;
            if jt.scale.iter().any(|s| (*s - 1.).abs() > 1e-5) {
                return Err("Ragdoll joint composed scale must be one".into());
            }
            let joint = w.get::<Joint>(&b.joint).ok_or("Missing ragdoll joint")?;
            if joint.rest.scale != [1.; 3] {
                return Err("Ragdoll rest scales must be one".into());
            }
        }
        let mut edges = vec![];
        for (jid, j) in w.iter::<PhysicsJoint>() {
            let touches = bodies.contains(j.body_a.as_str()) || bodies.contains(j.body_b.as_str());
            let listed = r.constraints.iter().any(|c| c == jid);
            if touches
                && (!bodies.contains(j.body_a.as_str())
                    || !bodies.contains(j.body_b.as_str())
                    || !listed)
            {
                return Err("Ragdoll constraints must form a closed explicitly owned group".into());
            }
            if listed {
                if !touches || j.break_threshold.is_some() {
                    return Err(
                        "Ragdoll constraints must join owned bodies and cannot break".into(),
                    );
                }
                edges.push((j.body_a.as_str(), j.body_b.as_str()));
            }
        }
        if edges.len() != r.constraints.len() {
            return Err("Missing ragdoll constraint".into());
        }
        let mut connected = BTreeSet::from([r.bones[0].body.as_str()]);
        loop {
            let old = connected.len();
            for &(a, b) in &edges {
                if connected.contains(a) || connected.contains(b) {
                    connected.insert(a);
                    connected.insert(b);
                }
            }
            if connected.len() == old {
                break;
            }
        }
        if connected.len() != bodies.len() {
            return Err("Ragdoll body graph must be connected".into());
        }
    }
    if count > 16 {
        return Err("At most16 ragdolls".into());
    }
    Ok(())
}

fn initialize(w: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<Ragdoll>() {
        ragdoll_balance::initialize(w)?;
        ragdoll_recovery::initialize(w)?;
        return Ok(());
    }
    if w.iter::<Ragdoll>().next().is_some() {
        validate_world_ragdolls(w)?;
    }
    ragdoll_balance::initialize(w)?;
    ragdoll_recovery::initialize(w)?;
    let mut admitted = Vec::new();
    for id in w.query::<Ragdoll>() {
        let r = source(w, &id)?;
        if w.get::<RagdollState>(&id).is_none() {
            // Only this standalone, modifier-free rig needs a pose before physics.
            // Waiting for all features would cycle through grounding initialization.
            engine_features::initialize_rig(w, &id)?;
            admitted.push(id.clone());
            w.insert(
                &id,
                RagdollState {
                    pose: poses(w, &r)?,
                    source: r,
                    mode: RagdollMode::Animated,
                    pending: None,
                    tick: ctx.tick,
                },
            )?;
        }
    }
    // Surviving rigs retain their exact solver velocity and captured history.
    // A zero-time scene edit admits only new groups; it is not another drive tick.
    if !admitted.is_empty() {
        drive_ids(w, &admitted)?;
        complete_ids(w, ctx.tick, &admitted)?;
    }
    Ok(())
}
fn controls(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<Ragdoll>() {
        return Ok(());
    }
    for id in w.query::<Ragdoll>() {
        source(w, &id)?;
        let request = w
            .get_mut::<RagdollState>(&id)
            .ok_or("Missing ragdoll state")?
            .pending
            .take();
        match request {
            Some(RagdollRequest::Physical) => {
                pause_rig(w, &id)?;
                w.get_mut::<RagdollState>(&id).unwrap().mode = RagdollMode::Physical;
            }
            Some(RagdollRequest::RecoverAutomatic) => {
                let (clip, fade_ticks) = ragdoll_recovery::select(w, &id)?;
                restart_rig(w, &id, &clip, fade_ticks)?;
                w.get_mut::<RagdollState>(&id).unwrap().mode = RagdollMode::Animated;
            }
            Some(RagdollRequest::Recover { clip, fade_ticks }) => {
                restart_rig(w, &id, &clip, fade_ticks)?;
                w.get_mut::<RagdollState>(&id).unwrap().mode = RagdollMode::Animated;
            }
            None => {}
        }
        if w.get::<RagdollState>(&id).unwrap().mode == RagdollMode::Physical {
            pause_rig(w, &id)?;
        }
    }
    Ok(())
}
fn frame(t: &Transform) -> Mat4 {
    Mat4::from_rotation_translation(
        Quat::from_array(t.rotation),
        Vec3::from_array(t.translation),
    )
}
fn offset(b: &RagdollBone) -> Mat4 {
    Mat4::from_rotation_translation(
        Quat::from_array(b.offset.rotation),
        Vec3::from_array(b.offset.translation),
    )
}
fn rigid(m: Mat4) -> Result<Transform, String> {
    let (s, q, t) = m.to_scale_rotation_translation();
    if !m.is_finite() || (s - Vec3::ONE).abs().max_element() > 1e-4 {
        return Err("Ragdoll requires unit rigid joint frames".into());
    }
    Ok(Transform {
        translation: t.to_array(),
        rotation: q.normalize().to_array(),
        scale: [1.; 3],
    })
}
fn drive(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<Ragdoll>() {
        return Ok(());
    }
    let ids = w.query::<Ragdoll>();
    if ids.is_empty() {
        return Ok(());
    }
    drive_ids(w, &ids)
}
fn drive_ids(w: &mut EngineWorld, ids: &[String]) -> Result<(), String> {
    for id in ids {
        let r = source(w, id)?;
        let physical = w
            .get::<RagdollState>(id)
            .ok_or("Missing ragdoll state")?
            .mode
            == RagdollMode::Physical;
        let target_kind = if physical { "dynamic" } else { "kinematic" };
        for bone in &r.bones {
            let is_dynamic = w
                .get::<RigidBody>(&bone.body)
                .ok_or("Missing ragdoll body")?
                .kind
                == "dynamic";
            if !physical || !is_dynamic {
                let matrix = w.world_matrix(&bone.joint)?;
                let mut pose = rigid(matrix * offset(bone))?;
                pose.scale = w
                    .get::<Transform>(&bone.body)
                    .ok_or("Missing body transform")?
                    .scale;
                w.insert(&bone.body, pose)?;
            }
            let body = w.get_mut::<RigidBody>(&bone.body).unwrap();
            if body.kind != target_kind {
                body.kind.clear();
                body.kind.push_str(target_kind);
            }
            if !physical {
                body.velocity = [0.; 3];
            }
        }
        for constraint in &r.constraints {
            w.get_mut::<PhysicsJoint>(constraint)
                .ok_or("Missing ragdoll constraint")?
                .enabled = physical;
        }
    }
    Ok(())
}
fn projected(w: &EngineWorld, r: &Ragdoll) -> Result<BTreeMap<String, Transform>, String> {
    // Compute every desired world pose first, then derive locals using the new
    // parent pose. This avoids UUID/order-dependent chained joint updates.
    let mut world_poses = std::collections::HashMap::with_capacity(r.bones.len());
    for bone in &r.bones {
        let body = w.get::<Transform>(&bone.body).ok_or("Missing body pose")?;
        world_poses.insert(bone.joint.as_str(), frame(body) * offset(bone).inverse());
    }
    let mut result = BTreeMap::new();
    for bone in &r.bones {
        let parent = if let Some(p) = w.parent(&bone.joint) {
            if let Some(m) = world_poses.get(p) {
                *m
            } else {
                w.world_matrix(p)?
            }
        } else {
            Mat4::IDENTITY
        };
        result.insert(
            bone.joint.clone(),
            rigid(parent.inverse() * world_poses[bone.joint.as_str()])?,
        );
    }
    Ok(result)
}
fn complete(w: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<Ragdoll>() {
        return Ok(());
    }
    let ids = w.query::<Ragdoll>();
    if ids.is_empty() {
        return Ok(());
    }
    complete_ids(w, ctx.tick + 1, &ids)
}
fn complete_ids(w: &mut EngineWorld, tick: u64, ids: &[String]) -> Result<(), String> {
    for id in ids {
        let r = source(w, id)?;
        if w.get::<RagdollState>(id).unwrap().mode == RagdollMode::Physical {
            for (joint, pose) in projected(w, &r)? {
                w.insert(&joint, pose)?;
            }
        }
        let pose = poses(w, &r)?;
        let s = w.get_mut::<RagdollState>(id).unwrap();
        s.pose = pose;
        s.tick = tick;
    }
    Ok(())
}
fn validate_restored(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<Ragdoll>() && !w.has_component_type::<RagdollState>() {
        return Ok(());
    }
    if w.iter::<Ragdoll>().next().is_some() {
        validate_world_ragdolls(w)?;
    }
    for (id, _) in w.iter::<Ragdoll>() {
        let r = source(w, id)?;
        let s = w.get::<RagdollState>(id).ok_or("Missing ragdoll state")?;
        validate_state(s)?;
        if s.tick != w.tick() || s.pose != poses(w, &r)? {
            return Err("Ragdoll pose/clock disagrees with receipt".into());
        }
        let physical = s.mode == RagdollMode::Physical;
        if physical && w.get::<RigState>(id).ok_or("Missing rig playback")?.playing {
            return Err("Physical ragdoll cannot play animation".into());
        }
        for b in &r.bones {
            if w.get::<RigidBody>(&b.body)
                .ok_or("Missing ragdoll body")?
                .kind
                != if physical { "dynamic" } else { "kinematic" }
            {
                return Err("Ragdoll body authority mismatch".into());
            }
        }
        for c in &r.constraints {
            if w.get::<PhysicsJoint>(c)
                .ok_or("Missing ragdoll constraint")?
                .enabled
                != physical
            {
                return Err("Ragdoll constraint authority mismatch".into());
            }
        }
        if !physical {
            for bone in &r.bones {
                let target = rigid(w.world_matrix(&bone.joint)? * offset(bone))?;
                let mut body = w
                    .get::<Transform>(&bone.body)
                    .ok_or("Missing body pose")?
                    .clone();
                body.scale = [1.; 3];
                if !pose_near(&target, &body) {
                    return Err("Animated ragdoll body disagrees with sampled joint".into());
                }
            }
        }
        if physical {
            for (j, p) in projected(w, &r)? {
                if !pose_near(&p, &s.pose[&j]) {
                    return Err("Ragdoll joint disagrees with solver pose".into());
                }
            }
        }
        if let Some(RagdollRequest::Recover { clip, .. }) = &s.pending
            && !w.get::<Rig>(id).unwrap().clips.contains_key(clip)
        {
            return Err("Unknown pending recovery clip".into());
        }
    }
    Ok(())
}
