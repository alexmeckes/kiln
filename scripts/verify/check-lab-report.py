#!/usr/bin/env python3
"""Check a pulled lab report directory (SPK-2; Python 3.9, standard library only).

    check-lab-report.py REPORT_DIR [--expect-complete] [--expect-mode M]
                        [--replay-pkg web/pkg --export EXPORT_DIR]

Validates `REPORT_DIR/report.json` against scripts/device-lab/schemas/lab-report-1.json, then the
rules a schema cannot state: the histogram counts add up to `frames.count`, percentiles are
ordered, `ticks.expected` is round(60 * active_s), phase statistics are consistent and
`world_validation_share` matches them, a native Android or iOS host reports its process start
(both platforms provide it, so null there is a failed read), the series line up, the lifecycle log is monotonic with no
background ticks, touch samples are bounded, checkpoints are on 600-tick marks, and `frames.bin`
(when the run finished) holds start-to-start intervals (each `interval_us` is the time since the
previous record's start, flag bits 0-3 only) and reproduces the report's frame count and
nearest-rank percentiles. A refused request is a complete report with `error` set, a `fault`
event and no frame, so it has no `frames.bin`. With
--replay-pkg it replays `full-report.json` through the matching Wasm package
(scripts/device-lab/replay_report.mjs) and requires exact checkpoint and snapshot parity.

Prints one summary line per section and exits 1 on any problem. A measurement the spike judges
elsewhere (frame times, discards, touch latency) is printed, not failed.
--expect-complete: the last report, no error. --expect-mode M: the run's mode. A report with
`error` set must carry a `fault` lifecycle event.
"""
import argparse
import json
import math
from pathlib import Path
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE / 'device-lab'))
import lab_request as L  # noqa: E402

MAX_REPORT_BYTES = 4 * 1024 * 1024
RING_FRAMES = 36000
RECORD = struct.Struct('<QIHH11II')
WARMUP_S = 10
THERMAL = {'athermal': {'none', 'light', 'moderate', 'severe', 'critical', 'emergency', 'shutdown'},
           'nsprocessinfo': {'nominal', 'fair', 'serious', 'critical'}, 'none': set()}
THERMAL_ORDER = ['none', 'nominal', 'light', 'fair', 'moderate', 'serious', 'severe', 'critical', 'emergency', 'shutdown']
PHASE_NAMES = ['tick.total'] + [f'phase.{n}' for n in ('input_admission', 'time_domains', 'deferred_commands', 'runtime_jobs', 'world_validation', 'restore_validation', 'presentation')]


def round_half_up(value):
    return int(math.floor(value + 0.5))


