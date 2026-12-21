#!/usr/bin/env python3
"""Native goldens for pixel presentation, plus the existing offscreen hashes against main.

  scripts/verify/check-pixel-presentation.py --output NEW_DIR [--baseline-ref REF]
      [--base-worktree PATH] [--case PREFIX] [--palette FILE] [--skip-build]
  scripts/verify/check-pixel-presentation.py --self-test

Runs the `pixel_presentation` example (primitives-only fixture, native offscreen
renderer, Metal on macOS) and `runtime_rendering` at HEAD. With --baseline-ref it
adds a detached worktree at REF (default: sibling `<worktree>-base`), runs the same
examples there with CARGO_TARGET_DIR set to `target/pixel-base` in this worktree and
requires an identical `pixel_sha256` for every case present at both. The base build
never shares HEAD's target directory: cargo names workspace artifacts by their path
relative to the workspace root and judges them fresh by mtime, so a base build in a
shared directory leaves artifacts that the next HEAD build reuses unchanged (EI-306).
`target/pixel-base` persists, so third-party dependencies are built there once.
The base worktree is removed in `finally`. Goldens are never re-baselined: nothing here writes an expected hash.

Layout: NEW_DIR/native/ (pixel example), NEW_DIR/runtime-native/, and with
--baseline-ref NEW_DIR/base-native/ and NEW_DIR/base-runtime-native/, plus
NEW_DIR/summary.json and NEW_DIR/logs/. One PASS or FAIL line per case, assertion and
comparison; exit 1 on any failure. Wrap the run in the GPU render lock when another job
may share the GPU. Python 3.9 standard library only.

--skip-build runs the HEAD binaries already at target/debug/examples/ instead of
`cargo run`. --self-test builds a two-commit scratch workspace the same way (HEAD,
base, HEAD again) and fails if the second HEAD build reuses the base artifacts.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PIXEL = 'pixel_presentation'
RUNTIME = 'runtime_rendering'
PIXEL_SOURCE = Path('crates/engine_render/examples/pixel_presentation/main.rs')


def say(status, text):
    print(f'{status} {text}', flush=True)


def cargo(*arguments):
    return ['cargo', *arguments, '-p', 'engine_render', '--features', 'native', '--locked', '-j2']


def build_binary(name, cwd, env, log):
    """Build one example and return the path of the executable cargo reports."""
    command = cargo('build', '--example', name) + ['--message-format=json-render-diagnostics']
    with open(log, 'wb') as errors:
        result = subprocess.run(command, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=errors)
    if result.returncode != 0:
        return None
    executable = None
    for line in result.stdout.decode('utf-8', 'replace').splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get('reason') == 'compiler-artifact' and message.get('executable'):
            if message['target']['name'] == name:
                executable = message['executable']
    return executable


def base_target(root):
    """The base side's CARGO_TARGET_DIR: never the directory the HEAD build uses (EI-306)."""
    return root / 'target' / 'pixel-base'


