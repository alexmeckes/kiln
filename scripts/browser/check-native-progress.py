#!/usr/bin/env python3
"""Play a small game with a progress contract through several launches of the real
native desktop player against one save directory, and check what each one starts with.

Offscreen runs need a GPU but no window. `--window` adds windowed runs. The output
owns packages, saves, reports and images; it never creates a game project.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts/dev'))
from build_storage import require_build_space
from native_desktop import require_unlocked_desktop
from proof_process import start_process_group, stop_process_group

APP = 'com.engine.native-progress'
GAME = 'games.native-progress'
RECORD = 'demo.record@1'
SCORE = {'op': 'step', 'input': {'actions': {'score': 1}}}
FINISH = {'op': 'step', 'input': {'actions': {'finish': 1}}}


def check(condition, message):
    """Keep acceptance assertions enabled even when Python is invoked with -O."""
    if not condition:
        raise AssertionError(message)


class Proof:
    def __init__(self, output):
        self.output = output
        suffix = '.exe' if os.name == 'nt' else ''
        self.player = ROOT / f'target/debug/examples/native_progress{suffix}'
        self.data = output / 'saves'
        self.launches = []

    def run(self, command, name, release=2, success=True, timeout=600):
        log_path = self.output / f'{name}.log'
        env = {**os.environ, 'KILN_PROGRESS_RELEASE': str(release)}
        with log_path.open('w', encoding='utf-8') as log:
            with start_process_group([str(part) for part in command], cwd=ROOT, env=env,
                                     stdout=log, stderr=subprocess.STDOUT) as child:
                try:
                    status = child.wait(timeout=timeout)
                finally:
                    stop_process_group(child)
        check((status == 0) == success, f'{name} exited {status}; see {log_path}')
        return log_path.read_text(encoding='utf-8')

    def package(self, release, world=False):
        root = self.output / f'package-{release}{"-world" if world else ""}'
        if not root.exists():
            self.run([self.player, 'write-package', root, *(['world'] if world else [])],
                     f'write-{root.name}', release)
        return root

    def play(self, name, script, release=2, world=False, flags=('--restore-progress',),
             data=None, offscreen=True):
        directory = self.output / name
        directory.mkdir()
        tape, report = directory / 'tape.json', directory / 'report.json'
        if offscreen:
            script = [{'op': 'capture', 'output': str(directory / 'start.png'),
                       'width': 640, 'height': 360}, *script,
                      {'op': 'capture', 'output': str(directory / 'end.png'),
                       'width': 640, 'height': 360}]
        tape.write_text(json.dumps(script), encoding='utf-8')
        log = self.run(
            [self.player, '--resources', self.package(release, world),
             '--data-dir', data or self.data, *(['--offscreen'] if offscreen else []),
             '--script', tape, '--report', report, *flags], name, release, timeout=180)
        report = json.loads(report.read_text(encoding='utf-8'))
        check(report['passed'], f'{name} did not pass')
        state = report['final_state'] if offscreen else report['final']
        result = {
            'launch': name, 'release': release,
            'record': state['snapshot']['resources'][RECORD],
            'run': state['snapshot']['resources']['demo.run@1'],
            'tick': state['snapshot']['tick'],
            'progress': report['progress'], 'host_requests': report['host_requests'],
            'stderr': [line for line in log.splitlines() if line.startswith('Progress:')],
        }
        if offscreen:
            result['start_pixels'] = report['captures'][0]['pixel_sha256']
        self.launches.append(result)
        return result

    def slot(self, slot):
        identity = f'desktop:{APP}:progress:{GAME}:{slot}'
        return self.data / f'{hashlib.sha256(identity.encode()).hexdigest()}.json'


def offscreen_launches(proof):
    first = proof.play('1-first', [SCORE, SCORE, SCORE, FINISH])
    check(first['progress']['start'] == 'empty', 'The first launch found a record')
    check(first['host_requests']['progress_saves'] == 1, 'The first launch saved nothing')

    # The proof itself: another process, the same save directory, and no input at all.
    second = proof.play('2-second', [])
    check(second['progress']['restored_from'] == 'auto', 'The second launch did not restore')
    check(second['record'] == {'runs': 1, 'best': 3}, 'The second launch lost the record')
    check(second['run']['runs_at_startup'] == 1, 'Startup ran before the record was there')
    check(second['tick'] == 0, 'The second launch continued the old run')
    check(second['start_pixels'] != first['start_pixels'], 'The record is not on screen')

    again = proof.play('3-repeat', [])
    check(again['start_pixels'] == second['start_pixels'], 'The same launch differs')
    check({**again, 'launch': ''} == {**second, 'launch': ''}, 'The same launch differs')

    fresh = proof.play('4-not-asked', [], flags=())
    check(fresh['progress']['start'] == 'not_requested' and fresh['record']['runs'] == 0,
          'A scripted run restored without the flag')

    newer = proof.play('5-newer-release', [SCORE, FINISH], release=3)
    check((newer['progress']['source_schema_version'],
           newer['progress']['target_schema_version']) == (2, 3), 'No migration at launch')
    check(newer['record'] == {'runs': 2, 'best': 3}, 'The migrated record is wrong')
    kept = proof.slot('auto').read_bytes()

    older = proof.play('6-downgrade', [FINISH])
    check(older['progress']['restored_from'] == 'previous', 'The downgrade ignored previous')
    check('progress_future_version' in older['progress']['fallbacks'][0]['reason'],
          'The downgrade did not report the newer record')
    files = older['progress']['kept_files']
    check(len(files) == 1 and (proof.data / files[0]).read_bytes() == kept,
          'The newer record was not kept')

    name = files[0].rsplit('/', 1)[-1]
    back = proof.play('6b-kept-comes-back', [{'op': 'step'}], release=3,
                      flags=('--restore-kept', name))
    check(back['record'] == {'runs': 2, 'best': 3} and back['progress']['writes'] == 1,
          'The kept record did not come back by name')

    proof.slot('auto').write_bytes(b'torn')
    damaged = proof.play('7-damaged', [])
    check(damaged['progress']['restored_from'] == 'previous', 'A damaged auto did not fall back')
    check(damaged['record']['runs'] == 1, 'The previous record is wrong')

    data = proof.output / 'world-saves'
    proof.play('8-world-first', [SCORE, FINISH], world=True, data=data)
    world = proof.play('9-world-second', [], world=True, data=data)
    check(world['record'] == {'runs': 1, 'best': 1}, 'A world package did not restore')


def interactive_launch(proof, name, data, seconds):
    """An ordinary launch without a script. Returns its log and whether it was still running."""
    log_path = proof.output / f'{name}.log'
    command = [proof.player, '--resources', proof.package(2), '--data-dir', data]
    with log_path.open('w', encoding='utf-8') as log:
        with start_process_group([str(part) for part in command], cwd=ROOT,
                                 env={**os.environ, 'KILN_PROGRESS_RELEASE': '2'},
                                 stdout=log, stderr=subprocess.STDOUT) as child:
            try:
                child.wait(timeout=seconds)
                running = False
            except subprocess.TimeoutExpired:
                running = True
            finally:
                stop_process_group(child)
    return log_path.read_text(encoding='utf-8'), running


def crashing_record(proof):
    """A record of 14 runs passes every launch check and breaks the game's first tick."""
    data = proof.output / 'crash-saves'
    proof.play('12-crash-record', [FINISH] * 14, data=data)
    for name in ('13-crash', '14-crash'):
        log, running = interactive_launch(proof, name, data, 120)
        check(not running and 'breaks the first tick' in log, f'{name} did not end as expected')
    log, running = interactive_launch(proof, '15-after-crashes', data, 30)
    lines = [line for line in log.splitlines() if line.startswith('Progress:')]
    proof.launches.append({'launch': '15-after-crashes', 'running': running, 'stderr': lines})
    check(running, 'The third launch did not stay open')
    check(any('the last 2 launches' in line for line in lines)
          and any('restored from the previous slot' in line for line in lines),
          'The third launch tried the record again')


