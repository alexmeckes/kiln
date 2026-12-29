#!/usr/bin/env python3
"""Drive MobileCore through the exported Engine Embedding ABI on macOS with a scripted tape.

Runs `crates/engine_desktop/examples/mobile_embed_driver.rs`: prepare, attach a headless surface,
lifecycle, frames, touch, device loss and save/relaunch through the real `engine_host_*` functions,
then checks the development reports the tape snapshots (no error, a complete input trace, frozen
background ticks, exact restore; for a tape with a `faulted` snapshot, three recovered GPU losses,
a terminal fourth with exactly one `device_lost` fault carrying RESTART, and the save it wrote) and
the expected status of every step. `--release` runs the tape as a release build (`EhConfig.flags`
0) built with `mobile` alone, the store feature set (the lab and the D1 report are compiled out in
REL-5); `--expect-no-report` then asserts that `data/mobile-report.json` never appeared (D1). Other
runs build `mobile,lab`. Wasm
replay of the same reports is
`scripts/verify/check-mobile-replay.mjs OUT web/pkg`. This is the builders' inner loop and never
mobile-host evidence (docs/mobile-hosts.md, verification route 3).

Without --content it prepares the Arena fixture and exports it for macOS (needs target/debug/engine
and web/ built); with --content it uses any export's `resources/` directory. --output must be new.
The fixture it creates is torn down with `finish_proof`; reports and the run's data stay in OUT.
"""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof

ROOT = Path(__file__).resolve().parents[2]
APP = 'com.engine.mobilefixture'
LIFECYCLE = ('touched', 'background', 'frozen', 'resumed', 'saved', 'relaunched')
# A snapshot the tape takes after a deliberate fault: it carries the failure by design.
FAULTED = 'faulted'


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, cwd=ROOT, **kwargs)


def prepare_content(workdir):
    """Export the Arena fixture for macOS and return its Resources directory."""
    project = workdir / 'fixture'
    run(sys.executable, ROOT / 'scripts/dev/prepare-mobile-fixture.py', '--project', project)
    export = workdir / 'macos'
    run(
        ROOT / 'target/debug/engine', 'export', '--project', project, '--scene', 'scenes/main.scene.json',
        '--web', ROOT / 'web', '--target', 'macos', '--backend', 'native', '--app-id', APP,
        '--app-name', 'Mobile Fixture', '--output', export,
    )
    return export / 'Mobile Fixture.app/Contents/Resources'


def load(out, name):
    return json.loads((out / f'{name}.json').read_text())


def snapshot_names(tape):
    return [step['name'] for step in json.loads(tape.read_text())['steps'] if step.get('op') == 'snapshot']


def check_loss(reports, driver):
    """The device-loss tape: three recoveries, then a terminal fourth after saving."""
    problems = []
    resumed, faulted, relaunched = reports['resumed'], reports[FAULTED], reports['relaunched']
    if resumed['device_loss']['total'] != 3 or resumed['device_loss']['recoveries_in_window'] != 3:
        problems.append(f'resumed: expected three recovered losses, got {resumed["device_loss"]}')
    if 'device lost' not in str(faulted['error']) or faulted['device_loss']['total'] != 4:
        problems.append(f'faulted: expected the fourth loss to be terminal: {faulted["error"]}, {faulted["device_loss"]}')
    if faulted['renderer'] is not None:
        problems.append('faulted: devices were not released')
    faults = [c for c in driver['callbacks'] if c.get('callback') == 'fault']
    if [(c['code'], c['options']) for c in faults] != [('device_lost', 1)]:
        problems.append(f'expected exactly one device_lost fault with RESTART, got {faults}')
    if not (relaunched['loaded_save'] and relaunched['restored_checkpoint_hash'] == faulted['checkpoint_hash']):
        problems.append('the fault did not save the exact state first')
    return problems