def self_test():
    """HEAD build, base build in a sibling worktree, HEAD build again, on a scratch
    workspace; the last build must still see HEAD's library. Returns the failure count."""
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch) / 'head'
        (root / 'probe' / 'src').mkdir(parents=True)
        (root / 'probe' / 'examples').mkdir()
        shutil.copy(ROOT / 'rust-toolchain.toml', root)  # the pinned toolchain; rustup has no default
        (root / 'Cargo.toml').write_text('[workspace]\nmembers = ["probe"]\nresolver = "2"\n')
        (root / 'probe' / 'Cargo.toml').write_text('[package]\nname = "probe"\nversion = "0.0.0"\nedition = "2021"\n')
        (root / 'probe' / 'examples' / 'side.rs').write_text('fn main() { print!("{}", probe::SIDE); }\n')
        lib = root / 'probe' / 'src' / 'lib.rs'
        git = ['git', '-c', 'user.name=self-test', '-c', 'user.email=self-test@invalid', '-c', 'commit.gpgsign=false']
        env = {k: v for k, v in os.environ.items() if k != 'CARGO_TARGET_DIR'}

        def run(command, cwd, run_env=env):
            subprocess.run(command, cwd=cwd, env=run_env, check=True, capture_output=True)

        def side(cwd, run_env):
            run(['cargo', 'build', '--offline', '--example', 'side'], cwd, run_env)
            target = Path(run_env.get('CARGO_TARGET_DIR', cwd / 'target'))
            return subprocess.run([str(target / 'debug' / 'examples' / 'side')], env=run_env, check=True,
                                  capture_output=True, text=True).stdout

        run(['git', 'init', '-q'], root)
        lib.write_text('pub const SIDE: &str = "base";\n')
        run([*git, 'add', '-A'], root)
        run([*git, 'commit', '-qm', 'base'], root)
        lib.write_text('pub const SIDE: &str = "head";\n')
        run([*git, 'commit', '-qam', 'head'], root)
        base = Path(scratch) / 'head-base'
        run(['git', 'worktree', 'add', '-q', '--detach', str(base), 'HEAD~1'], root)
        seen = [side(root, env), side(base, dict(env, CARGO_TARGET_DIR=str(base_target(root)))), side(root, env)]
    ok = seen == ['head', 'base', 'head']
    say('PASS' if ok else 'FAIL', f'self-test: HEAD, base, HEAD builds saw {seen}')
    return 0 if ok else 1


def run_example(name, binary, arguments, cwd, env, log):
    """Run a built example; its stdout and stderr go to `log`. Returns the exit code."""
    with open(log, 'wb') as out:
        return subprocess.run([binary, *arguments], cwd=cwd, env=env, stdout=out, stderr=subprocess.STDOUT).returncode


def report(directory):
    path = Path(directory) / 'native.json'
    if not path.is_file():
        return None
    return json.loads(path.read_text())


def print_cases(label, data):
    """One PASS or FAIL line per case and per assertion; returns the failure count."""
    failures = 0
    for case in data.get('cases', []):
        for item in case.get('assertions', []):
            ok = item['passed']
            failures += 0 if ok else 1
            say('PASS' if ok else 'FAIL', f"{label}{case['name']}: {item['name']}" + ('' if ok else f" ({item['detail']})"))
        if not case.get('assertions'):
            say('PASS' if case.get('passed') else 'FAIL', f"{label}{case['name']}")
            failures += 0 if case.get('passed') else 1
    return failures


def run_side(prefix, name_prefix, cwd, env, out, logs, arguments, skip_build, with_pixel):
    """Run the examples of one tree. Returns (failures, {example: native.json})."""
    reports = {}
    failures = 0
    plan = [(RUNTIME, f'{prefix}runtime-native', [])]
    if with_pixel:
        plan.insert(0, (PIXEL, f'{prefix}native', arguments))
    for name, directory, extra in plan:
        if skip_build and not prefix:
            binary = str(ROOT / 'target' / 'debug' / 'examples' / name)
            if not os.path.isfile(binary):
                say('FAIL', f'{name_prefix}{name}: --skip-build but {binary} does not exist')
                return failures + 1, reports
        else:
            build_log = logs / f'{prefix}{name}-build.log'
            binary = build_binary(name, cwd, env, build_log)
            if binary is None:
                say('FAIL', f'{name_prefix}{name}: build failed, see {build_log}')
                return failures + 1, reports
        run_log = logs / f'{prefix}{name}.log'
        code = run_example(name, binary, [str(out / directory), *extra], cwd, env, run_log)
        data = report(out / directory)
        if data is None:
            say('FAIL', f'{name_prefix}{name}: exit {code} and no native.json, see {run_log}')
            return failures + 1, reports
        reports[name] = data
        if name == PIXEL:
            failures += print_cases(name_prefix, data)
        else:
            for case in data.get('cases', []):
                say('PASS', f"{name_prefix}{name}: {case['name']} rendered (pixel_sha256 {case['pixel_sha256'][:12]})")
        if code != 0 or not data.get('passed'):
            say('FAIL', f'{name_prefix}{name}: exit {code}, passed={data.get("passed")}')
            failures += 1
    return failures, reports


