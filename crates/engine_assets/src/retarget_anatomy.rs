//! Explicit anatomical rest frames. Bone direction may come from one reviewed
//! direct child; a pole resolves roll. No naming or contact inference occurs.
use super::retarget::*;
use crate::{AssetNode, Diagnostic};
use glam::{Mat3, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnatomicalAxis {
    /// Rest child offset supplies local bone direction and length.
    Child { node: usize, pole: [f32; 3] },
    /// Terminal/helper joints can use an explicitly measured local frame.
    Explicit {
        axis: [f32; 3],
        pole: [f32; 3],
        length: f32,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnatomicalCalibration {
    pub source_node: usize,
    pub source: AnatomicalAxis,
    pub target: AnatomicalAxis,
    /// Multiply scaled-delta translation by target/source local bone length.
    #[serde(default)]
    pub scale_translation: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedCalibration {
    pub source_node: usize,
    pub target_node: usize,
    pub source_basis: [f32; 4],
    pub target_basis: [f32; 4],
    pub local_rotation_map: [f32; 4],
    pub parent_rotation_map: [f32; 4],
    pub source_length: f32,
    pub target_length: f32,
    pub translation_scale: f32,
}
#[cold]
#[inline(never)]
fn fail(message: &str) -> Diagnostic {
    Diagnostic::new("retarget_calibration", "/calibration", message)
}
fn frame(
    nodes: &[AssetNode],
    owner: usize,
    axis: &AnatomicalAxis,
) -> Result<(Quat, f32), Diagnostic> {
    let (direction, pole, length) = match axis {
        AnatomicalAxis::Child { node, pole } => {
            let child = nodes
                .get(*node)
                .ok_or_else(|| fail("Calibration child is absent"))?;
            if child.parent != Some(owner) {
                return Err(fail(
                    "Calibration tip must be a direct child of its mapped joint",
                ));
            }
            let direction = Vec3::from_array(child.local.translation);
            (direction, Vec3::from_array(*pole), direction.length())
        }
        AnatomicalAxis::Explicit { axis, pole, length } => {
            (Vec3::from_array(*axis), Vec3::from_array(*pole), *length)
        }
    };
    if !direction.is_finite()
        || !pole.is_finite()
        || direction.abs().max_element() > 100000.
        || pole.abs().max_element() > 100000.
        || direction.length_squared() < 1e-10
        || !length.is_finite()
        || !(0.00001..=100000.).contains(&length)
    {
        return Err(fail(
            "Calibration requires bounded nonzero axes and local bone length0.00001..100000",
        ));
    }
    let y = direction.normalize();
    let perpendicular = pole - y * pole.dot(y);
    if perpendicular.length_squared() < 1e-10 {
        return Err(fail(
            "Calibration pole must resolve roll; parallel/zero poles are ambiguous",
        ));
    }
    let x = perpendicular.normalize();
    let z = x.cross(y).normalize();
    let x = y.cross(z).normalize();
    Ok((
        Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize(),
        length,
    ))
}
pub(super) fn resolve(
    source: &[AssetNode],
    target: &[AssetNode],
    mapping: &BTreeMap<usize, RetargetMapping>,
    values: &[AnatomicalCalibration],
) -> Result<BTreeMap<usize, ResolvedCalibration>, Diagnostic> {
    if values.len() > 128 {
        return Err(fail("At most128 calibrated mapped joints"));
    }
    let mut output = BTreeMap::new();
    for value in values {
        let pair = mapping
            .get(&value.source_node)
            .ok_or_else(|| fail("Calibrated source requires an explicit mapping"))?;
        if output.contains_key(&pair.source_node) {
            return Err(fail("Duplicate calibrated source joint"));
        }
        if let (
            AnatomicalAxis::Child {
                node: source_tip, ..
            },
            AnatomicalAxis::Child {
                node: target_tip, ..
            },
        ) = (&value.source, &value.target)
            && mapping
                .get(source_tip)
                .is_some_and(|pair| pair.target_node != *target_tip)
        {
            return Err(fail("Mapped anatomical tips must correspond"));
        }
        let (s, sl) = frame(source, pair.source_node, &value.source)?;
        let (t, tl) = frame(target, pair.target_node, &value.target)?;
        let local = (t * s.conjugate()).normalize();
        let parent = (Quat::from_array(target[pair.target_node].local.rotation).normalize()
            * local
            * Quat::from_array(source[pair.source_node].local.rotation)
                .normalize()
                .conjugate())
        .normalize();
        let ratio = if value.scale_translation { tl / sl } else { 1. };
        if !(0.001..=1000.).contains(&ratio) {
            return Err(fail("Calibrated translation ratio must be0.001..1000"));
        }
        output.insert(
            pair.source_node,
            ResolvedCalibration {
                source_node: pair.source_node,
                target_node: pair.target_node,
                source_basis: s.to_array(),
                target_basis: t.to_array(),
                local_rotation_map: local.to_array(),
                parent_rotation_map: parent.to_array(),
                source_length: sl,
                target_length: tl,
                translation_scale: ratio,
            },
        );
    }
    Ok(output)
}
