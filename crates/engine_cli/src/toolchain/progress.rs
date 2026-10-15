//! Bounded phase observations on stderr; these never participate in identity.
use serde_json::{Value, json};
use std::{
    io::Write,
    sync::mpsc::{self, Sender},
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(super) fn emit(event: Value) {
    let mut event = event;
    event["engine_progress"] = json!(true);
    // A disconnected observer must not fail a successful build or panic in Drop.
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{event}");
}

/// A heartbeat identifies a live phase, not a percentage or proof of compiler
/// activity. Drop always stops and joins our reporter, including failure paths.
pub(super) struct PhaseProgress {
    phase: &'static str,
    started: Instant,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PhaseProgress {
    pub(super) fn start(phase: &'static str) -> Self {
        let started = Instant::now();
        emit(json!({"phase":phase,"status":"started","seconds":0}));
        let (stop, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("build-progress".into())
            .spawn(move || {
                while receiver.recv_timeout(Duration::from_secs(5)) == Err(mpsc::RecvTimeoutError::Timeout) {
                    emit(json!({"phase":phase,"status":"running","seconds":started.elapsed().as_secs()}));
                }
            })
            .ok();
        Self {
            phase,
            started,
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for PhaseProgress {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // `ended` deliberately makes no success claim: the result envelope owns it.
        emit(
            json!({"phase":self.phase,"status":"ended","seconds":self.started.elapsed().as_secs_f64()}),
        );
    }
}