def windowed_launches(proof):
    require_unlocked_desktop()
    data = proof.output / 'window-saves'

    def tap(code):
        return [{'op': 'key', 'code': code, 'down': True}, {'op': 'step'},
                {'op': 'key', 'code': code, 'down': False}, {'op': 'step'}]
    script = [*tap('KeyS'), *tap('KeyF'), {'op': 'save'}, *tap('KeyF'), {'op': 'load'},
              {'op': 'pause', 'paused': False}, *tap('KeyS'), *tap('KeyS'), *tap('KeyF')]
    first = proof.play('10-window', script, data=data, offscreen=False)
    check(first['record'] == {'runs': 2, 'best': 2}, 'The loaded run has a wrong record')
    check(first['host_requests']['progress_saves'] == 3, 'The windowed run did not save')
    check(first['progress']['kept'] == 1, 'F9 to an older record did not keep the newer one')
    second = proof.play('11-window-second', [{'op': 'step'}], data=data, offscreen=False)
    check(second['progress']['restored_from'] == 'auto' and second['record']['runs'] == 2,
          'The second windowed launch did not restore')
    crashing_record(proof)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--window', action='store_true', help='Add windowed launches')
    parser.add_argument('--skip-build', action='store_true',
                        help='Use the current example binary; never claims build freshness')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    proof = Proof(output)
    report = {'passed': False, 'host': platform.platform(), 'build_ran': not args.skip_build,
              'windowed': args.window, 'launches': proof.launches}
    try:
        if not args.skip_build:
            require_build_space(ROOT)
            proof.run(['cargo', 'build', '-p', 'engine_desktop', '--features', 'native',
                       '--example', 'native_progress', '--locked'], 'build', timeout=3600)
        offscreen_launches(proof)
        if args.window:
            windowed_launches(proof)
        report['passed'] = True
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    print(json.dumps({'passed': True, 'report': str(output / 'report.json')}))


if __name__ == '__main__':
    main()
