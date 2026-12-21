//! Atomic report writers and platform telemetry parsers (PSS, process age, thermals).
use super::MAX_REPORT_BYTES;
use crate::Result;
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

// ---------------------------------------------------------------------------------------------
// Atomic writer
// ---------------------------------------------------------------------------------------------

/// Write `dir/name` through `dir/name.tmp`: write, fsync, rename. A reader sees the old file or
/// the new one, never a partial file, and no `.tmp` is left behind.
fn write_atomic_with(
    dir: &Path,
    name: &str,
    write_fn: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    // The writer thread and the frame loop both write `report.json`: one temporary name, one writer.
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let temporary = dir.join(format!("{name}.tmp"));
    let written = (|| -> Result<()> {
        let mut file = fs::File::create(&temporary)
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
        write_fn(&mut file)?;
        file.sync_all()
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
        fs::rename(&temporary, dir.join(name))
            .map_err(|error| format!("Cannot write {name}: {error}"))
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    // Best effort: persist the rename itself.
    if let Ok(directory) = fs::File::open(dir) {
        let _ = directory.sync_all();
    }
    Ok(())
}

struct BoundedLabWriter<W> {
    inner: W,
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl<W: Write> Write for BoundedLabWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len()) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("byte limit exceeded"));
        }
        let n = self.inner.write(buf)?;
        self.written += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub fn write_atomic_bytes(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    write_atomic_with(dir, name, |file| {
        file.write_all(bytes)
            .map_err(|error| format!("Cannot write {name}: {error}"))
    })
}
/// `dir/full-report.json` of a `headless_profile` run. A headless run has no host runtime to
/// report, so the full-state report is the run's own `headless` object. It is written before the
/// final `report.json`, so a puller that sees `complete: true` finds it (`check-lab-report.py`
/// requires it for every run that completed).
pub fn write_headless_full_report(dir: &Path, headless: &Value) -> Result<()> {
    #[derive(Serialize)]
    struct HeadlessFullReport<'a> {
        mode: &'static str,
        headless: &'a Value,
    }
    let payload = HeadlessFullReport {
        mode: "headless_profile",
        headless,
    };
    write_atomic_with(dir, "full-report.json", |file| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, &payload).map_err(|e| e.to_string())?;
        writer
            .flush()
            .map_err(|error| format!("Cannot write full-report.json: {error}"))
    })
}
/// `dir/report.json`, at most 4 MiB.
pub fn write_atomic(dir: &Path, report: &Value) -> Result<()> {
    write_atomic_with(dir, "report.json", |file| {
        let mut writer = BoundedLabWriter {
            inner: BufWriter::new(file),
            written: 0,
            limit: MAX_REPORT_BYTES,
            exceeded: false,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, report) {
            return Err(if writer.exceeded {
                "Lab report exceeds 4 MiB".into()
            } else {
                error.to_string()
            });
        }
        writer.flush().map_err(|error| {
            if writer.exceeded {
                "Lab report exceeds 4 MiB".into()
            } else {
                format!("Cannot write report.json: {error}")
            }
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Platform data parsers (the device glue reads the files and calls these)
// ---------------------------------------------------------------------------------------------

/// Total PSS in kB from `/proc/self/smaps_rollup`.
pub fn parse_pss_kb(smaps_rollup: &str) -> Option<u64> {
    smaps_rollup.lines().find_map(|line| {
        line.strip_prefix("Pss:")?
            .trim()
            .strip_suffix("kB")?
            .trim()
            .parse()
            .ok()
    })
}
/// Process age in ms from `/proc/self/stat` (field 22, start time in clock ticks since boot)
/// against `since_boot_s`, the `CLOCK_BOOTTIME` reading now (the clock `/proc/uptime` shows: app
/// processes may not read `/proc/uptime`, EI-141). The command name (field 2) may contain spaces
/// and parentheses.
pub fn process_age_ms(stat: &str, since_boot_s: f64, ticks_per_second: u64) -> Option<f64> {
    let after_command = &stat[stat.rfind(')')? + 1..];
    let start_ticks: u64 = after_command.split_whitespace().nth(19)?.parse().ok()?;
    let age = since_boot_s - start_ticks as f64 / ticks_per_second.max(1) as f64;
    (age >= 0.).then_some(age * 1000.)
}
/// `AThermal_getCurrentThermalStatus` value to the report's name.
pub fn android_thermal_name(status: i32) -> Option<&'static str> {
    Some(match status {
        0 => "none",
        1 => "light",
        2 => "moderate",
        3 => "severe",
        4 => "critical",
        5 => "emergency",
        6 => "shutdown",
        _ => return None,
    })
}
/// `NSProcessInfo.thermalState` value to the report's name.
pub fn ios_thermal_name(state: i64) -> Option<&'static str> {
    Some(match state {
        0 => "nominal",
        1 => "fair",
        2 => "serious",
        3 => "critical",
        _ => return None,
    })
}
/// The memory and thermal sampler's next slot, in whole seconds after the run's start: the first
/// one after `slot` (the slot just sampled) that is at least half a second after `now_s`, the
/// seconds since the start once that sample is taken. A sampler frozen with a backgrounded app
/// wakes past every slot it missed; it takes one sample on waking and resumes on the next whole
/// second, instead of one sample per missed second (EI-215). Samples are therefore at least
/// 0.5 s apart, so `series.t_s` strictly increases at the report's 1 ms precision.
pub fn next_sample_slot(slot: u64, now_s: f64) -> u64 {
    (slot + 1).max((now_s + 0.5).floor() as u64 + 1)
}
/// The simulation identity the export recorded, else the catalog revision, else `unknown`.
pub fn simulation_identity(manifest: &Value) -> String {
    manifest["application_build"]["identities"]["simulation"]
        .as_str()
        .or_else(|| manifest["game_module_bindings"]["catalog_revision"].as_str())
        .unwrap_or("unknown")
        .to_owned()
}
