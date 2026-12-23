//! A game that keeps a record between launches, in the real native desktop player.
//!
//! `native_progress write-package DIR [world]` writes its content package; any other
//! arguments are the player's own. `KILN_PROGRESS_RELEASE=1|2|3` picks the release of the
//! game. `scripts/browser/check-native-progress.py` launches it against one save directory.
#[path = "support/native_progress.rs"]
mod fixture;

fn main() {
    if let Ok(release) = std::env::var("KILN_PROGRESS_RELEASE") {
        fixture::set_schema(release.parse().expect("KILN_PROGRESS_RELEASE is 1, 2 or 3"));
    }
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("write-package") {
        let root = args.next().expect("write-package requires a directory");
        let as_world = args.next().as_deref() == Some("world");
        fixture::write_package(root.as_ref(), as_world).expect("write the fixture package");
        return;
    }
    engine_desktop::native::main_entry(Some(fixture::application));
}