def check(out, driver, names, expect_no_report=False):
    problems = []
    if not driver.get('passed'):
        bad = [s for s in driver['steps'] if not s['ok']]
        problems.append(f'steps with an unexpected status: {bad}')
    if expect_no_report and (out / 'data/mobile-report.json').exists():
        problems.append('a release build wrote data/mobile-report.json')
    reports = {name: load(out, name) for name in names if (out / f'{name}.json').exists()}
    for name in names:
        if name not in reports:
            problems.append(f'missing report {name}')
    for name, report in reports.items():
        if name != FAULTED and report.get('error') is not None:
            problems.append(f'{name}: error {report["error"]}')
        if report.get('trace_truncated') is not False:
            problems.append(f'{name}: the input trace is truncated')
        if report.get('abi') != 1:
            problems.append(f'{name}: not an ABI v1 report')
    # BETA-E5 decision 9: a clean tape reports zero presentation faults (at most 6 lines).
    for name, report in reports.items():
        faults = report.get('presentation_faults')
        if not isinstance(faults, list):
            problems.append(f'{name}: the report has no presentation_faults list')
        else:
            problems.extend(f'{name}: presentation fault {entry.get("kind")} {entry.get("id")} {entry.get("reason")}' for entry in faults)
    if problems:
        return problems[:6]
    if FAULTED in reports:
        return check_loss(reports, driver)
    if not set(LIFECYCLE) <= set(names):
        return problems
    touched, background, frozen = reports['touched'], reports['background'], reports['frozen']
    resumed, saved, relaunched = reports['resumed'], reports['saved'], reports['relaunched']
    if not (touched['action_samples'] > 0 and touched['touch_events'] >= 1):
        problems.append('the held touch produced no action samples')
    if (background['effective_state'] != 'background'
            or not touched['renderer_creations'] == background['renderer_creations'] == resumed['renderer_creations']):
        problems.append('background: the renderer was not kept')
    if frozen['tick'] != background['tick']:
        problems.append(f'background advanced the simulation: {background["tick"]} -> {frozen["tick"]}')
    if background['touch_events'] != touched['touch_events']:
        problems.append('a touch while BACKGROUND was counted')
    if not (resumed['tick'] > background['tick'] and resumed['focused'] and resumed['resumes'] > touched['resumes']):
        problems.append('resume did not admit devices and tick')
    if resumed['action_samples'] != background['action_samples']:
        problems.append('a held touch survived suspension')
    if not (relaunched['loaded_save'] and relaunched['restored_checkpoint_hash'] == saved['checkpoint_hash']):
        problems.append('relaunch did not restore the exact saved checkpoint')
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--tape', type=Path, required=True)
    parser.add_argument('--content', type=Path)
    parser.add_argument('--release', action='store_true', help='run as a release build: EhConfig.flags 0')
    parser.add_argument('--factory', choices=('arena', 'platform-mobile'), default='arena',
                        help="the driver's game factory: the bundled Arena or examples/platform-fixture-mobile")
    parser.add_argument('--expect-no-report', action='store_true',
                        help='assert that data/mobile-report.json never appeared (use with --release)')
    args = parser.parse_args()
    out = args.output.resolve()
    if out.exists():
        raise SystemExit('--output must be a new directory')
    workdir = None
    result = {'passed': False, 'scope': 'MobileCore through the exported ABI on macOS; not mobile-host evidence'}
    try:
        content = args.content
        if content is None:
            (ROOT / '.engine/scratch').mkdir(parents=True, exist_ok=True)
            workdir = Path(tempfile.mkdtemp(prefix='embed-fixture-', dir=ROOT / '.engine/scratch'))
            content = prepare_content(workdir)
        run(
            'cargo', 'run', '-p', 'engine_desktop', '--features', 'mobile' if args.release else 'mobile,lab', '--example', 'mobile_embed_driver',
            '--locked', '-j2', '--', '--content', content.resolve(), '--data-dir', out / 'data',
            '--tape', args.tape.resolve(), '--output', out, '--factory', args.factory,
            *(['--release'] if args.release else []),
        )
        driver = json.loads((out / 'embed-report.json').read_text())
        problems = check(out, driver, snapshot_names(args.tape), args.expect_no_report)
        result.update(passed=not problems, problems=problems, steps=len(driver['steps']),
                      callbacks=len(driver['callbacks']), release=args.release,
                      no_report=not (out / 'data/mobile-report.json').exists())
    except BaseException as error:
        result['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        if workdir is not None:
            result['storage'] = finish_proof(workdir / 'fixture')
            shutil.rmtree(workdir, ignore_errors=True)
        if out.exists():
            (out / 'check.json').write_text(json.dumps(result, indent=2) + '\n')
    if not result['passed']:
        raise SystemExit(json.dumps(result.get('problems') or result.get('error')))
    print(json.dumps(result))


if __name__ == '__main__':
    main()
