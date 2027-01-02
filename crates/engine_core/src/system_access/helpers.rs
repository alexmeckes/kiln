//! Lets one engine helper, such as `play_cue`, serve trusted and checked systems.
use super::{EVENTS, SystemWorld};
use crate::EngineWorld;

/// A world that an engine helper can read for its caller.
///
/// A helper lists every component, resource and capability it touches. A trusted
/// [`EngineWorld`] runs it directly. A [`SystemWorld`] first requires the calling
/// system to have declared each one, and latches a violation like any other access.
/// Names that the world never registered are skipped, as they hold no data.
///
/// The list is a promise by the helper, which receives the whole world. Only an
/// unlisted event is caught, after the helper ran. Implement helpers in engine crates and plugins; game rules should use the checked view.
pub trait HelperWorld {
    fn helper_read<R>(
        &self,
        reads: &[&str],
        run: impl FnOnce(&EngineWorld) -> Result<R, String>,
    ) -> Result<R, String>;
}

/// The mutable form of [`HelperWorld`].
pub trait HelperWorldMut: HelperWorld {
    fn helper_write<R>(
        &mut self,
        reads: &[&str],
        writes: &[&str],
        run: impl FnOnce(&mut EngineWorld) -> Result<R, String>,
    ) -> Result<R, String>;
}

impl HelperWorld for EngineWorld {
    fn helper_read<R>(
        &self,
        _: &[&str],
        run: impl FnOnce(&EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        run(self)
    }
}

impl HelperWorldMut for EngineWorld {
    fn helper_write<R>(
        &mut self,
        _: &[&str],
        _: &[&str],
        run: impl FnOnce(&mut EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        run(self)
    }
}

impl SystemWorld<'_> {
    fn permit_helper(&self, names: &[&str], write: bool) -> Result<(), String> {
        let registry = &self.world.registry;
        for name in names {
            if name.starts_with('$')
                || registry.components.contains_key(*name)
                || registry.resources.contains_key(*name)
            {
                self.permit(name, write)?;
            }
        }
        Ok(())
    }
}

impl HelperWorld for SystemWorld<'_> {
    fn helper_read<R>(
        &self,
        reads: &[&str],
        run: impl FnOnce(&EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        self.permit_helper(reads, false)?;
        run(self.world)
    }
}

impl HelperWorldMut for SystemWorld<'_> {
    fn helper_write<R>(
        &mut self,
        reads: &[&str],
        writes: &[&str],
        run: impl FnOnce(&mut EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        self.permit_helper(reads, false)?;
        self.permit_helper(writes, true)?;
        let emitted = self.world.events_emitted;
        let result = run(self.world);
        if self.world.events_emitted != emitted && !writes.contains(&EVENTS) {
            return self.denied(format!("a helper emitted without listing {EVENTS}"));
        }
        result
    }
}
