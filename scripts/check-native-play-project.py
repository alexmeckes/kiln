#!/usr/bin/env python3
"""Exercise native `engine play` on an independent game: no Wasm, warm caches, dev profile.

Scaffolds the existing counter starter (`engine new --template game`) and launches it
through `engine play` with input tapes: a cold release play, an unchanged relaunch,
an edited-source relaunch and a `--profile dev` launch, then an `engine export`
that must still build the release publication with Wasm. Requires macOS, an unlocked
GPU/audio desktop and a Rust toolchain; it needs no Chromium. Retains sources, logs,
reports, tapes and saves in the fresh output directory, records each launch's wall
time and cleans the fixture's owned build caches. Scripted controls do not establish
physical input, audible output or human playability.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
import time

from build_storage import finish_proof, require_build_space
from native_desktop import require_unlocked_desktop

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("desktop", ROOT / "scripts/check-desktop-export.py")
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
require = desktop.require

WASM_PHASES = {"wasm_build", "package_bindgen", "bindgen_and_staging"}
NATIVE_PHASES = {"dependency_resolution", "source_observation", "native_build", "application_identity"}
EDIT_FROM = 'counter.value += counter.speed * context.input.action("advance") * context.dt;'
EDIT_TO = 'counter.value += counter.speed * context.input.action("advance") * context.dt * 2.0;'
APP_ID = "dev.engine.en12.fixture"


SCENE = "scenes/main.scene.json"


def export_command(project, package):
    """The release export of the starter project (`--scene` is required by `engine export`)."""
    return ['export', '--project', project, '--scene', SCENE, '--web', ROOT / 'web', '--target', 'macos',
            '--backend', 'native', '--app-id', APP_ID, '--output', package]


def require_export_arguments(engine):
    """Fail fast if `export_command` omits an option that `engine export --help` lists as required."""
    help_text = desktop.run_owned([engine, 'export', '--help'], 60, stdout=subprocess.PIPE, text=True).stdout
    usage = next(line for line in help_text.splitlines() if line.startswith('Usage:'))
    required = {word for word in usage.split() if word.startswith('--')}
    missing = required - {str(word) for word in export_command('p', 'o')}
    require(not missing, f'The export command omits required options {sorted(missing)}')


def tape_hold(steps):
    return [{"op": "focus", "focused": True}, {"op": "key", "code": "ArrowRight", "down": True},
            *[{"op": "step"} for _ in range(steps)]]


SAVE_TAPE = [*tape_hold(6), {"op": "pause", "paused": True}, {"op": "save"}]
LOAD_TAPE = [{"op": "focus", "focused": True}, {"op": "load"}]


def counters(snapshot):
    """Every `my_game.counter@1` value anywhere in a complete runtime snapshot."""
    found = []

    def walk(node, under_counter=False):
        if isinstance(node, dict):
            if under_counter and isinstance(node.get("value"), (int, float)) and "speed" in node:
                found.append(node["value"])
            for key, child in node.items():
                walk(child, under_counter or key == "my_game.counter@1")
        elif isinstance(node, list):
            for child in node:
                walk(child, under_counter)

    walk(snapshot)
    return found


def last_counter(report):
    values = counters(report["trace"][-1]["state"]["snapshot"])
    require(len(values) == 1, f"Expected exactly one counter in the final snapshot: {values}")
    return values[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument('--check-arguments', action='store_true',
                        help='Only verify the export command carries every option `engine export` requires')
    args = parser.parse_args()
    if args.check_arguments:
        require_export_arguments(args.engine.resolve())
        print('export arguments ok')
        return 0
    if args.output is None:
        parser.error('--output is required')
    if platform.system() != 'Darwin':
        parser.error('Native play proof requires macOS')
    require_unlocked_desktop()
    output, engine = args.output.resolve(), args.engine.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = output / 'project'
    report = {'passed': False, 'launches': [],
              'scope': 'counter starter; macOS native window, scripted controls and save/relaunch through engine play. No physical input, audible output or Windows claim.'}

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Fixture cancelled')
    signal.signal(signal.SIGTERM, interrupted)

    def call(name, command):
        with (output / f'{name}.stdout.json').open('w') as stdout, (output / f'{name}.stderr.log').open('w') as stderr:
            started = time.monotonic()
            result = desktop.run_owned([engine, *command], 3600, stdout=stdout, stderr=stderr)
            wall = time.monotonic() - started
        envelope = json.loads((output / f'{name}.stdout.json').read_text())
        require(result.returncode == 0 and envelope.get('ok') is True, f'{name}: failed; inspect {name}.stderr.log')
        events = []
        for line in (output / f'{name}.stderr.log').read_text().splitlines():
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
        return envelope['result'], events, wall

    def play(name, tape, saves, *flags):
        """One `engine play` launch; returns the player report and the launch record."""
        require_unlocked_desktop()
        tape_path, report_path = output / f'{name}.tape.json', output / f'{name}.json'
        tape_path.write_text(json.dumps(tape), encoding='utf-8')
        result, events, wall = call(name, ['play', '--project', project, '--data-dir', saves,
                                           '--script', tape_path, '--report', report_path, *flags])
        player = json.loads(report_path.read_text())
        require(player['passed'] and player['frames'] > 0 and player['presented_frames'] > 0, f'{name}: player failed')
        require(not player['trace_truncated'] and player['last_save_error'] is None, f'{name}: save or trace error')
        phases = {event['phase'] for event in events if event.get('engine_progress')}
        require(not phases & WASM_PHASES, f'{name}: native play ran {sorted(phases & WASM_PHASES)}')
        require(NATIVE_PHASES <= phases, f'{name}: missing native phases {sorted(NATIVE_PHASES - phases)}')
        preparing = next(e for e in events if e.get('event') == 'play_preparing')
        started = next(e for e in events if e.get('event') == 'play_started')
        build = started['build']
        record = {'name': name, 'wall_s': round(wall, 1), 'build_profile': preparing['build_profile'],
                  'app_id': started['app_id'], 'phases': sorted(phases),
                  'worker_compiled_artifacts': build['worker']['cargo_output']['messages']['compiled_artifacts'],
                  'player_compiled_artifacts': build['player_cargo_output']['messages']['compiled_artifacts']}
        require(result['played'] and result['build_profile'] == preparing['build_profile'], f'{name}: bad result')
        report['launches'].append(record)
        return player, record

    try:
        require_export_arguments(engine)
        require_build_space(output)
        call('fixture', ['new', project, '--template', 'game'])
        saves = output / 'saves'

        # (a) Cold release play: no Wasm build, no publication, no build status.
        first, cold = play('cold-release', SAVE_TAPE, saves)
        require(cold['build_profile'] == 'release', 'Default profile is not release')
        engine_dir = project / '.engine'
        require(not (engine_dir / 'target/wasm32-unknown-unknown').exists(), 'Play compiled Wasm')
        require(not (engine_dir / 'builds').exists(), 'Play published a build')
        require(not list(engine_dir.glob('build-status*.json')), 'Play wrote build status')
        baseline = last_counter(first)
        require(baseline > 0, 'The held key did not advance the counter')

        # (b) Unchanged relaunch compiles nothing, and (e) restores the save exactly.
        second, warm = play('unchanged-release', LOAD_TAPE, saves)
        require(warm['worker_compiled_artifacts'] == 0 and warm['player_compiled_artifacts'] == 0,
                f'Unchanged relaunch compiled: {warm}')
        require(warm['app_id'] == cold['app_id'], 'Default app ID is not stable')
        saved = next(t['state']['snapshot'] for t in first['trace'] if t['operation']['op'] == 'save')
        loaded = next(t['state']['snapshot'] for t in second['trace'] if t['operation']['op'] == 'load')
        require(loaded == saved, 'Complete saved snapshot differs after relaunch and load')

        # (c) A one-line source edit relaunches and the report shows the new behavior.
        source = project / 'game/src/lib.rs'
        text = source.read_text()
        require(EDIT_FROM in text, 'The starter changed; update this check')
        source.write_text(text.replace(EDIT_FROM, EDIT_TO))
        edited, _ = play('edited-release', SAVE_TAPE, output / 'saves-edit')
        require(abs(last_counter(edited) - 2 * baseline) < 1e-6, 'Edited counter behavior is not in the report')

        # (d) The dev profile: its own caches and default app ID.
        # Its save directory is relative and goes through `..` (EI-459): play resolves it before building.
        relative_saves = Path(os.path.relpath(output, Path.cwd())) / '..' / output.name / 'saves-dev'
        dev_player, dev = play('dev', SAVE_TAPE, relative_saves, '--profile', 'dev')
        require(dev['build_profile'] == 'dev' and dev['app_id'] == f"{cold['app_id']}.dev", f'Dev launch: {dev}')
        require(abs(last_counter(dev_player) - last_counter(edited)) < 1e-6, 'Dev profile changed gameplay')
        require((engine_dir / 'target/debug').is_dir(), 'No dev worker cache')
        dev_players = list(engine_dir.glob('desktop-target/*/debug/engine-native'))
        require(dev_players, 'Dev player was not built under debug')
        # EI-458: the dev player keeps symbols; record its size against the 128 MiB release bound.
        # The starter's (about 77 MB) cannot reach that bound; export.rs's
        # dev_player_over_the_payload_bound_packages_and_release_refuses_it packages one over it.
        report['dev_player_bytes'] = dev_players[0].stat().st_size
        require(list(engine_dir.glob('desktop-target/*/release/engine-native')), 'Release player cache is missing')

        # (f) Export keeps building the release publication with Wasm.
        package = output / 'export'
        exported, _, wall = call('export', export_command(project, package))
        require(list((engine_dir / 'builds').glob('*/web/pkg/engine_web_bg.wasm')), 'Export built no Wasm publication')
        executable = package / exported['manifest']['executable']
        report['export'] = {'wall_s': round(wall, 1),
                            'native': desktop.native_save_relaunch(executable, output, APP_ID)}
        report['passed'] = True
    except (Exception, KeyboardInterrupt) as error:
        report['error'] = str(error)
    finally:
        if (project / 'engine.toml').is_file():
            report['storage'] = finish_proof(project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in report['storage']:
                report['passed'] = False
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json'),
                      'wall_s': {launch['name']: launch['wall_s'] for launch in report['launches']}}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
