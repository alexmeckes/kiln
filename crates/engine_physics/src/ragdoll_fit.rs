//! Read-only skeletal segment fitting. Single-child bones get capsules; leaves
//! and branches get spheres unless the author supplies an explicit local tail.
use super::*;
use engine_features::{JOINT, Joint, RIG};
use engine_model::{EntityDef, Scene};
use glam::{Mat4, Quat, Vec3};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RagdollFitOptions {
    pub total_mass: f32,
    pub radius_ratio: f32,
    pub minimum_radius: f32,
    pub maximum_radius: f32,
    pub terminal_radius: f32,
    pub tails: BTreeMap<String, [f32; 3]>,
}
impl Default for RagdollFitOptions {
    fn default() -> Self {
        Self {
            total_mass: 70.,
            radius_ratio: 0.15,
            minimum_radius: 0.03,
            maximum_radius: 0.3,
            terminal_radius: 0.08,
            tails: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RagdollFitBody {
    pub joint: String,
    pub body: String,
    pub shape: String,
    pub radius: f32,
    pub segment_length: f32,
    pub mass: f32,
    pub basis: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RagdollFit {
    pub ragdoll: Ragdoll,
    pub entities: BTreeMap<String, EntityDef>,
    pub bodies: Vec<RagdollFitBody>,
}
fn generated_id(rig: &str, joint: &str, kind: &str) -> Result<String, String> {
    let hash = engine_core::canonical_hash(&("ragdoll-fit-v1", rig, joint, kind))?;
    Ok(format!(
        "{}-{}-8{}-a{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32]
    ))
}
fn matrix(t: &Transform) -> Mat4 {
    Mat4::from_rotation_translation(
        Quat::from_array(t.rotation),
        Vec3::from_array(t.translation),
    )
}
fn frame(m: Mat4) -> JointFrame {
    let (_, rotation, translation) = m.to_scale_rotation_translation();
    JointFrame {
        translation: translation.to_array(),
        rotation: rotation.normalize().to_array(),
    }
}
/// Does not load assets, execute a plugin or write source. Apply the whole returned
/// fragment and rig component through the original observed scene/catalog guards.
pub fn prepare_ragdoll_fit(
    scene: &Scene,
    rig: &str,
    options: &RagdollFitOptions,
) -> Result<RagdollFit, String> {
    if !finite_range(options.total_mass, 0.1, 100000.)
        || !finite_range(options.radius_ratio, 0.01, 0.5)
        || !finite_range(options.minimum_radius, 0.005, 2.)
        || !finite_range(options.maximum_radius, options.minimum_radius, 2.)
        || !finite_range(
            options.terminal_radius,
            options.minimum_radius,
            options.maximum_radius,
        )
        || options.tails.len() > 32
        || options
            .tails
            .values()
            .flatten()
            .any(|v| !finite_range(*v, -10., 10.))
    {
        return Err("Invalid ragdoll fit mass/radius/tail bounds".into());
    }
    let owner = scene.entities.get(rig).ok_or("Missing rig owner")?;
    if !owner.components.contains_key(RIG) || owner.components.contains_key(RAGDOLL) {
        return Err("Fit requires an existing standalone rig without a ragdoll".into());
    }
    let mut rest = scene.clone();
    let mut joints = BTreeMap::new();
    for (id, e) in &scene.entities {
        if let Some(value) = e.components.get(JOINT) {
            let joint: Joint = serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
            if joint.rig == rig {
                rest.entities
                    .get_mut(id)
                    .unwrap()
                    .components
                    .insert("engine.transform3d@1".into(), json!(&joint.rest));
                joints.insert(id.clone(), joint);
            }
        }
    }
    if joints.is_empty()
        || joints.len() > 32
        || options.tails.keys().any(|id| !joints.contains_key(id))
    {
        return Err("Fit requires1..32 joints and tails naming only those joints".into());
    }
    let roots = joints
        .keys()
        .filter(|id| scene.entities[*id].parent.as_deref() == Some(rig))
        .count();
    if roots != 1
        || joints.keys().any(|id| {
            scene.entities[id]
                .parent
                .as_deref()
                .is_none_or(|parent| parent != rig && !joints.contains_key(parent))
        })
    {
        return Err("Fit requires one connected direct joint tree under the rig".into());
    }
    let mut entities = BTreeMap::new();
    let mut bones = Vec::new();
    let mut reports = Vec::new();
    let mut poses = BTreeMap::new();
    let mut volumes = Vec::new();
    for id in joints.keys() {
        let pose = geometry::scene_pose(&rest, id).ok_or("Invalid rest hierarchy")?;
        if pose.scale.iter().any(|v| (*v - 1.).abs() > 0.00001) {
            return Err("Ragdoll fitting requires unit composed rest scale".into());
        }
        let children: Vec<_> = joints
            .keys()
            .filter(|child| scene.entities[*child].parent.as_deref() == Some(id))
            .collect();
        let (tail, basis) = if let Some(tail) = options.tails.get(id) {
            (Some(Vec3::from_array(*tail)), "explicit_tail")
        } else if children.len() == 1 {
            (
                Some(Vec3::from_array(joints[children[0]].rest.translation)),
                "single_child_rest",
            )
        } else {
            (
                None,
                if children.is_empty() {
                    "terminal_sphere"
                } else {
                    "branch_sphere"
                },
            )
        };
        let length = tail.map_or(0., Vec3::length);
        if tail.is_some() && !(0.01..=10.).contains(&length) {
            return Err("Fitted segment length must be0.01..10m; supply a nonzero tail or remove zero-length helper joints".into());
        }
        let radius = if tail.is_some() {
            (length * options.radius_ratio).clamp(options.minimum_radius, options.maximum_radius)
        } else {
            options.terminal_radius
        };
        let offset = if let Some(tail) = tail {
            JointFrame {
                translation: (tail * 0.5).to_array(),
                rotation: Quat::from_rotation_arc(Vec3::Y, tail / length)
                    .normalize()
                    .to_array(),
            }
        } else {
            JointFrame::default()
        };
        let body = generated_id(rig, id, "body")?;
        if scene.entities.contains_key(&body) {
            return Err("Generated ragdoll body UUID already exists".into());
        }
        let body_frame = matrix(&pose)
            * Mat4::from_rotation_translation(
                Quat::from_array(offset.rotation),
                Vec3::from_array(offset.translation),
            );
        let world = frame(body_frame);
        let shape = if tail.is_some() { "capsule" } else { "sphere" };
        entities.insert(
            body.clone(),
            EntityDef {
                label: format!("{} collider", scene.entities[id].label)
                    .chars()
                    .take(128)
                    .collect(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: world.translation,
                            rotation: world.rotation,
                            scale: [2. * radius, length + 2. * radius, 2. * radius]
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "kinematic".into(),
                            mass: 1.,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: shape.into(),
                            sensor: false
                        }),
                    ),
                ]),
            },
        );
        bones.push(RagdollBone {
            joint: id.clone(),
            body: body.clone(),
            offset,
        });
        poses.insert(id.clone(), body_frame);
        reports.push(RagdollFitBody {
            joint: id.clone(),
            body,
            shape: shape.into(),
            radius,
            segment_length: length,
            mass: 0.,
            basis: basis.into(),
        });
        volumes.push(std::f32::consts::PI * radius * radius * (length + 4. * radius / 3.));
    }
    let total_volume: f32 = volumes.iter().sum();
    for (report, volume) in reports.iter_mut().zip(volumes) {
        report.mass = options.total_mass * volume / total_volume;
        if !finite_range(report.mass, 0.001, 100000.) {
            return Err(
                "Uniform-density fitted mass is outside body bounds; adjust total mass/radii"
                    .into(),
            );
        }
        entities
            .get_mut(&report.body)
            .unwrap()
            .components
            .get_mut(RIGID_BODY)
            .unwrap()["mass"] = json!(report.mass);
    }
    let mut constraints = Vec::new();
    for bone in &bones {
        let parent = scene.entities[&bone.joint].parent.as_ref().unwrap();
        let Some(parent_bone) = bones.iter().find(|b| &b.joint == parent) else {
            continue;
        };
        let id = generated_id(rig, &bone.joint, "joint")?;
        if scene.entities.contains_key(&id) {
            return Err("Generated ragdoll joint UUID already exists".into());
        }
        let anchor = matrix(&geometry::scene_pose(&rest, &bone.joint).ok_or("Invalid rest joint")?);
        let joint = PhysicsJoint {
            kind: JointKind::Spherical,
            body_a: parent_bone.body.clone(),
            body_b: bone.body.clone(),
            local_frame_a: frame(poses[parent].inverse() * anchor),
            local_frame_b: frame(poses[&bone.joint].inverse() * anchor),
            enabled: false,
            contacts_enabled: false,
            limits: None,
            motor: None,
            rope: None,
            break_threshold: None,
        };
        entities.insert(
            id.clone(),
            EntityDef {
                label: "Fitted skeletal constraint".into(),
                parent: None,
                components: BTreeMap::from([(PHYSICS_JOINT.into(), json!(joint))]),
            },
        );
        constraints.push(id);
    }
    Ok(RagdollFit {
        ragdoll: Ragdoll { bones, constraints },
        entities,
        bodies: reports,
    })
}
