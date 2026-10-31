//! Rebind empty storage without retaining or extending any reference lifetime.
/// `clear` drops every live value before the output element type is introduced.
/// The standard library's layout-compatible, in-place Vec collection preserves
/// the allocation on our pinned toolchain. Tests require that reuse; a future
/// fallback allocation would affect performance, not memory safety. No transmute
/// or lifetime extension is involved, and the mapping closure cannot run.
pub(super) fn clear_as<T, U>(mut values: Vec<T>) -> Vec<U> {
    values.clear();
    values
        .into_iter()
        .map(|_| unreachable!("cleared vector has no live values"))
        .collect()
}
