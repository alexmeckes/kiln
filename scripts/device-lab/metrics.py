"""Acceptance metrics from lab reports (SPK-3; Python 3.9, standard library only, importable).

    case_metrics(case_id, report, extra) -> {metric: value}   exactly the spikes.md section 4 names
    thresholds_for(device_class, case_id) -> {metric: threshold}   the host-viability defaults
    evaluate(case_id, metrics, thresholds) -> 'passed' | 'failed'

`report` is a pulled `engine.lab-report@1` (the soak, play or headless_profile run of the case);
`extra` carries what only the driver can see:

    DL-LAUNCH        launch_reports: the reports of the five launches after force-stop
                     (`report` is the first launch, after a clear or fresh install)
    DL-PERF-SOAK-10  battery: [{t_s, level}] samples; thermal_status: [int] Android thermalservice
                     statuses 0..6 (used only when the device reports `thermal_api: none`)
    DL-LIFE          crashes (int), restore_exact (bool)
    DL-STORE         reached_gameplay (bool)
    DL-OVERLAY       crashes (int)

The defaults are `acceptance.HOST_VIABILITY` (spikes.md section 4: the class budgets with the spike's
three differences), the table a `channel: "lab"` spike record is held to. A metric that cannot be
derived is left out of the result, never guessed: a case that needs it then cannot pass.
"""
from pathlib import Path
import statistics
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import acceptance  # noqa: E402

# `dumpsys thermalservice` statuses (android.os.PowerManager.THERMAL_STATUS_*) in the report's vocabulary.
ANDROID_STATUS_NAMES = ('none', 'light', 'moderate', 'severe', 'critical', 'emergency', 'shutdown')


def _ios(report):
    return str(report['device']['os']).startswith('iOS')


def _thermal_order(report):
    return list(acceptance.IOS_THERMAL) if _ios(report) else list(acceptance.ANDROID_THERMAL)


def _round(value, digits=3):
    return round(value, digits)


def interactive_s(report):
    """Seconds from process start to the `interactive` event, or None when either is unknown."""
    start = report['clock']['run_started_ms_since_process_start']
    event = next((e['t_ms'] for e in report['lifecycle'] if e['event'] == 'interactive'), None)
    if start is None or event is None:
        return None
    return (start + event) / 1000.0


def background_ticks(report):
    """Simulation ticks that ran between a `suspended` and the next `resumed` event, summed."""
    total, pending = 0, None
    for event in report['lifecycle']:
        if event['event'] == 'suspended':
            pending = event['tick']
        elif event['event'] == 'resumed' and pending is not None:
            total += event['tick'] - pending
            pending = None
    return total


def thermal_max(report, thermal_status=None):
    """The hottest state seen, in the acceptance vocabulary (Android upper case, iOS lower case), or None."""
    order = _thermal_order(report)
    if report['device']['thermal_api'] != 'none':
        seen = [v for v in report['series']['thermal'] if v is not None]
        names = [(v.upper() if not _ios(report) else v) for v in seen]
    else:
        names = [ANDROID_STATUS_NAMES[s].upper() for s in (thermal_status or []) if isinstance(s, int) and 0 <= s < len(ANDROID_STATUS_NAMES)]
    names = [n for n in names if n in order]
    return max(names, key=order.index) if names else None


def battery_pct_per_10min(samples):
    """Battery levels dropped per 10 minutes over the samples, or None with fewer than two or no elapsed time."""
    points = [(s['t_s'], s['level']) for s in samples or [] if s.get('level') is not None]
    if len(points) < 2 or points[-1][0] <= points[0][0]:
        return None
    (t0, l0), (t1, l1) = points[0], points[-1]
    return _round((l0 - l1) / (t1 - t0) * 600.0)


def _launch(report, extra):
    metrics = {}
    first = interactive_s(report)
    if first is not None:
        metrics['first_launch_s'] = _round(first)
    times = [interactive_s(r) for r in extra.get('launch_reports', [])]
    if times and all(t is not None for t in times):
        metrics['cold_start_s'] = _round(statistics.median(times))
    if extra.get('wasm_instantiate_s') is not None:
        metrics['wasm_instantiate_s'] = extra['wasm_instantiate_s']
    return metrics


