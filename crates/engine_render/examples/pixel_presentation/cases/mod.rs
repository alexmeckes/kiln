//! The case registry: one `mod` line and one `cases.extend(...)` line per package.
//! Case names are `<module>/<case>`; `--case PREFIX` filters by prefix. The browser
//! check has the matching registry in `scripts/pixel-presentation/cases/index.mjs`.
use crate::Case;

mod fit;
mod outline;
mod palette;
mod snap;
mod stability;
mod toon;

pub fn all() -> Vec<Case> {
    let mut cases = Vec::new();
    cases.extend(fit::cases());
    cases.extend(outline::cases());
    cases.extend(palette::cases());
    cases.extend(snap::cases());
    cases.extend(stability::cases());
    cases.extend(toon::cases());
    cases
}
