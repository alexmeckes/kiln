#!/usr/bin/env python3
"""Upgrade rehearsal on Android (MH-07): saves across updates on the winit development APK.

Copies a real game into a scratch project (`progress_upgrade_fixture`) and exports one
development APK per phase from it, so every phase is signed with the project's one development
key and installs over the last without uninstalling:

- A: progress schema 1. 12 s ACTIVE, then HOME. Passes on `files/saves/mobile-host.json`, read
  with `run-as` and polled up to 10 s: `last_exit` `background_saved` and `generations.progress`
  at least 1. A report read in BACKGROUND is never the durability evidence (the dev route reports
  a finished job only at the first frame after resume). The saves are copied to `OUT/a-saves/`.
- B: schema 2, exported with `--restore progress_only`, installed over A: `saves.path` progress,
  `schema_from` 1, `schema_to` 2, `previous_exit` `background_saved`, no fault, the
  `preparation_hash` of the CLI's `progress prepare` on A's `auto` bytes in B's project, and
  `superseded/<A's build>/` only after B's first save job.
- C: B without `--restore` and with one entity label changed: no fault, and `saves.path` exact,
  or progress with `exact_incompatible` set.
- kill: on C, 25 s ACTIVE, the last report tick T1, `am force-stop`, relaunch with restored tick
  T2: `lost_s = (T1 - T2) / 60` at most 10.5 (10 s autosave plus the 30-frame report cadence).
- recovery: every top-level slot record overwritten with garbage, relaunch: the dev route takes
  START_NEW itself (logged), the report is running with `saves.path` start_new, and
  `saves/backup-1/` holds the garbage. The Kotlin recovery screen is proved elsewhere.

When the game does not export for Android, the next one is tried (tactics-game, then
action-game); when neither does, kill and recovery run on the Arena fixture and the result is
`partial` (pass the logged engine issue with `--issue`). Installs only the allowlisted fixture app
id, uninstalls it before phase A and in `finally`, never boots, wipes or stops a device, and calls
`finish_proof` on its projects. Writes `OUT/upgrade-report.json`.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof
from progress_upgrade_fixture import GAMES, ROOT, copy_project, progress_sources

sys.path.insert(0, str(ROOT / 'scripts/mobile'))
from fixture_ids import resolve  # noqa: E402
import launcher  # noqa: E402

WAIT_S = 120
KILL_BOUND_S = 10.5
TICKS_PER_S = 60
ENGINE = ROOT / 'target/debug/engine'


class ExportFailed(RuntimeError):
    pass


class Device:
    def __init__(self, adb, serial, app, out):
        self.adb, self.serial, self.app, self.out = adb, serial, app, out
        self.activity = None

    def run(self, *parts, binary=False):
        return subprocess.check_output([str(self.adb), '-s', self.serial, *map(str, parts)], stderr=subprocess.PIPE, timeout=180,
                                       text=not binary, errors=None if binary else 'replace')

    def installed(self):
        return ('package:' + self.app) in self.run('shell', 'pm', 'list', 'packages', self.app).splitlines()

    def uninstall(self):
        if self.installed():
            self.run('uninstall', self.app)

    def install(self, apk, over=False):
        self.run('install', *(['-r'] if over else []), apk)
        self.activity = launcher.component(self.adb, self.serial, self.app)

    def launch(self):
        # The report file outlives its process: a force-stopped run's last report (focused, frames presented) would
        # satisfy `running` for the relaunch before the new process writes its own (EI-715).
        self.run('shell', 'run-as', self.app, 'rm', '-f', 'files/mobile-report.json')
        self.run('shell', 'am', 'start', '-n', self.activity)

    def home(self):
        self.run('shell', 'input', 'keyevent', 'KEYCODE_HOME')

    def stop(self):
        self.run('shell', 'am', 'force-stop', self.app)

    def cat(self, path):
        return self.run('shell', 'run-as', self.app, 'cat', path)

    def report(self):
        try:
            return json.loads(self.cat('files/mobile-report.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return None

    def host_state(self):
        try:
            return json.loads(self.cat('files/saves/mobile-host.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return {}

    def exists(self, path):
        return subprocess.run([str(self.adb), '-s', self.serial, 'shell', 'run-as', self.app, 'ls', path],
                              capture_output=True, timeout=60).returncode == 0

    def wait(self, predicate, name, seconds=WAIT_S):
        deadline = time.monotonic() + seconds
        last = None
        while time.monotonic() < deadline:
            last = self.report()
            if last is not None and predicate(last):
                (self.out / f'{name}.json').write_text(json.dumps(last, indent=2) + '\n')
                return last
            time.sleep(0.5)
        summary = {key: (last or {}).get(key) for key in ('error', 'tick', 'focused', 'presented_frames', 'saves')}
        raise TimeoutError(f'{name}: {summary}')

    def saves_copy(self, target):
        """`files/saves/` through `run-as tar` into `target` (regular files only)."""
        data = self.run('exec-out', 'run-as', self.app, 'tar', '-cf', '-', '-C', 'files', 'saves', binary=True)
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            for member in archive.getmembers():
                path = Path(member.name)
                if not member.isfile() or path.is_absolute() or '..' in path.parts or path.parts[0] != 'saves':
                    continue
                destination = target / Path(*path.parts[1:])
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(archive.extractfile(member).read())

    def now(self):
        return int(self.run('shell', 'date', '+%s').strip())


def running(report):
    return report.get('focused') and (report.get('presented_frames') or 0) >= 1 and not report.get('error')


def cli(*arguments, cwd=ROOT, log=None):
    done = subprocess.run([str(ENGINE), *map(str, arguments)], cwd=cwd, capture_output=True, text=True, timeout=3600)
    if log:
        log.write_text(done.stdout + done.stderr)
    try:
        envelope = json.loads(done.stdout)
    except ValueError:
        envelope = {'ok': False, 'error': done.stderr[-2000:]}
    if done.returncode != 0 or not envelope.get('ok'):
        raise ExportFailed(json.dumps(envelope.get('error'))[-2000:])
    return envelope['result']


def export(project, scene, out, name, app, restore=None):
    """One development APK of `project` at `out/<name>/export/game.apk`."""
    output = out / name / 'export'
    output.parent.mkdir(parents=True, exist_ok=True)
    arguments = ['export', '--project', project, '--scene', scene, '--web', ROOT / 'web', '--target', 'android',
                 '--backend', 'native', '--app-id', app, '--app-name', 'Upgrade Fixture', '--output', output]
    if restore:
        arguments += ['--restore', restore]
    result = cli(*arguments, log=out / f'{name}-export.log')
    return output / 'game.apk', result['manifest']['build']['simulation_identity']


def slot_file(saves, app, slot_id):
    return saves / f'{hashlib.sha256(f"desktop:{app}:{slot_id}".encode()).hexdigest()}.json'


def exact_build(saves):
    """The build id of the exact slot among the copied top-level records."""
    for record in saves.glob('*.json'):
        try:
            item = json.loads(record.read_text())
        except (ValueError, UnicodeDecodeError):
            continue
        if item.get('format') in ('engine-save', 'engine-session-save'):
            return item.get('build')
    return None


def kill_phase(device, out):
    """On a running app: 25 s ACTIVE, kill without a lifecycle callback, relaunch."""
    time.sleep(25)
    # Stop first: ticks that pass while reading or copying would not count in t1 and understate lost_s. The dead
    # run's report is its last one (at most ~30 frames old, the bound's 0.5 s slack); launch() removes it.
    device.stop()
    before = device.report()
    t1 = before['tick']
    (out / 'kill-before.json').write_text(json.dumps(before, indent=2) + '\n')
    device.saves_copy(out / 'kill-saves')
    device.launch()
    after = device.wait(lambda r: running(r) and r.get('loaded_save'), 'kill-relaunched')
    t2 = after['saves']['restored_tick']
    lost_s = (t1 - t2) / TICKS_PER_S
    return {'passed': lost_s <= KILL_BOUND_S, 't1': t1, 't2': t2, 'lost_s': round(lost_s, 3), 'path': after['saves']['path']}


def recovery_phase(device, out):
    """Garbage slots: the dev route logs START_NEW and runs fresh with backup-1 holding them."""
    device.stop()
    device.run('shell', f"run-as {device.app} sh -c 'cd files/saves && for f in *.json; do [ $f = mobile-host.json ] || echo garbage > $f; done'")
    started = device.now()
    device.launch()
    report = device.wait(lambda r: running(r) and r.get('saves', {}).get('path') == 'start_new', 'recovery')
    logcat = device.run('logcat', '-d', '-T', f'{started}.000')
    (out / 'recovery-logcat.txt').write_text('\n'.join(line for line in logcat.splitlines() if 'engine-mobile' in line))
    logged = 'dev route took START_NEW' in logcat
    backup = report['saves'].get('start_new') or {}
    held = device.run('shell', f"run-as {device.app} sh -c 'cat files/saves/backup-1/*'")
    (out / 'backup-1.txt').write_text(held)
    passed = logged and backup.get('backup') == 'backup-1' and 'garbage' in held and report.get('error') is None
    return {'passed': passed, 'path': report['saves']['path'], 'backup': backup.get('backup'), 'logged_start_new': logged}


def prepared_identity_mismatch(project, out, apk_identity):
    """Build the project the way the APK was built, for `progress prepare`. The preparation hash covers the
    application identity, and the identity covers the build profile: the APK is a release build (EI-714).
    Returns (cli, apk) identities when they differ, else None."""
    built = cli('build', '--project', project, '--profile', 'release', log=out / 'b-build.log')
    return None if built['identities']['simulation'] == apk_identity else (built['identities']['simulation'], apk_identity)


def rehearse(device, game, out, phases):
    project = out / f'project-{game}'
    copy_project(game, project)
    try:
        progress_source, version_one, version_two = progress_sources(game, project)
        scenario = json.loads((project / 'tests/campaign.scenario.json').read_text())
        scene = scenario['path'] if scenario.get('mode') != 'session' else 'scenes/main.scene.json'
        app = device.app

        # A: schema 1, backgrounded.
        progress_source.write_text(version_one)
        apk, _ = export(project, scene, out, 'a', app)  # ExportFailed here moves to the next game
        device.uninstall()
        device.install(apk)
        device.launch()
        device.wait(running, 'a-launched')
        time.sleep(12)
        device.home()
        deadline, state = time.monotonic() + 10, {}
        while time.monotonic() < deadline:
            state = device.host_state()
            if state.get('last_exit') == 'background_saved' and state.get('generations', {}).get('progress', 0) >= 1:
                break
            time.sleep(0.25)
        a_saves = out / 'a-saves'
        device.saves_copy(a_saves)
        a_build = exact_build(a_saves)
        phases['A'] = {'passed': state.get('last_exit') == 'background_saved' and state.get('generations', {}).get('progress', 0) >= 1,
                       'host_state': state, 'exact_build': a_build}

        # B: schema 2 with progress_only, installed over A.
        progress_source.write_text(version_two)
        apk, b_identity = export(project, scene, out, 'b', app, restore='progress_only')
        mismatch = prepared_identity_mismatch(project, out, b_identity)
        if mismatch:
            raise ExportFailed(f'the CLI build and the APK differ in simulation identity ({mismatch[0]} / {mismatch[1]}): '
                               "a preparation hash computed on one is not the other's")
        catalog = cli('progress', '--project', project, '--request', write(out, 'b-catalog', {'action': 'catalog', 'path': scene}))
        game_id = catalog['catalog']['game_id']
        auto = json.loads(slot_file(a_saves, app, f'progress:{game_id}:auto').read_text())['json']
        prepared = cli('progress', '--project', project, '--request',
                       write(out, 'b-prepare', {'action': 'prepare', 'path': scene, 'guards': catalog['guards'], 'save_json': auto}))
        expected_hash = prepared['preparation']['preparation_hash']
        device.install(apk, over=True)
        device.launch()
        b = device.wait(lambda r: running(r) and 'saves' in r, 'b-launched')
        superseded = f'files/saves/superseded/{a_build}'
        before_job = device.exists(superseded)
        b_saves = b['saves']
        b_job = device.wait(lambda r: running(r) and r['saves'].get('jobs', 0) >= 1, 'b-first-job', seconds=60)
        after_job = device.exists(superseded)
        phases['B'] = {
            'passed': b_saves.get('path') == 'progress' and b_saves.get('schema_from') == 1 and b_saves.get('schema_to') == 2
            and b_saves.get('previous_exit') == 'background_saved' and b.get('error') is None
            and b_saves.get('preparation_hash') == expected_hash and not before_job and after_job,
            'path': b_saves.get('path'), 'schema_from': b_saves.get('schema_from'), 'schema_to': b_saves.get('schema_to'),
            'previous_exit': b_saves.get('previous_exit'), 'exact_incompatible': b_saves.get('exact_incompatible'),
            'preparation_hash_match': b_saves.get('preparation_hash') == expected_hash,
            'superseded': {'before_first_job': before_job, 'after_first_job': after_job, 'report': b_job['saves'].get('superseded')},
        }

        # C: the default policy, one entity label changed.
        device.home()
        scene_path = project / scene
        document = json.loads(scene_path.read_text())
        entity = next(iter(document['entities'].values()))
        entity['label'] = entity.get('label', '') + ' (C)'
        scene_path.write_text(json.dumps(document, indent=2) + '\n')
        apk, _ = export(project, scene, out, 'c', app)
        device.install(apk, over=True)
        device.launch()
        c = device.wait(lambda r: running(r) and 'saves' in r, 'c-launched')
        c_saves = c['saves']
        phases['C'] = {'passed': c.get('error') is None and (c_saves.get('path') == 'exact' or (c_saves.get('path') == 'progress' and bool(c_saves.get('exact_incompatible')))),
                       'path': c_saves.get('path'), 'exact_incompatible': c_saves.get('exact_incompatible')}
        phases['kill'] = kill_phase(device, out)
        phases['recovery'] = recovery_phase(device, out)
    finally:
        finish_proof(project)


def write(out, name, value):
    path = out / f'{name}.json'
    path.write_text(json.dumps(value))
    return path


def fixture_partial(device, out, phases):
    """Neither game exports: kill and recovery on the Arena fixture (exact-only)."""
    project = out / 'fixture'
    subprocess.run([sys.executable, str(ROOT / 'scripts/dev/prepare-mobile-fixture.py'), '--project', str(project)], check=True, timeout=600)
    try:
        apk, _ = export(project, 'scenes/main.scene.json', out, 'fixture', device.app)
        device.uninstall()
        device.install(apk)
        device.launch()
        device.wait(running, 'fixture-launched')
        phases['kill'] = kill_phase(device, out)
        phases['recovery'] = recovery_phase(device, out)
    finally:
        finish_proof(project, legacy_desktop_fixture=True)


def main():
    if not __debug__:
        raise SystemExit('Run this acceptance harness without Python -O or -OO')
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--platform', choices=['android'], required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--game', choices=GAMES, default='tactics-game')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--issue', help='the engine issue logged when no game exports (a partial run)')
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    device = Device(args.adb, args.serial, resolve('com.engine.mobilefixture'), out)
    report = {'platform': args.platform, 'device': args.serial, 'app_id': device.app, 'game': None, 'status': 'failed',
              'issue': args.issue, 'export_failures': {}, 'phases': {}}
    try:
        for game in [args.game] + [g for g in ('tactics-game', 'action-game') if g != args.game]:
            phases = {}
            try:
                rehearse(device, game, out, phases)
            except ExportFailed as error:
                if phases:
                    raise
                report['export_failures'][game] = str(error)
                continue
            finally:
                report['phases'] = phases
            report['game'] = game
            break
        else:
            report['game'] = 'fixture'
            phases = {}
            try:
                fixture_partial(device, out, phases)
            finally:
                report['phases'] = phases
        passed = all(phase.get('passed') for phase in report['phases'].values())
        report['status'] = ('partial' if report['game'] == 'fixture' else 'passed') if passed else 'failed'
    except BaseException as error:
        report['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        try:
            device.uninstall()
        except (subprocess.SubprocessError, OSError) as error:
            report['cleanup_error'] = str(error)
        (out / 'upgrade-report.json').write_text(json.dumps(report, indent=2) + '\n')
    if report['status'] == 'failed':
        raise SystemExit(1)


if __name__ == '__main__':
    main()
