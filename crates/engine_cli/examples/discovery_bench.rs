//! Measure the public discovery operation without process or transport overhead.
//!
//! Run before and after a change with the same Cargo profile and options:
//! `cargo run -p engine_cli --example discovery_bench --release --locked -- --output NEW_DIRECTORY`
//! Compare each saved `*.result.json` exactly before comparing timings. The
//! temporary project has no manifest, so this measures bundled catalog work and
//! excludes selected-application freshness checks, compilation and worker launch.

use clap::Parser;
use engine_cli::{discovery::DiscoveryRequest, project::Project};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Measure in-process bundled discovery with exact output evidence")]
struct Arguments {
    /// Fresh output directory; its parent must already exist.
    #[arg(long)]
    output: PathBuf,
    /// Warmup requests per workload, retained separately from measured samples.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=10_000))]
    warmup: u32,
    /// Sequential measured requests per workload.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=10_000))]
    iterations: u32,
}

struct Workload {
    name: &'static str,
    request: Value,
}

#[derive(Serialize)]
struct Sample {
    elapsed_ns: u64,
    result_bytes: usize,
}

#[derive(Serialize)]
struct Summary {
    minimum_ns: u64,
    mean_ns: u64,
    p50_ns: u64,
    p95_ns: u64,
    maximum_ns: u64,
    percentile_method: &'static str,
}

#[derive(Serialize)]
struct WorkloadReport {
    name: &'static str,
    request_file: String,
    result_file: String,
    warmup_samples: Vec<Sample>,
    samples: Vec<Sample>,
    summary: Summary,
}

#[derive(Serialize)]
struct Report {
    format: &'static str,
    version: u32,
    scope: Value,
    platform: Value,
    warmup: u32,
    iterations: u32,
    workloads: Vec<WorkloadReport>,
}

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(output) => {
            println!("{}", json!({"ok":true,"report":output}));
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "{}",
                json!({"ok":false,"error":{"code":"discovery_benchmark","message":error.to_string()}})
            );
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<PathBuf, Box<dyn Error>> {
    // Reject existing output before any benchmark work. A failed run retains
    // whatever evidence was already written and is never overwritten on retry.
    fs::create_dir(&arguments.output)?;
    let output = fs::canonicalize(&arguments.output)?;
    let temporary_project = tempfile::tempdir()?;
    let project = Project::open(temporary_project.path())?;
    let workloads = [
        Workload {
            name: "list-page-100",
            request: json!({"operation":"list","limit":100}),
        },
        Workload {
            name: "sprite-search",
            request: json!({"operation":"list","kind":"component","search":"sprite"}),
        },
        Workload {
            name: "sprite-size-field",
            request: json!({"operation":"get","kind":"component","name":"engine.sprite@1","pointer":"/fields/size"}),
        },
    ];
    let mut reports = Vec::with_capacity(workloads.len());
    for workload in workloads {
        reports.push(measure(
            &project,
            &output,
            workload,
            arguments.warmup,
            arguments.iterations,
        )?);
    }
    if fs::read_dir(temporary_project.path())?.next().is_some() {
        return Err("Discovery wrote into the temporary project".into());
    }
    let report = Report {
        format: "engine_discovery_benchmark",
        version: 1,
        scope: json!({
            "application":"bundled",
            "execution":"sequential_in_process",
            "timer":"Project::discover only; outer parsing, result serialization, comparison and file I/O excluded",
            "included":["request_validation","trusted_application_registration","catalog_observation","catalog_hashing","result_projection"],
            "excluded":["compilation","selected_application_freshness","process_launch","transport","game_startup","simulation"],
            "project":"fresh temporary directory without engine.toml",
            "result_bytes":"compact JSON result; no transport envelope",
            "equality":"every warmup and measured result equals the saved complete result"
        }),
        platform: json!({
            "os":std::env::consts::OS,
            "architecture":std::env::consts::ARCH,
            "debug_assertions":cfg!(debug_assertions)
        }),
        warmup: arguments.warmup,
        iterations: arguments.iterations,
        workloads: reports,
    };
    let report_path = output.join("benchmark.json");
    write_json(&report_path, &report)?;
    Ok(report_path)
}

fn measure(
    project: &Project,
    output: &Path,
    workload: Workload,
    warmup: u32,
    iterations: u32,
) -> Result<WorkloadReport, Box<dyn Error>> {
    let request_file = format!("{}.request.json", workload.name);
    let result_file = format!("{}.result.json", workload.name);
    write_json(&output.join(&request_file), &workload.request)?;
    let request = DiscoveryRequest::from_json(&serde_json::to_vec(&workload.request)?)?;
    let mut baseline: Option<Vec<u8>> = None;
    let mut warmup_samples = Vec::with_capacity(warmup as usize);
    let mut samples = Vec::with_capacity(iterations as usize);

    for index in 0..warmup + iterations {
        // Prepare the owned request before starting the timer. Validation inside
        // the public operation remains part of the measured work.
        let request = request.clone();
        let start = Instant::now();
        let result = project.discover(request)?;
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos())?;
        let bytes = serde_json::to_vec(&result)?;
        if let Some(expected) = &baseline {
            if bytes != *expected {
                write_json(
                    &output.join(format!("{}.changed-result.json", workload.name)),
                    &result,
                )?;
                return Err(format!(
                    "{} changed its result at request {}; complete outputs retained",
                    workload.name,
                    index + 1
                )
                .into());
            }
        } else {
            write_json(&output.join(&result_file), &result)?;
            baseline = Some(bytes.clone());
        }
        let sample = Sample {
            elapsed_ns,
            result_bytes: bytes.len(),
        };
        if index < warmup {
            warmup_samples.push(sample);
        } else {
            samples.push(sample);
        }
    }
    let summary = summarize(&samples);
    Ok(WorkloadReport {
        name: workload.name,
        request_file,
        result_file,
        warmup_samples,
        samples,
        summary,
    })
}

fn summarize(samples: &[Sample]) -> Summary {
    // CLI bounds guarantee at least one measured sample.
    let mut values: Vec<_> = samples.iter().map(|sample| sample.elapsed_ns).collect();
    values.sort_unstable();
    let percentile = |percent: usize| values[(values.len() * percent).div_ceil(100) - 1];
    Summary {
        minimum_ns: values[0],
        mean_ns: (values.iter().map(|value| u128::from(*value)).sum::<u128>()
            / values.len() as u128) as u64,
        p50_ns: percentile(50),
        p95_ns: percentile(95),
        maximum_ns: values[values.len() - 1],
        percentile_method: "nearest_rank",
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), Box<dyn Error>> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}
