//! Backwards-compatible re-export facade over [`engine_cli_sim::profile`] plus the
//! OS CPU-time probe and `Project`-scoped profiling entrypoints.

pub use engine_cli_sim::profile::{
    FilePin, MAX_REPORT_BYTES, MAX_SAMPLES, MAX_SERIES, MAX_TICKS, MAX_TIMING_VALUES,
    MAX_TOTAL_TICKS, ProfileRequest, ScenarioSource, cpu_delta, limits, request_schema,
};

use crate::{CliError, project::Project, store::digest};
use serde_json::{Value, json};

/// Cumulative process CPU time `(user_ms, sys_ms)` from the OS scheduler.
fn process_cpu_time() -> Option<(f64, f64)> {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn GetProcessTimes(
                h_process: *mut std::ffi::c_void,
                creation: *mut FileTime,
                exit: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        // SAFETY: passing valid pointers to stack-allocated FILETIME structs and
        // the pseudo-handle returned by GetCurrentProcess().
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return None;
        }
        let to_ms = |ft: &FileTime| -> f64 {
            let ticks = (u64::from(ft.high) << 32) | u64::from(ft.low);
            ticks as f64 / 10_000.0
        };
        Some((to_ms(&user), to_ms(&kernel)))
    }
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        type SusecondsT = i32;
        #[cfg(not(target_os = "macos"))]
        type SusecondsT = std::ffi::c_long;

        #[repr(C)]
        struct TimeVal {
            tv_sec: std::ffi::c_long,
            tv_usec: SusecondsT,
        }
        #[repr(C)]
        struct RUsage {
            ru_utime: TimeVal,
            ru_stime: TimeVal,
            _padding: [i64; 32],
        }
        unsafe extern "C" {
            fn getrusage(who: std::ffi::c_int, usage: *mut RUsage) -> std::ffi::c_int;
        }
        const RUSAGE_SELF: std::ffi::c_int = 0;
        let mut usage = std::mem::MaybeUninit::<RUsage>::zeroed();
        // SAFETY: `usage` is a zeroed stack struct larger than `struct rusage` on
        // Linux and macOS, with exact leading `ru_utime` and `ru_stime` layout.
        if unsafe { getrusage(RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
            return None;
        }
        let usage = unsafe { usage.assume_init() };
        let to_ms =
            |tv: &TimeVal| -> f64 { (tv.tv_sec as f64) * 1000.0 + (tv.tv_usec as f64) / 1000.0 };
        Some((to_ms(&usage.ru_utime), to_ms(&usage.ru_stime)))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

pub(crate) fn run(project: &Project, request: ProfileRequest) -> Result<Value, CliError> {
    engine_cli_sim::profile::run(project.root(), project, request, process_cpu_time)
}

impl Project {
    /// Resolve file requests in the selected application and profile the pinned inputs.
    pub fn profile_input(
        &self,
        request: ProfileRequest<ScenarioSource>,
    ) -> Result<Value, CliError> {
        if matches!(&request.scenario, ScenarioSource::File(_))
            && let Some(result) = crate::toolchain::dispatch_read_only(
                self.root(),
                "profile",
                serde_json::to_value(&request).map_err(crate::serialization_error)?,
            )
        {
            return result;
        }
        let (scenario, pin) = match request.scenario {
            ScenarioSource::Inline(scenario) => (*scenario, None),
            ScenarioSource::File(path) => {
                let bytes = FilePin::read(self.root(), self, &path)?;
                let scenario = serde_json::from_slice(&bytes).map_err(|e| {
                    CliError::new(
                        "invalid_profile_source",
                        "Cannot parse scenario source",
                        json!({"path":path,"cause":e.to_string()}),
                    )
                })?;
                (
                    scenario,
                    Some(FilePin {
                        path,
                        revision: digest(&bytes),
                    }),
                )
            }
        };
        let resolved = ProfileRequest {
            scenario,
            runs: request.runs,
            warmup_runs: request.warmup_runs,
            max_samples: request.max_samples,
            restore_validators: request.restore_validators,
            world_validation_stages: request.world_validation_stages,
            validation: request.validation,
            presentation: request.presentation,
        };
        match pin {
            Some(pin) => engine_cli_sim::profile::run_pinned(
                self.root(),
                self,
                resolved,
                Some(pin),
                process_cpu_time,
            ),
            None => self.profile(resolved),
        }
    }
}

#[cfg(test)]
mod cpu_tests {
    use super::*;

    #[test]
    fn process_cpu_time_reports_non_negative_user_and_sys_ms() {
        let before = process_cpu_time().expect("CPU time available on Windows/Unix");
        assert!(before.0.is_finite() && before.0 >= 0.0);
        assert!(before.1.is_finite() && before.1 >= 0.0);
        let mut acc = 0_u64;
        for i in 0..200_000_u64 {
            acc = acc.wrapping_add(std::hint::black_box(i.wrapping_mul(31)));
        }
        let _ = std::hint::black_box(acc);
        let after = process_cpu_time().expect("CPU time available on Windows/Unix");
        let (user_ms, sys_ms, cpu_ms, cpu_share) =
            cpu_delta(Some(before), Some(after), 10.0).unwrap();
        assert!(user_ms >= 0.0 && sys_ms >= 0.0);
        assert!((cpu_ms - (user_ms + sys_ms)).abs() < 1e-9);
        assert!((cpu_share - (cpu_ms / 10.0)).abs() < 1e-9);
    }

    #[test]
    fn profile_periodic_warmups_and_cpu_time_report_end_to_end() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        project.create_scene("test.scene.json", "empty").unwrap();
        let request: ProfileRequest = serde_json::from_value(json!({
            "scenario": {
                "path": "test.scene.json",
                "ticks": 20,
                "assertions": [{"path": "/tick", "op": "eq", "value": 20}]
            },
            "runs": 2,
            "warmup_runs": 1,
            "validation": {"periodic": 7}
        }))
        .unwrap();
        let report = project.profile(request).unwrap();
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["validation"]["exact_snapshot_replay"], true);
        assert_eq!(report["validation_policy"]["reference"], "full");
        assert_eq!(
            report["validation_policy"]["warmups"],
            json!({"periodic": 7})
        );
        for run in report["runs"].as_array().unwrap() {
            assert!(run["wall_ms"].as_f64().is_some_and(|v| v >= 0.0));
            assert!(run["cpu_user_ms"].as_f64().is_some_and(|v| v >= 0.0));
            assert!(run["cpu_sys_ms"].as_f64().is_some_and(|v| v >= 0.0));
            assert!(run["cpu_ms"].as_f64().is_some_and(|v| v >= 0.0));
            assert!(run["cpu_share"].as_f64().is_some_and(|v| v >= 0.0));
        }
        assert!(report["cpu"]["wall_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(
            report["cpu"]["cpu_user_ms"]
                .as_f64()
                .is_some_and(|v| v >= 0.0)
        );
        assert!(
            report["cpu"]["cpu_sys_ms"]
                .as_f64()
                .is_some_and(|v| v >= 0.0)
        );
        assert!(report["cpu"]["cpu_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(
            report["cpu"]["cpu_share"]
                .as_f64()
                .is_some_and(|v| v >= 0.0)
        );
        let plan = &report["schedule_plan"];
        assert!(plan.is_object(), "expected schedule_plan in profile report");
        let total = plan["total_systems"].as_u64().unwrap();
        let waves_count = plan["waves_count"].as_u64().unwrap();
        assert_eq!(total as usize, report["schedule"].as_array().unwrap().len());
        assert_eq!(
            waves_count as usize,
            plan["waves"].as_array().unwrap().len()
        );
        assert!(plan["parallel_waves_count"].as_u64().is_some());
        assert!(plan["max_wave_width"].as_u64().is_some());
        assert!(plan["conflicts"].is_array());
    }
}
