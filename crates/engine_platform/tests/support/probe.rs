//! A fixture engine whose extra system runs one closure against the live world, so a test
//! can call `engine_platform::api` (which needs the world) at a chosen step. Include with
//! `#[path = "support/probe.rs"] mod probe;` beside `mod support;`.
#![allow(dead_code)]
use crate::support;
use engine_core::{Engine, EngineBuilder, EngineWorld, InputMessage, SystemDescriptor};
use engine_platform::manifest::PlatformManifest;
use std::cell::RefCell;
use std::rc::Rc;

type Job = Box<dyn FnOnce(&mut EngineWorld)>;
thread_local! {
    static JOB: RefCell<Option<Job>> = const { RefCell::new(None) };
}

/// The fixture game with the probe system added.
pub fn engine(manifest: PlatformManifest) -> Engine {
    builder(manifest)
        .build(support::scene(), 1)
        .expect("engine")
}

/// The builder of [`engine`], for tests that build from seeds.
pub fn builder(manifest: PlatformManifest) -> EngineBuilder {
    let mut builder = support::builder(manifest);
    builder
        .register_action("probe", "Run the pending probe", 0., 1.)
        .expect("probe action");
    builder
        .add_system(SystemDescriptor::new("test.probe"), |world, tick| {
            if tick.input.action("probe") > 0.
                && let Some(job) = JOB.with(|slot| slot.borrow_mut().take())
            {
                job(world);
            }
            Ok(())
        })
        .expect("probe system");
    builder
}

/// Step once with `messages`; the probe runs in that step's systems, after the platform
/// boundary has admitted the messages.
pub fn probe_with<R: 'static>(
    engine: &mut Engine,
    messages: Vec<InputMessage>,
    job: impl FnOnce(&mut EngineWorld) -> R + 'static,
) -> R {
    let result = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&result);
    JOB.with(|pending| {
        *pending.borrow_mut() = Some(Box::new(move |world| {
            *slot.borrow_mut() = Some(job(world));
        }));
    });
    support::step(engine, messages, &["probe"]);
    let value = result.borrow_mut().take();
    value.expect("the probe ran")
}

pub fn probe<R: 'static>(
    engine: &mut Engine,
    job: impl FnOnce(&mut EngineWorld) -> R + 'static,
) -> R {
    probe_with(engine, vec![], job)
}
