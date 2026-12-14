//! Borrow unchanged entities; own only view-specific replacement projections.
//! All references expire with this view. Nothing is retained by the renderer.
pub(super) struct Selection<'a, T> {
    source: &'a [T],
    replacements: Vec<(usize, Vec<(T, f32)>)>,
}
impl<'a, T> Selection<'a, T> {
    #[allow(dead_code)]
    pub fn borrowed(source: &'a [T]) -> Self {
        Self {
            source,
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
            replacements,
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = (&T, f32)> {
        let mut replacements = self.replacements.iter().peekable();
        self.source
            .iter()
            .enumerate()
            .flat_map(move |(index, item)| {
                let replacement = replacements.next_if(|(at, _)| *at == index);
                std::iter::once((item, 0.))
                    .take(usize::from(replacement.is_none()))
                    .chain(replacement.into_iter().flat_map(|(_, entries)| {
                        entries.iter().map(|(entity, fade)| (entity, *fade))
                    }))
            })
    }
}
