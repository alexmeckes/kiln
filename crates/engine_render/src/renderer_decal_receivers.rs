//! Index only requested receiver IDs, preserving first-match and owner order.
use engine_core::RenderEntity;
use std::collections::BTreeMap;
pub(super) struct Receivers<'a> {
    pub owners: Vec<&'a RenderEntity>,
    by_id: BTreeMap<&'a str, Option<&'a RenderEntity>>,
    pub visited: usize,
}
impl<'a> Receivers<'a> {
    pub fn collect(entities: &'a [RenderEntity]) -> Result<Self, String> {
        let mut owners = Vec::new();
        for entity in entities.iter().filter(|e| e.decal.is_some()) {
            owners.push(entity);
            if owners.len() > engine_model::MAX_DECALS {
                return Err("At most 64 decals per frame".into());
            }
        }
        let mut by_id: BTreeMap<_, _> = owners
            .iter()
            .map(|e| (e.decal.as_ref().unwrap().receiver.as_str(), None))
            .collect();
        let mut missing = by_id.len();
        let mut visited = 0;
        for entity in entities {
            if missing == 0 {
                break;
            }
            visited += 1;
            if let Some(slot) = by_id.get_mut(entity.id.as_str())
                && slot.is_none()
            {
                *slot = Some(entity);
                missing -= 1;
            }
        }
        Ok(Self {
            owners,
            by_id,
            visited,
        })
    }
    pub fn get(&self, id: &str) -> Option<&'a RenderEntity> {
        self.by_id.get(id).copied().flatten()
    }
}
