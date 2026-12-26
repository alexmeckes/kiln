//! Borrow unchanged entities; own only view-specific replacement projections.
//! All references expire with this view. Nothing is retained by the renderer.
pub(super) struct Selection<'a, T> {
    source: &'a [T],
    indices: Option<&'a [usize]>,
    replacements: Vec<(usize, Vec<(T, f32)>)>,
}
impl<'a, T> Selection<'a, T> {
    pub fn borrowed(source: &'a [T]) -> Self {
        Self {
            source,
            indices: None,
            replacements: Vec::new(),
        }
    }
    pub fn new(source: &'a [T], mut replace: impl FnMut(&T) -> Option<Vec<(T, f32)>>) -> Self {
        let replacements = source
            .iter()
            .enumerate()
            .filter_map(|(index, item)| replace(item).map(|items| (index, items)))
            .collect();
        Self {
            source,
            indices: None,
            replacements,
        }
    }
    #[allow(dead_code)]
    pub fn indexed(
        source: &'a [T],
        indices: &'a [usize],
        mut replace: impl FnMut(&T) -> Option<Vec<(T, f32)>>,
    ) -> Self {
        let replacements = indices
            .iter()
            .enumerate()
            .filter_map(|(pos, &src_idx)| {
                source
                    .get(src_idx)
                    .and_then(&mut replace)
                    .map(|items| (pos, items))
            })
            .collect();
        Self {
            source,
            indices: Some(indices),
            replacements,
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = (&T, f32)> {
        let mut replacements = self.replacements.iter().peekable();
        let len = self.indices.map_or(self.source.len(), |idx| idx.len());
        (0..len).flat_map(move |pos| {
            let item = if let Some(indices) = self.indices {
                &self.source[indices[pos]]
            } else {
                &self.source[pos]
            };
            let replacement = replacements.next_if(|(at, _)| *at == pos);
            std::iter::once((item, 0.))
                .take(usize::from(replacement.is_none()))
                .chain(
                    replacement.into_iter().flat_map(|(_, entries)| {
                        entries.iter().map(|(entity, fade)| (entity, *fade))
                    }),
                )
        })
    }
}
