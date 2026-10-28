//! Static source geometry restrictions shared by import/package admission.
impl crate::CharacterAsset {
    pub fn validate_static_instance_node(&self, node: u32) -> Result<(), String> {
        if !self.skins.is_empty()
            || self.primitives.iter().any(|p| !p.morph_targets.is_empty())
            || !self.primitives.iter().any(|p| p.node == node as usize)
            || self
                .primitives
                .iter()
                .filter(|p| p.node == node as usize)
                .any(|p| p.material.alpha_mode == crate::AlphaMode::Blend)
        {
            return Err("Instances require an existing node with opaque/cutout static unskinned geometry and no morph targets".into());
        }
        Ok(())
    }
}
