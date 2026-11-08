#!/usr/bin/env python3
"""Drive MobileCore through the exported Engine Embedding ABI on macOS with a scripted tape.

Runs `crates/engine_desktop/examples/mobile_embed_driver.rs`: prepare, attach a headless surface,
lifecycle, frames, touch and save/relaunch through the real `engine_host_*` functions, then checks
the development reports the tape snapshots (no error, a complete input trace, frozen background
ticks, exact restore) and the expected status of every step. Wasm replay of the same reports is
`scripts/check-mobile-replay.mjs OUT web/pkg`. This is the builders' inner loop and never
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
from build_storage import finish_proof

ROOT = Path(__file__).resolve().parents[1]
APP = 'com.engine.mobilefixture'
REPORTS = ('touched', 'background', 'frozen', 'resumed', 'saved', 'relaunched')


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, cwd=ROOT, **kwargs)


def prepare_content(workdir):
    """Export the Arena fixture for macOS and return its Resources directory."""
    project = workdir / 'fixture'
    run(sys.executable, ROOT / 'scripts/prepare-mobile-fixture.py', '--project', project)
    export = workdir / 'macos'
    run(
        ROOT / 'target/debug/engine', 'export', '--project', project, '--scene', 'scenes/main.scene.json',
        '--web', ROOT / 'web', '--target', 'macos', '--backend', 'native', '--app-id', APP,
        '--app-name', 'Mobile Fixture', '--output', export,
    )
    return export / 'Mobile Fixture.app/Contents/Resources'


def load(out, name):
    return json.loads((out / f'{name}.json').read_text())


def check(out, driver):
    problems = []
    if not driver.get('passed'):
        bad = [s for s in driver['steps'] if not s['ok']]
        problems.append(f'steps with an unexpected status: {bad}')
    reports = {name: load(out, name) for name in REPORTS if (out / f'{name}.json').exists()}
    for name in REPORTS:
        if name not in reports:
            problems.append(f'missing report {name}')
    for name, report in reports.items():
        if report.get('error') is not None:
            problems.append(f'{name}: error {report["error"]}')
        if report.get('trace_truncated') is not False:
            problems.append(f'{name}: the input trace is truncated')
        if report.get('abi') != 1:
            problems.append(f'{name}: not an ABI v1 report')
    if problems:
        return problems
    touched, background, frozen = reports['touched'], reports['background'], reports['frozen']
    resumed, saved, relaunched = reports['resumed'], reports['saved'], reports['relaunched']
    if not (touched['action_samples'] > 0 and touched['touch_events'] >= 1):
        problems.append('the held touch produced no action samples')
    if background['effective_state'] != 'background' or background['renderer'] is not None:
        problems.append('background: devices were not released')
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
            'cargo', 'run', '-p', 'engine_desktop', '--features', 'mobile', '--example', 'mobile_embed_driver',
            '--locked', '-j2', '--', '--content', content.resolve(), '--data-dir', out / 'data',
            '--tape', args.tape.resolve(), '--output', out,
        )
        driver = json.loads((out / 'embed-report.json').read_text())
        problems = check(out, driver)
        result.update(passed=not problems, problems=problems, steps=len(driver['steps']),
                      callbacks=len(driver['callbacks']))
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
