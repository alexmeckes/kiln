//! Recycle only bindings absent from the complete current view's material set.
//! A live key keeps its own uniforms; no slot is shared by distinct current keys.
use super::interner::{FastMap, FastSet, ProgramId};
use super::{MaterialKey, TextureKey, material_gpu};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Resources {
    textures: [TextureKey; 5],
    program: Option<ProgramId>,
    program_textures: [TextureKey; 4],
    program_data: [bool; 4],
    environment_texture: TextureKey,
    lightmap_texture: TextureKey,
    toon_palette: TextureKey,
    /// The colour map is bound through its undecoded view for `row_index`.
    toon_row_index: bool,
}
impl From<&MaterialKey> for Resources {
    fn from(key: &MaterialKey) -> Self {
        Self {
            textures: key.textures,
            program: key.program,
            program_textures: key.program_textures,
            program_data: key.program_data,
            environment_texture: key.environment_texture,
            lightmap_texture: key.lightmap_texture,
            toon_palette: key.toon_palette,
            toon_row_index: super::toon::row_index_view(&key.parameters, &key.toon_parameters),
        }
    }
}

/// Slot-indexed material binding table so render passes index bind groups in O(1)
/// without hashing or comparing full [`MaterialKey`]s per draw call.
#[derive(Default)]
pub(super) struct MaterialTable {
    index: FastMap<MaterialKey, usize>,
    slots: Vec<Option<material_gpu::Binding>>,
    free: Vec<usize>,
    generation: u64,
}

impl MaterialTable {
    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.index.len()
    }
    #[inline]
    pub fn contains_key(&self, key: &MaterialKey) -> bool {
        self.index.contains_key(key)
    }
    #[inline]
    pub fn slot(&self, key: &MaterialKey) -> usize {
        self.index[key]
    }
    #[inline]
    pub fn binding(&self, slot: usize) -> &material_gpu::Binding {
        self.slots[slot]
            .as_ref()
            .expect("admitted material slot is live")
    }
    pub fn insert(&mut self, key: MaterialKey, binding: material_gpu::Binding) -> usize {
        self.generation = self.generation.wrapping_add(1);
        match self.index.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let slot = *entry.get();
                self.slots[slot] = Some(binding);
                slot
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let slot = if let Some(slot) = self.free.pop() {
                    self.slots[slot] = Some(binding);
                    slot
                } else {
                    let slot = self.slots.len();
                    self.slots.push(Some(binding));
                    slot
                };
                entry.insert(slot);
                slot
            }
        }
    }
    pub fn clear(&mut self) {
        if !self.index.is_empty() || !self.slots.is_empty() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.index.clear();
        self.slots.clear();
        self.free.clear();
    }
    pub fn retain(&mut self, mut predicate: impl FnMut(&MaterialKey) -> bool) {
        let slots = &mut self.slots;
        let free = &mut self.free;
        let mut removed = false;
        self.index.retain(|key, slot| {
            let keep = predicate(key);
            if !keep {
                slots[*slot] = None;
                free.push(*slot);
                removed = true;
            }
            keep
        });
        if removed {
            self.generation = self.generation.wrapping_add(1);
        }
        if self.index.is_empty() {
            self.slots.clear();
            self.free.clear();
        }
    }
}

/// Reusable intrusive free-list indexed by [`Resources`]. Every leftover binding
/// is dropped by [`Self::clear`] before `admit_materials` returns while backing
/// `Vec`/`HashMap` allocations stay warm across animated frames.
#[derive(Default)]
pub(super) struct RetiredPool {
    entries: Vec<Option<(MaterialKey, material_gpu::Binding)>>,
    next: Vec<Option<usize>>,
    heads: FastMap<Resources, usize>,
}

impl RetiredPool {
    pub fn retire_unused(&mut self, table: &mut MaterialTable, used: &FastSet<MaterialKey>) {
        self.clear();
        let slots = &mut table.slots;
        let free = &mut table.free;
        let mut retired_any = false;
        for (key, slot) in table.index.extract_if(|key, _| !used.contains(key)) {
            let binding = slots[slot].take().expect("retired material slot is live");
            free.push(slot);
            let index = self.entries.len();
            self.entries.push(Some((key, binding)));
            let previous = self.heads.insert(Resources::from(&key), index);
            self.next.push(previous);
            retired_any = true;
        }
        if retired_any {
            table.generation = table.generation.wrapping_add(1);
        }
    }

    pub fn pop(&mut self, resources: Resources) -> Option<(MaterialKey, material_gpu::Binding)> {
        let index = *self.heads.get(&resources)?;
        let entry = self.entries[index].take();
        if let Some(next_index) = self.next[index] {
            self.heads.insert(resources, next_index);
        } else {
            self.heads.remove(&resources);
        }
        entry
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.next.clear();
        self.heads.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::super::interner::TextureId;
    use super::*;
    #[test]
    fn uniforms_can_change_but_every_bound_resource_identity_must_match() {
        let base = MaterialKey::new([TextureKey::White; 5], [0; 52]);
        let mut changed = base;
        changed.parameters[0] = 1;
        changed.program_parameters[1] = 2;
        changed.environment_parameters[2] = 3;
        changed.toon_parameters[3] = 4;
        assert!(Resources::from(&base) == Resources::from(&changed));
        let mutations: [fn(&mut MaterialKey); 8] = [
            |k| k.textures[0] = TextureKey::External(TextureId(1)),
            |k| k.program = Some(ProgramId(1)),
            |k| k.program_textures[0] = TextureKey::External(TextureId(2)),
            |k| k.program_data[0] = true,
            |k| k.environment_texture = TextureKey::External(TextureId(3)),
            |k| k.lightmap_texture = TextureKey::External(TextureId(4)),
            |k| k.toon_palette = TextureKey::External(TextureId(5)),
            |k| {
                k.parameters[super::super::toon::SHADING_LANE] = 2f32.to_bits();
                k.toon_parameters[super::super::toon::TEXTURE_MODE_LANE] = 2f32.to_bits();
            },
        ];
        for change in mutations {
            let mut key = base;
            change(&mut key);
            assert!(Resources::from(&base) != Resources::from(&key));
        }
        // A dormant row_index on a PBR material binds the same (sRGB) views.
        let mut dormant = base;
        dormant.toon_parameters[super::super::toon::TEXTURE_MODE_LANE] = 2f32.to_bits();
        assert!(Resources::from(&base) == Resources::from(&dormant));
    }
}
