//! Avoid temporary stable-sort storage for already ordered draw streams.
use std::cmp::Ordering;

pub(super) fn stable_by<T>(values: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    // The standard stable sort can allocate scratch before discovering a long
    // ordered run. Check first: equal keys keep their incoming painter order.
    // Unordered streams retain the standard library's adaptive stable algorithm.
    if !values
        .windows(2)
        .all(|pair| !compare(&pair[0], &pair[1]).is_gt())
    {
        values.sort_by(compare);
    }
}