def _soak(report, extra):
    frames, ticks = report['frames'], report['ticks']
    metrics = {'frame_p95_ms': frames['interval_ms']['p95'], 'stalls_over_100ms': frames['stalls_over_100ms'],
               'share_over_2x_target': _round(frames['share_over_2x_target'], 6), 'ticks_completed': ticks['completed'],
               'ticks_expected': ticks['expected'], 'overload_discards': ticks['overload_discards']}
    memory = [m for m in report['series']['memory_mb'] if m is not None]
    if memory:
        metrics['memory_peak_mb'] = _round(max(memory))
    hottest = thermal_max(report, extra.get('thermal_status'))
    if hottest is not None:
        metrics['thermal_max'] = hottest
    battery = battery_pct_per_10min(extra.get('battery'))
    if battery is not None:
        metrics['battery_pct_per_10min'] = battery
    if extra.get('context_losses') is not None:
        metrics['context_losses'] = extra['context_losses']
    return metrics


def _headless(report, extra):
    headless = report.get('headless')
    stats = (headless or {}).get('statistics', {}).get('tick.total')
    if stats is None:
        return {}
    return {'tick_p95_ms': _round(stats['p95_ms'], 4), 'world_validation_share': _round(report['world_validation_share'], 6)}


def _life(report, extra):
    metrics = {'faults': sum(1 for e in report['lifecycle'] if e['event'] == 'fault'), 'background_ticks': background_ticks(report)}
    for name in ('crashes', 'restore_exact'):
        if extra.get(name) is not None:
            metrics[name] = extra[name]
    return metrics


def _touch(report, extra):
    return {'touch_to_tick_p95_ms': report['touch_to_tick_ms']['p95']}


def _store(report, extra):
    return {'reached_gameplay': bool(extra['reached_gameplay'])} if extra.get('reached_gameplay') is not None else {}


def _overlay(report, extra):
    shows = report['overlay']
    metrics = {}
    if extra.get('crashes') is not None:
        metrics['crashes'] = extra['crashes']
    if shows:
        metrics['renders_after_dismiss'] = all(s['frames_after_dismiss'] > 0 for s in shows)
        rewards = {s['reward_callbacks'] for s in shows}
        if len(rewards) == 1:
            metrics['rewards_per_show'] = rewards.pop()
    return metrics


CASES = {'DL-LAUNCH': _launch, 'DL-PERF-SOAK-10': _soak, 'DL-HEADLESS': _headless, 'DL-LIFE': _life,
         'DL-TOUCH': _touch, 'DL-STORE': _store, 'DL-OVERLAY': _overlay}


def case_metrics(case_id, report, extra=None):
    """The metrics of one acceptance case, named as spikes.md section 4 names them."""
    if case_id not in CASES:
        raise ValueError(f'{case_id} is not a spike case ({", ".join(CASES)})')
    return CASES[case_id](report, extra or {})


# -- thresholds and judgment -----------------------------------------------------------------

def rules_for(device_class, case_id, host='native'):
    """{metric: Rule} the host-viability table holds for a class and case (WebView-only metrics only for WebView hosts)."""
    if device_class not in acceptance.CLASSES:
        raise ValueError(f'unknown device class {device_class!r} (one of {", ".join(acceptance.CLASSES)})')
    rules = acceptance.HOST_VIABILITY[device_class].get(case_id, {})
    if host == 'native':
        rules = {name: rule for name, rule in rules.items() if name not in acceptance._WEBVIEW_ONLY}
    return rules


def thresholds_for(device_class, case_id, host='native'):
    """{metric: threshold} of the metrics the case judges or flags; recorded-only metrics have none."""
    return {name: rule.value for name, rule in rules_for(device_class, case_id, host).items() if rule.kind != 'recorded'}


def _class_of(case_id, thresholds):
    """A class whose rules fit `thresholds` when the caller names none: the thermal vocabulary tells iOS from Android."""
    thermal = thresholds.get('thermal_max')
    return 'iphone' if thermal in acceptance.IOS_THERMAL else 'mid_android'


def problems(case_id, metrics, thresholds, device_class=None):
    """Why `metrics` fail `thresholds` for the case (empty when they hold). A soft limit is flagged elsewhere, not failed."""
    cls = device_class or _class_of(case_id, thresholds)
    rules = rules_for(cls, case_id)
    found = []
    for name, rule in rules.items():
        if rule.kind not in acceptance.JUDGED or name not in thresholds:
            continue
        if name not in metrics:
            found.append(f'{name}: no value')
            continue
        problem = acceptance._metric_problem(rule, thresholds[name], metrics[name], metrics, cls)
        if problem:
            found.append(f'{name}: {problem}')
    return found


def evaluate(case_id, metrics, thresholds, device_class=None):
    """'passed' when every judged metric with a threshold holds, else 'failed'."""
    return 'failed' if problems(case_id, metrics, thresholds, device_class) else 'passed'