def compare(head, base, ref):
    """Identical pixel_sha256 for every case present at both. Returns (failures, rows)."""
    failures, rows = 0, []
    for example, data in head.items():
        before = {case['name']: case for case in base.get(example, {}).get('cases', [])}
        for case in data.get('cases', []):
            if case['name'] not in before:
                continue
            same = case['pixel_sha256'] == before[case['name']]['pixel_sha256']
            failures += 0 if same else 1
            rows.append({'example': example, 'case': case['name'], 'identical': same})
            say('PASS' if same else 'FAIL', f"{example}: {case['name']} has the same pixels as {ref}")
    if not rows:
        say('FAIL', f'no case is present at both HEAD and {ref}')
        failures += 1
    return failures, rows


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('--output', help='fresh output directory (required unless --self-test)')
    parser.add_argument('--baseline-ref', help='git ref whose examples must render identical pixels')
    parser.add_argument('--base-worktree', help='path for the detached base worktree (default: <worktree>-base)')
    parser.add_argument('--case', help='run only pixel cases whose name starts with this prefix')
    parser.add_argument('--palette', help='JSON colour list for the palette cases')
    parser.add_argument('--skip-build', action='store_true', help='run the built HEAD binaries without cargo')
    parser.add_argument('--self-test', action='store_true', help='check that the base build cannot leak into HEAD')
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.output:
        parser.error('--output is required')
    out = Path(options.output).resolve()
    if out.exists():
        print(f'Output {out} already exists; pass a fresh directory', file=sys.stderr)
        return 2
    out.mkdir(parents=True)
    logs = out / 'logs'
    logs.mkdir()
    arguments = []
    if options.case:
        arguments += ['--case', options.case]
    if options.palette:
        arguments += ['--palette', str(Path(options.palette).resolve())]
    head_sha = subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    env = dict(os.environ)
    summary = {'head': head_sha, 'baseline_ref': options.baseline_ref, 'passed': False}
    base_path = None
    failures = 0
    try:
        count, head = run_side('', '', ROOT, env, out, logs, arguments, options.skip_build, True)
        failures += count
        rows = []
        if options.baseline_ref:
            path = Path(options.base_worktree).resolve() if options.base_worktree else ROOT.with_name(ROOT.name + '-base')
            if path.exists():
                # Not ours: leave it, and never reach the cleanup below.
                say('FAIL', f'base worktree path {path} already exists; remove it or pass --base-worktree')
                failures += 1
            else:
                added = subprocess.run(['git', 'worktree', 'add', '--detach', str(path), options.baseline_ref],
                                       cwd=ROOT, capture_output=True, text=True)
                if added.returncode != 0:
                    say('FAIL', f'git worktree add {options.baseline_ref}: {added.stderr.strip()}')
                    failures += 1
                else:
                    base_path = path
                    base_env = dict(env, CARGO_TARGET_DIR=str(base_target(ROOT)))
                    has_pixel = (base_path / PIXEL_SOURCE).is_file()
                    count, base = run_side('base-', f'[{options.baseline_ref}] ', base_path, base_env, out, logs,
                                           arguments, False, has_pixel)
                    failures += count
                    count, rows = compare(head, base, options.baseline_ref)
                    failures += count
        summary.update(
            passed=failures == 0,
            native={name: data.get('passed') for name, data in head.items()},
            comparisons=rows,
        )
    finally:
        if base_path is not None and base_path.exists():
            removed = subprocess.run(['git', 'worktree', 'remove', '--force', str(base_path)], cwd=ROOT,
                                     capture_output=True, text=True)
            if removed.returncode != 0:
                say('FAIL', f'could not remove the base worktree {base_path}: {removed.stderr.strip()}')
                failures += 1
                summary['passed'] = False
            subprocess.run(['git', 'worktree', 'prune'], cwd=ROOT, capture_output=True)
        (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    say('PASS' if failures == 0 else 'FAIL', f'pixel presentation native check: {failures} failure(s), summary {out / "summary.json"}')
    return 0 if failures == 0 else 1


if __name__ == '__main__':
    sys.exit(main())
