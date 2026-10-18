//! Explicit local/world transform preservation for atomic reparenting.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReparentMode {
    KeepLocal,
    KeepWorld,
}
impl EngineWorld {
    pub fn reparent(
        &mut self,
        id: &str,
        parent: Option<&str>,
        mode: ReparentMode,
    ) -> Result<(), String> {
        if mode == ReparentMode::KeepLocal {
            return self.set_parent(id, parent);
        }
        let original = self.world_matrix(id)?;
        let parent_matrix = parent
            .map(|p| self.world_matrix(p))
            .transpose()?
            .unwrap_or(Mat4::IDENTITY);
        if parent_matrix.determinant().abs() < 1e-8 {
            return Err("Cannot preserve world pose under a singular parent".into());
        }
        let local = parent_matrix.inverse() * original;
        let (scale, rotation, translation) = local.to_scale_rotation_translation();
        let recomposed = Mat4::from_scale_rotation_translation(scale, rotation, translation);
        if !local.is_finite()
            || !rotation.is_finite()
            || !scale.is_finite()
            || !translation.is_finite()
            || local
                .to_cols_array()
                .iter()
                .zip(recomposed.to_cols_array())
                .any(|(a, b)| (*a - b).abs() > 1e-5 * (1. + a.abs()))
        {
            return Err(
                "World-preserving reparent requires a representable local TRS (no shear)".into(),
            );
        }
        let mut entity = self.scene()?.entities.remove(id).ok_or("Unknown entity")?;
        entity.parent = parent.map(str::to_owned);
        entity.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: translation.to_array(),
                rotation: rotation.to_array(),
                scale: scale.to_array()
            }),
        );
        self.apply_entity_batch(EntityBatch {
            replace: BTreeMap::from([(id.into(), entity)]),
            ..Default::default()
        })?;
        Ok(())
    }
}