def nearest_rank(sorted_values, percent):
    return sorted_values[max(1, -(-len(sorted_values) * percent // 100)) - 1]


class Check:
    def __init__(self):
        self.problems = []

    def need(self, condition, message):
        if not condition:
            self.problems.append(message)
        return condition

    def section(self, name, summary):
        print(f'{name}: {summary}')


def frames_section(c, report):
    frames = report['frames']
    edges, counts = frames['histogram_ms']['edges'], frames['histogram_ms']['counts']
    c.need(len(edges) == len(counts), 'frames.histogram_ms: edges and counts differ in length')
    c.need(edges and edges[0] == 0 and all(a < b for a, b in zip(edges, edges[1:])), 'frames.histogram_ms.edges must start at 0 and increase')
    c.need(sum(counts) == frames['count'], f'frames.histogram_ms.counts add up to {sum(counts)}, not frames.count {frames["count"]}')
    i = frames['interval_ms']
    c.need(i['p50'] <= i['p95'] <= i['p99'] <= i['max'], f'frames.interval_ms is not ordered: {i}')
    over_100 = sum(n for edge, n in zip(edges, counts) if edge >= 100)
    c.need(frames['stalls_over_100ms'] <= over_100, f'frames.stalls_over_100ms {frames["stalls_over_100ms"]} exceeds the histogram bins from 100 ms ({over_100})')
    if frames['count']:
        threshold = 2 * frames['target_ms'] - 0.05
        above = sum(n for edge, n in zip(edges, counts) if edge >= threshold) / frames['count']
        c.need(frames['share_over_2x_target'] <= above + 1e-9, f'frames.share_over_2x_target {frames["share_over_2x_target"]} exceeds the histogram share {above:.6f}')
    c.section('frames', f'count={frames["count"]} p50={i["p50"]} p95={i["p95"]} p99={i["p99"]} max={i["max"]} ms, stalls_over_100ms={frames["stalls_over_100ms"]}, '
              f'share_over_2x_target={frames["share_over_2x_target"]:.4f}, target {frames["target_ms"]} ms, warm-up {frames["warmup_excluded_s"]} s excluded, '
              f'skipped={frames.get("skipped", 0)} pacing={report["host"].get("pacing", "auto")}')


def ticks_section(c, report):
    ticks, clock = report['ticks'], report['clock']
    c.need(ticks['expected'] == round_half_up(60 * clock['active_s']), f'ticks.expected {ticks["expected"]} is not round(60 * active_s {clock["active_s"]})')
    c.need(clock['active_s'] <= clock['elapsed_s'] + 0.001, f'clock.active_s {clock["active_s"]} exceeds elapsed_s {clock["elapsed_s"]}')
    c.need(ticks['overload_discards'] > 0 or ticks['discarded_ms'] == 0, 'ticks.discarded_ms is set without any discard')
    c.need(ticks['overload_discards'] == 0 or ticks['discarded_ms'] > 0, 'ticks.overload_discards without discarded time')
    start = clock['run_started_ms_since_process_start']
    platform = report['device']['os'].split(' ', 1)[0]
    if report['host']['kind'] == 'native' and platform in ('Android', 'iOS'):
        c.need(start is not None, f'clock.run_started_ms_since_process_start is null, but a native {platform} host can always read its process start')
    c.section('ticks', f'completed={ticks["completed"]} expected={ticks["expected"]} (delta {ticks["completed"] - ticks["expected"]}) overload_discards={ticks["overload_discards"]} '
              f'discarded_ms={ticks["discarded_ms"]} active_s={clock["active_s"]} elapsed_s={clock["elapsed_s"]} run_started_ms_since_process_start={start}')


def phases_section(c, report):
    phases = report['phases_ms']
    for name, s in phases.items():
        if s['count'] == 0:
            c.need(all(s[k] == 0 for k in s), f'phases_ms.{name}: statistics without samples')
        else:
            c.need(s['min_ms'] <= s['median_ms'] <= s['p95_ms'] <= s['max_ms'], f'phases_ms.{name}: not ordered {s}')
            c.need(s['total_ms'] >= s['max_ms'] - 1e-6 and s['total_ms'] <= s['count'] * s['max_ms'] + 1e-6, f'phases_ms.{name}: total_ms outside [max, count * max]')
    tick = phases['tick.total']
    for name in PHASE_NAMES[1:]:
        c.need(phases[name]['count'] <= tick['count'], f'phases_ms.{name} has more samples than tick.total')
    c.need(tick['count'] == report['ticks']['completed'] or report['error'] is not None, f'phases_ms.tick.total.count {tick["count"]} differs from ticks.completed {report["ticks"]["completed"]}')
    validation = phases['phase.world_validation']['total_ms'] + phases['phase.restore_validation']['total_ms']
    expected = validation / tick['total_ms'] if tick['total_ms'] > 0 else 0
    c.need(abs(report['world_validation_share'] - expected) <= 1e-6, f'world_validation_share {report["world_validation_share"]} != {expected:.9f} from the phase totals')
    host = ' '.join(f'{n}.p95={phases[n]["p95_ms"]}' for n in ('host.ui', 'host.upload', 'host.render', 'host.frame'))
    c.section('phases', f'tick.total count={tick["count"]} median={tick["median_ms"]} p95={tick["p95_ms"]} max={tick["max_ms"]} ms, world_validation_share={report["world_validation_share"]:.4f}, {host}')


def series_section(c, report):
    series, device = report['series'], report['device']
    t = series['t_s']
    c.need(all(a < b for a, b in zip(t, t[1:])), 'series.t_s must increase')
    c.need(len(series['memory_mb']) == len(t), 'series.memory_mb and t_s differ in length')
    thermal = series['thermal']
    api = device['thermal_api']
    if api == 'none':
        c.need(not thermal, 'series.thermal has values although device.thermal_api is none')
    else:
        c.need(len(thermal) == len(t), 'series.thermal and t_s differ in length')
        c.need(all(v is None or v in THERMAL[api] for v in thermal), f'series.thermal has names outside the {api} vocabulary')
    memory = [m for m in series['memory_mb'] if m is not None]
    seen = [v for v in thermal if v is not None]
    worst = max(seen, key=THERMAL_ORDER.index) if seen else None
    c.section('series', f'{len(t)} samples, memory {series["memory_kind"]} peak={max(memory) if memory else None} MB, thermal api={api} max={worst}, battery samples={len(series["battery_pct"])}')


def lifecycle_section(c, report):
    events = report['lifecycle']
    times = [e['t_ms'] for e in events]
    c.need(times == sorted(times), 'lifecycle.t_ms must not decrease')
    names = [e['event'] for e in events]
    c.need(bool(events) and names[0] == 'launched', 'lifecycle must start with launched')
    if report['complete'] and report['error'] is None:
        c.need(names[-1:] == ['run_complete'], 'a completed run ends with run_complete')
    if report['error'] is not None:
        c.need('fault' in names, 'a report with an error needs a fault lifecycle event')
    background, pending = 0, None
    for event in events:
        if event['event'] == 'suspended':
            pending = event['tick']
        elif event['event'] == 'resumed' and pending is not None:
            c.need(event['tick'] >= pending, 'resumed tick is before suspended tick')
            background += event['tick'] - pending
            pending = None
    c.need(background == 0, f'{background} simulation ticks ran between suspend and resume (must be 0)')
    ticks = [e['tick'] for e in events]
    c.need(ticks == sorted(ticks), 'lifecycle ticks must not decrease')
    c.section('lifecycle', f'{len(events)} events ({", ".join(names[:12])}{"..." if len(names) > 12 else ""}), background_ticks={background}, saves={len(report["saves"])}')


def touch_section(c, report):
    touch = report['touch_to_tick_ms']
    c.need(touch['p50'] <= touch['p95'] <= touch['max'], f'touch_to_tick_ms is not ordered: {touch}')
    c.need(len(touch['samples']) == min(touch['count'], 4096), f'touch_to_tick_ms has {len(touch["samples"])} samples for count {touch["count"]}')
    c.need(all(s <= touch['max'] + 1e-9 for s in touch['samples']), 'touch sample above max')
    c.section('touch', f'count={touch["count"]} p50={touch["p50"]} p95={touch["p95"]} max={touch["max"]} ms')


def log_section(c, report):
    checkpoints, overlay = report['checkpoints'], report['overlay']
    ticks = [e['tick'] for e in checkpoints]
    c.need(ticks == sorted(set(ticks)) and all(t % 600 == 0 and t > 0 for t in ticks), 'checkpoints must be increasing multiples of 600 ticks')
    for index, show in enumerate(overlay, 1):
        c.need(show['show'] == index, f'overlay[{index - 1}].show must be {index}')
        c.need(show['dismissed_t_ms'] is None or show['dismissed_t_ms'] >= show['t_ms'], f'overlay show {index} was dismissed before it was shown')
    rewards = sorted({s['reward_callbacks'] for s in overlay})
    c.section('log', f'checkpoints={len(checkpoints)}, overlay shows={len(overlay)} rewards_per_show={rewards or "-"} platform entries={len(report["platform"])}')


def frames_bin_section(c, report, directory):
    path = directory / 'frames.bin'
    if not path.exists():
        # A refused request (spikes.md §3.1) ends the launch before a frame and writes no frames.bin.
        refused = report['error'] is not None and not any(e['event'] == 'first_frame' for e in report['lifecycle'])
        c.need(not report['complete'] or refused, 'frames.bin is missing from a complete run that presented frames')
        c.section('frames.bin', 'absent (run not complete)' if not report['complete'] else 'absent (refused or failed before the first frame)')
        return
    data = path.read_bytes()
    c.need(len(data) % 64 == 0 and len(data) <= RING_FRAMES * 64, f'frames.bin is {len(data)} bytes (a multiple of 64, at most {RING_FRAMES * 64})')
    records = [RECORD.unpack_from(data, o) for o in range(0, len(data) - len(data) % 64, 64)]
    starts = [r[0] for r in records]
    c.need(starts == sorted(starts), 'frames.bin records must be in time order')
    c.need(all(r[3] & ~0xF == 0 for r in records), 'frames.bin has flag bits above 3 (spikes.md §3.6 defines bits 0-3)')
    # spikes.md §3.3: the interval is the time between consecutive presented-frame starts, with
    # nothing subtracted. A record's interval runs from the previous record, which is the previous
    # presented frame: a callback the pacer or the host skips writes no record (EN-34).
    off = [i for i in range(1, len(records)) if records[i][1] > 0 and records[i][1] != (starts[i] - starts[i - 1]) // 1000]
    c.need(not off, f'{len(off)} frames.bin intervals are not start-to-start (first: record {off[0] if off else 0}, interval_us '
           f'{records[off[0]][1] if off else 0}, start delta {(starts[off[0]] - starts[off[0] - 1]) // 1000 if off else 0} us)')
    note = f'{len(records)} records'
    interactive = next((e['t_ms'] for e in report['lifecycle'] if e['event'] == 'interactive'), None)
    if interactive is not None and len(records) < RING_FRAMES and report['complete']:
        # The report rounds `interactive` to a microsecond; a frame within it of the cut-off may fall either side.
        low = (interactive + WARMUP_S * 1000) * 1e6 - 1000
        high = low + 2000
        counted = sorted(r[1] for r in records if r[1] > 0 and r[0] >= high)
        edge = [r for r in records if r[1] > 0 and low <= r[0] < high]
        n = report['frames']['count']
        c.need(len(counted) <= n <= len(counted) + len(edge), f'frames.bin has {len(counted)} counted intervals, the report {n}')
        if len(counted) == n and n:
            for percent, key in ((50, 'p50'), (95, 'p95'), (99, 'p99')):
                got = nearest_rank(counted, percent) / 1000
                c.need(abs(got - report['frames']['interval_ms'][key]) <= 0.0015, f'frames.bin {key} {got} ms differs from the report {report["frames"]["interval_ms"][key]}')
            c.need(abs(counted[-1] / 1000 - report['frames']['interval_ms']['max']) <= 0.0015, 'frames.bin max differs from the report')
            c.need(sum(1 for v in counted if v > 100000) == report['frames']['stalls_over_100ms'], 'frames.bin stalls differ from the report')
        note += f', counted intervals {len(counted)} match frames.count {n}' if len(counted) == n else ', replayed the report from the ring (edge frames excluded)'
    elif len(records) >= RING_FRAMES:
        note += ' (ring wrapped: percentiles not recomputed)'
    c.section('frames.bin', note)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--expect-complete', action='store_true')
    parser.add_argument('--expect-mode', choices=('play', 'soak', 'headless_profile', 'fault'))
    parser.add_argument('--replay-pkg', type=Path, help='web/pkg built from the same engine')
    parser.add_argument('--export', type=Path, help='the export directory (resources/player/scene.json) of the app that produced the report')
    args = parser.parse_args(argv)
    c = Check()
    path = args.directory / 'report.json'
    if not path.is_file():
        print(f'check-lab-report: {path} is missing', file=sys.stderr)
        return 1
    size = path.stat().st_size
    try:
        report = json.loads(path.read_text())
    except ValueError as error:
        print(f'check-lab-report: {path} is not JSON: {error}', file=sys.stderr)
        return 1
    schema = L.report_problems(report)
    c.need(size <= MAX_REPORT_BYTES, f'report.json is {size} bytes (at most {MAX_REPORT_BYTES})')
    c.section('schema', f'{"ok" if not schema else str(len(schema)) + " problems"} (engine.lab-report@1, {size} bytes)')
    c.problems.extend(schema[:20])
    if not schema:
        b, d, h = report['build'], report['device'], report['host']
        c.section('run', f'{report["run_id"]} mode={report["mode"]} complete={report["complete"]} error={report["error"]}')
        c.section('build', f'{b["app_id"]} {b["version"]} simulation_identity={b["simulation_identity"][:16]} binary_sha256={(b["binary_sha256"] or "null")[:16]} lab={b["lab"]}')
        c.section('device', f'{d["model"]} / {d["os"]} / gpu {d["gpu"]} / page_size {d["page_size"]} / thermal_api {d["thermal_api"]}; host {h["kind"]} render_scale={h["render_scale"]} applied={h["render_scale_applied"]}')
        if args.expect_complete:
            c.need(report['complete'] and report['error'] is None, f'expected a complete run without error, got complete={report["complete"]} error={report["error"]}')
        if args.expect_mode:
            c.need(report['mode'] == args.expect_mode, f'expected mode {args.expect_mode}, got {report["mode"]}')
        for section in (frames_section, ticks_section, phases_section, series_section, lifecycle_section, touch_section, log_section):
            section(c, report)
        frames_bin_section(c, report, args.directory)
        full = args.directory / 'full-report.json'
        if report['complete'] and report['error'] is None:
            c.need(full.is_file(), 'full-report.json is missing from a run that completed')
        c.section('full-report', f'{full.stat().st_size} bytes' if full.is_file() else 'absent')
        if args.replay_pkg or args.export:
            if not (args.replay_pkg and args.export):
                c.problems.append('--replay-pkg and --export go together')
            elif full.is_file():
                result = subprocess.run(['node', str(HERE / 'device-lab/replay_report.mjs'), str(args.export), str(args.replay_pkg), str(full)],
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                c.need(result.returncode == 0, 'replay parity failed:\n' + result.stdout.strip())
                c.section('replay', result.stdout.strip().splitlines()[-1] if result.returncode == 0 and result.stdout.strip() else f'exit {result.returncode}')
            else:
                c.problems.append('replay needs full-report.json')
    if c.problems:
        print(f'result: FAILED ({len(c.problems)} problems)')
        for problem in c.problems:
            print(f'  - {problem}')
        return 1
    print('result: ok')
    return 0


if __name__ == '__main__':
    sys.exit(main())
