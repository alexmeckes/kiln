//! Playtest report structs, pacing percentiles, Shannon action entropy,
//! unreachable-area aggregation, dominant-strategy/pacing warnings, and skill spread.

use super::cli::BotPolicyKind;
use super::config::ResolvedConfig;
use super::runner::EpisodeResult;
use super::{
    DOMINANT_ACTION_THRESHOLD, HEATMAP_TOP_CELLS, INSTANT_DEATH_TICKS, PASSIVE_WIN_THRESHOLD,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Episode Outcomes & Report Structures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeOutcomeKind {
    Win,
    Loss,
    Timeout,
    Fault,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PercentileStats {
    pub count: usize,
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub p90: f64,
    pub max: f64,
    pub mean: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutcomeSummary {
    pub wins: usize,
    pub losses: usize,
    pub timeouts: usize,
    pub faults: usize,
    pub win_rate: f64,
    pub loss_rate: f64,
    pub timeout_rate: f64,
    pub fault_rate: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HeatmapCell {
    pub cell: [i32; 2],
    pub visits: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UnreachableArea {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub label: String,
    pub position: [f32; 3],
    pub reach_radius: f64,
    pub min_distance_seen: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpatialReport {
    pub plane: String,
    pub cell_size: f64,
    pub visited_cells: usize,
    pub reference_cells: usize,
    pub coverage_ratio: f64,
    pub heatmap_top_cells: Vec<HeatmapCell>,
    pub unreachable_areas: Vec<UnreachableArea>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DominantStrategyWarning {
    pub action: String,
    pub share: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PacingWarning {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub details: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StrategyReport {
    pub action_frequencies: BTreeMap<String, f64>,
    pub winning_action_frequencies: BTreeMap<String, f64>,
    pub action_entropy: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dominant_strategy: Option<DominantStrategyWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReplaySpec {
    pub scene: String,
    pub policy: BotPolicyKind,
    pub seed: u64,
    pub max_ticks: u32,
    pub hold_ticks: u32,
    pub actions: Vec<String>,
    #[serde(flatten, default)]
    pub options: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutlierSeed {
    pub seed: u64,
    pub outcome: EpisodeOutcomeKind,
    pub ticks: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stall_ticks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
    pub replay: ReplaySpec,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OutlierSeeds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastest_win: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastest_death: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highest_score: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longest_stall: Option<OutlierSeed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_fault: Option<OutlierSeed>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PolicyPlaytestReport {
    /// Losses and timeouts are gameplay outcomes. Only execution faults fail a batch.
    #[serde(default)]
    pub passed: bool,
    pub scene: String,
    pub policy: BotPolicyKind,
    pub runs: usize,
    pub base_seed: u64,
    pub max_ticks: u32,
    pub hold_ticks: u32,
    pub execution_mode: String,
    pub workers_used: usize,
    pub actions_used: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_entity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub win_pointer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loss_pointer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_pointer: Option<String>,
    pub outcomes: OutcomeSummary,
    pub completion_ticks: Option<PercentileStats>,
    pub time_to_first_death: Option<PercentileStats>,
    pub survival_ticks: PercentileStats,
    pub score_stats: Option<PercentileStats>,
    pub spatial: SpatialReport,
    pub strategy: StrategyReport,
    pub pacing_warnings: Vec<PacingWarning>,
    pub outliers: OutlierSeeds,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillSpread {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_win_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_noop_win_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_survival_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_seek_vs_random_score_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_vs_random_coverage_delta: Option<f64>,
    pub purposeful_outperforms_random: bool,
    pub warnings: Vec<PacingWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ComparePlaytestReport {
    #[serde(default)]
    pub passed: bool,
    pub scene: String,
    pub policy: BotPolicyKind,
    pub runs_per_policy: usize,
    pub base_seed: u64,
    pub max_ticks: u32,
    pub execution_mode: String,
    pub workers_used: usize,
    pub policies: BTreeMap<String, PolicyPlaytestReport>,
    pub skill_spread: SkillSpread,
}

// ---------------------------------------------------------------------------
// Telemetry Aggregation & "Proxies for Fun" Heuristics
// ---------------------------------------------------------------------------

pub(super) fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

pub(super) fn percentile_stats(values: &[f64]) -> Option<PercentileStats> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let pct = |p: f64| -> f64 {
        if n == 1 {
            return sorted[0];
        }
        let pos = p * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let frac = pos - lo as f64;
        sorted[lo] + (sorted[hi] - sorted[lo]) * frac
    };
    let mean = sorted.iter().sum::<f64>() / n as f64;
    Some(PercentileStats {
        count: n,
        min: round4(sorted[0]),
        p25: round4(pct(0.25)),
        median: round4(pct(0.50)),
        p75: round4(pct(0.75)),
        p90: round4(pct(0.90)),
        max: round4(sorted[n - 1]),
        mean: round4(mean),
    })
}

/// Deterministic normalized Shannon entropy in `[0.0, 1.0]` over an action distribution.
pub(super) fn normalized_shannon_entropy(
    freq: &BTreeMap<String, f64>,
    action_space_size: usize,
) -> f64 {
    let k = action_space_size.max(freq.len());
    if k <= 1 || freq.is_empty() {
        return 0.0;
    }
    let mut h = 0.0f64;
    for &p in freq.values() {
        if p > 0.0 {
            h -= p * p.log2();
        }
    }
    let max_h = (k as f64).log2();
    if max_h <= 0.0 {
        0.0
    } else {
        round4((h / max_h).clamp(0.0, 1.0))
    }
}

pub(super) fn aggregate_policy_report(
    config: &ResolvedConfig,
    policy: BotPolicyKind,
    workers_used: usize,
    episodes: &[EpisodeResult],
) -> PolicyPlaytestReport {
    let runs = episodes.len();
    let runs_f = runs.max(1) as f64;

    let mut wins = 0usize;
    let mut losses = 0usize;
    let mut timeouts = 0usize;
    let mut faults = 0usize;

    let mut win_ticks: Vec<f64> = Vec::new();
    let mut death_ticks: Vec<f64> = Vec::new();
    let mut all_ticks: Vec<f64> = Vec::with_capacity(runs);
    let mut scores: Vec<f64> = Vec::new();

    let mut global_cells: BTreeMap<(i32, i32), u64> = BTreeMap::new();
    let mut global_target_min: Vec<f32> = vec![f32::INFINITY; config.reach_targets.len()];
    let mut total_actions: BTreeMap<String, u64> = BTreeMap::new();
    let mut winning_actions: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_action_sum: u64 = 0;
    let mut winning_action_sum: u64 = 0;

    let mut fastest_win: Option<&EpisodeResult> = None;
    let mut fastest_death: Option<&EpisodeResult> = None;
    let mut highest_score: Option<&EpisodeResult> = None;
    let mut longest_stall: Option<&EpisodeResult> = None;
    let mut first_fault: Option<&EpisodeResult> = None;

    for ep in episodes {
        all_ticks.push(f64::from(ep.ticks));
        if let Some(s) = ep.final_score {
            scores.push(s);
            if highest_score.is_none_or(|best| s > best.final_score.unwrap_or(f64::NEG_INFINITY)) {
                highest_score = Some(ep);
            }
        }
        if ep.longest_stall_ticks > 0
            && longest_stall.is_none_or(|best| ep.longest_stall_ticks > best.longest_stall_ticks)
        {
            longest_stall = Some(ep);
        }
        match ep.outcome {
            EpisodeOutcomeKind::Win => {
                wins += 1;
                win_ticks.push(f64::from(ep.ticks));
                if fastest_win.is_none_or(|best| ep.ticks < best.ticks) {
                    fastest_win = Some(ep);
                }
                for (a, &c) in &ep.action_ticks {
                    *winning_actions.entry(a.clone()).or_insert(0) += c;
                    winning_action_sum += c;
                }
            }
            EpisodeOutcomeKind::Loss => {
                losses += 1;
                death_ticks.push(f64::from(ep.ticks));
                if fastest_death.is_none_or(|best| ep.ticks < best.ticks) {
                    fastest_death = Some(ep);
                }
            }
            EpisodeOutcomeKind::Timeout => {
                timeouts += 1;
            }
            EpisodeOutcomeKind::Fault => {
                faults += 1;
                if first_fault.is_none() {
                    first_fault = Some(ep);
                }
            }
        }
        for (&cell, &cnt) in &ep.visited_cells {
            *global_cells.entry(cell).or_insert(0) += u64::from(cnt);
        }
        for (i, &d) in ep.target_min_dist.iter().enumerate() {
            if d < global_target_min[i] {
                global_target_min[i] = d;
            }
        }
        for (a, &c) in &ep.action_ticks {
            *total_actions.entry(a.clone()).or_insert(0) += c;
        }
        total_action_sum += ep.total_active_action_ticks;
    }

    let win_rate = round4(wins as f64 / runs_f);
    let loss_rate = round4(losses as f64 / runs_f);
    let timeout_rate = round4(timeouts as f64 / runs_f);
    let fault_rate = round4(faults as f64 / runs_f);

    let completion_ticks = percentile_stats(&win_ticks);
    let time_to_first_death = percentile_stats(&death_ticks);
    let survival_ticks = percentile_stats(&all_ticks).unwrap_or(PercentileStats {
        count: 0,
        min: 0.0,
        p25: 0.0,
        median: 0.0,
        p75: 0.0,
        p90: 0.0,
        max: 0.0,
        mean: 0.0,
    });
    let score_stats = percentile_stats(&scores);

    // Spatial report & unreachable areas
    let mut ranked_cells: Vec<((i32, i32), u64)> =
        global_cells.iter().map(|(&c, &v)| (c, v)).collect();
    ranked_cells.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let heatmap_top_cells = ranked_cells
        .into_iter()
        .take(HEATMAP_TOP_CELLS)
        .map(|((cx, cy), visits)| HeatmapCell {
            cell: [cx, cy],
            visits,
        })
        .collect();

    let mut unreachable_areas = Vec::new();
    for (idx, target) in config.reach_targets.iter().enumerate() {
        let min_d = global_target_min[idx];
        if !min_d.is_finite() || min_d > target.radius {
            unreachable_areas.push(UnreachableArea {
                entity_id: target.entity_id.clone(),
                label: target.label.clone(),
                position: target.position,
                reach_radius: round4(f64::from(target.radius)),
                min_distance_seen: min_d.is_finite().then(|| round4(f64::from(min_d))),
            });
        }
    }

    let visited_cells = global_cells.len();
    let coverage_ratio =
        round4((visited_cells as f64 / config.reference_cell_count.max(1) as f64).clamp(0.0, 1.0));
    let spatial = SpatialReport {
        plane: config.plane.as_str().to_owned(),
        cell_size: round4(f64::from(config.cell_size)),
        visited_cells,
        reference_cells: config.reference_cell_count,
        coverage_ratio,
        heatmap_top_cells,
        unreachable_areas,
    };

    // Action frequencies, Shannon entropy & dominant strategy detection
    let action_frequencies: BTreeMap<String, f64> = if total_action_sum > 0 {
        total_actions
            .iter()
            .map(|(k, &v)| (k.clone(), round4(v as f64 / total_action_sum as f64)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let winning_action_frequencies: BTreeMap<String, f64> = if winning_action_sum > 0 {
        winning_actions
            .iter()
            .map(|(k, &v)| (k.clone(), round4(v as f64 / winning_action_sum as f64)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let action_entropy = normalized_shannon_entropy(&action_frequencies, config.actions.len());

    let mut dominant_strategy = None;
    if policy == BotPolicyKind::Noop && win_rate > PASSIVE_WIN_THRESHOLD {
        dominant_strategy = Some(DominantStrategyWarning {
            action: "noop".into(),
            share: 1.0,
            reason: format!(
                "Passive noop policy won {:.1}% of runs (> {:.0}% threshold); game may complete without player input.",
                win_rate * 100.0,
                PASSIVE_WIN_THRESHOLD * 100.0
            ),
        });
    } else if wins > 0
        && config.actions.len() >= 2
        && let Some((top_action, &top_share)) = winning_action_frequencies
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
        && top_share > DOMINANT_ACTION_THRESHOLD
    {
        dominant_strategy = Some(DominantStrategyWarning {
            action: top_action.clone(),
            share: top_share,
            reason: format!(
                "Single action '{top_action}' accounted for {:.1}% of winning inputs (> {:.0}% threshold).",
                top_share * 100.0,
                DOMINANT_ACTION_THRESHOLD * 100.0
            ),
        });
    }

    // Pacing & balance warnings
    let mut pacing_warnings = Vec::new();
    if faults > 0 {
        pacing_warnings.push(PacingWarning {
            code: "runtime_faults".into(),
            severity: "error".into(),
            message: format!("{faults}/{runs} runs terminated with a runtime fault."),
            details: json!({ "faults": faults, "fault_rate": fault_rate }),
        });
    }
    if let Some(death) = &time_to_first_death
        && death.min < f64::from(INSTANT_DEATH_TICKS)
    {
        pacing_warnings.push(PacingWarning {
            code: "instant_death".into(),
            severity: "warning".into(),
            message: format!(
                "Fastest death occurred at tick {:.0} (< {INSTANT_DEATH_TICKS} ticks / 1s); check spawn safety or early hazard timing.",
                death.min
            ),
            details: json!({
                "min_death_ticks": death.min,
                "median_death_ticks": death.median,
                "threshold_ticks": INSTANT_DEATH_TICKS
            }),
        });
    }
    if wins > 0 && losses == 0 && faults == 0 {
        pacing_warnings.push(PacingWarning {
            code: "zero_tension".into(),
            severity: "warning".into(),
            message: format!(
                "Zero deaths across all {runs} runs ({wins} wins); difficulty or failure pressure may be too low."
            ),
            details: json!({ "wins": wins, "losses": losses }),
        });
    }
    if timeouts == runs && runs > 0 {
        pacing_warnings.push(PacingWarning {
            code: "all_timeout".into(),
            severity: "warning".into(),
            message: format!(
                "100% of runs ({runs}/{runs}) timed out at {} ticks without winning or losing.",
                config.max_ticks
            ),
            details: json!({ "max_ticks": config.max_ticks }),
        });
    }
    if let Some(dom) = &dominant_strategy {
        pacing_warnings.push(PacingWarning {
            code: if policy == BotPolicyKind::Noop {
                "passive_win".into()
            } else {
                "dominant_strategy".into()
            },
            severity: "warning".into(),
            message: dom.reason.clone(),
            details: json!({ "action": dom.action, "share": dom.share }),
        });
    }
    if !spatial.unreachable_areas.is_empty() {
        pacing_warnings.push(PacingWarning {
            code: "unreachable_areas".into(),
            severity: "warning".into(),
            message: format!(
                "{} authored target area(s) were never approached across all {runs} runs.",
                spatial.unreachable_areas.len()
            ),
            details: json!({
                "count": spatial.unreachable_areas.len(),
                "labels": spatial.unreachable_areas.iter().map(|u| &u.label).collect::<Vec<_>>()
            }),
        });
    }

    let action_names: Vec<String> = config.actions.iter().map(|a| a.name.clone()).collect();
    let to_outlier = |ep: &EpisodeResult, include_stall: bool| OutlierSeed {
        seed: ep.seed,
        outcome: ep.outcome,
        ticks: ep.ticks,
        score: ep.final_score.map(round4),
        stall_ticks: include_stall.then_some(ep.longest_stall_ticks),
        fault: ep.fault.clone(),
        replay: ReplaySpec {
            scene: config.scene_path.clone(),
            policy,
            seed: ep.seed,
            max_ticks: config.max_ticks,
            hold_ticks: config.hold_ticks,
            actions: action_names.clone(),
            options: config.replay_options.clone(),
        },
    };

    PolicyPlaytestReport {
        passed: faults == 0,
        scene: config.scene_path.clone(),
        policy,
        runs,
        base_seed: config.seeds.first().copied().unwrap_or(1),
        max_ticks: config.max_ticks,
        hold_ticks: config.hold_ticks,
        execution_mode: if config.serial || workers_used <= 1 {
            "serial".into()
        } else {
            "parallel".into()
        },
        workers_used,
        actions_used: action_names.clone(),
        player_entity: config.player_entity.clone(),
        win_pointer: config.win_pointer.clone(),
        loss_pointer: config.loss_pointer.clone(),
        score_pointer: config.score_pointer.clone(),
        outcomes: OutcomeSummary {
            wins,
            losses,
            timeouts,
            faults,
            win_rate,
            loss_rate,
            timeout_rate,
            fault_rate,
        },
        completion_ticks,
        time_to_first_death,
        survival_ticks,
        score_stats,
        spatial,
        strategy: StrategyReport {
            action_frequencies,
            winning_action_frequencies,
            action_entropy,
            dominant_strategy,
        },
        pacing_warnings,
        outliers: OutlierSeeds {
            fastest_win: fastest_win.map(|e| to_outlier(e, false)),
            fastest_death: fastest_death.map(|e| to_outlier(e, false)),
            highest_score: highest_score.map(|e| to_outlier(e, false)),
            longest_stall: longest_stall.map(|e| to_outlier(e, true)),
            first_fault: first_fault.map(|e| to_outlier(e, false)),
        },
    }
}

pub(super) fn compute_skill_spread(
    policies: &BTreeMap<String, PolicyPlaytestReport>,
) -> SkillSpread {
    let noop = policies.get("noop");
    let random = policies.get("random");
    let explore = policies.get("explore");
    let goal_seek = policies.get("goal_seek");

    let goal_seek_vs_random_win_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => Some(round4(g.outcomes.win_rate - r.outcomes.win_rate)),
        _ => None,
    };
    let goal_seek_vs_noop_win_delta = match (goal_seek, noop) {
        (Some(g), Some(n)) => Some(round4(g.outcomes.win_rate - n.outcomes.win_rate)),
        _ => None,
    };
    let goal_seek_vs_random_survival_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => Some(round4(g.survival_ticks.median - r.survival_ticks.median)),
        _ => None,
    };
    let goal_seek_vs_random_score_delta = match (goal_seek, random) {
        (Some(g), Some(r)) => match (&g.score_stats, &r.score_stats) {
            (Some(gs), Some(rs)) => Some(round4(gs.mean - rs.mean)),
            _ => None,
        },
        _ => None,
    };
    let explore_vs_random_coverage_delta = match (explore, random) {
        (Some(e), Some(r)) => Some(round4(e.spatial.coverage_ratio - r.spatial.coverage_ratio)),
        _ => None,
    };

    let purposeful_outperforms_random = goal_seek_vs_random_win_delta.is_some_and(|d| d > 0.05)
        || goal_seek_vs_random_score_delta.is_some_and(|d| d > 0.05)
        || goal_seek_vs_random_survival_delta.is_some_and(|d| d > 15.0)
        || (goal_seek.is_some()
            && random.is_some()
            && goal_seek.unwrap().outcomes.win_rate > 0.0
            && goal_seek
                .unwrap()
                .completion_ticks
                .as_ref()
                .zip(random.unwrap().completion_ticks.as_ref())
                .is_some_and(|(gt, rt)| gt.median + 5.0 < rt.median));

    let mut warnings = Vec::new();
    if let (Some(g), Some(r)) = (goal_seek, random)
        && !purposeful_outperforms_random
    {
        warnings.push(PacingWarning {
            code: "low_skill_spread".into(),
            severity: "warning".into(),
            message: format!(
                "Goal-seeking play (win_rate={:.2}, median_survival={:.0}) did not meaningfully outperform random mashing (win_rate={:.2}, median_survival={:.0}).",
                g.outcomes.win_rate,
                g.survival_ticks.median,
                r.outcomes.win_rate,
                r.survival_ticks.median
            ),
            details: json!({
                "goal_seek_win_rate": g.outcomes.win_rate,
                "random_win_rate": r.outcomes.win_rate,
                "win_delta": goal_seek_vs_random_win_delta,
                "score_delta": goal_seek_vs_random_score_delta,
                "survival_delta": goal_seek_vs_random_survival_delta
            }),
        });
    }
    if let Some(n) = noop
        && n.outcomes.win_rate > PASSIVE_WIN_THRESHOLD
    {
        warnings.push(PacingWarning {
            code: "passive_win".into(),
            severity: "warning".into(),
            message: format!(
                "Noop baseline won {:.1}% of runs; passive players can win without engaging.",
                n.outcomes.win_rate * 100.0
            ),
            details: json!({ "noop_win_rate": n.outcomes.win_rate }),
        });
    }

    SkillSpread {
        goal_seek_vs_random_win_delta,
        goal_seek_vs_noop_win_delta,
        goal_seek_vs_random_survival_delta,
        goal_seek_vs_random_score_delta,
        explore_vs_random_coverage_delta,
        purposeful_outperforms_random,
        warnings,
    }
}
