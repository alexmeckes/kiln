#!/usr/bin/env python3
"""`scripts/mobile/env.sh --check`: one line per prerequisite of the phone bring-up kit.

Each line is `ok: <what>` or `missing: <what> -- <fix>`, where the fix is a command or a developer action.
Exit status 1 if any line is missing.
Read-only: it never installs, boots, downloads or writes (`cargo fetch --offline` reads the registry cache).
Run through env.sh, which exports ANDROID_HOME, JAVA_HOME and the rest.
"""
import glob
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from android_sdk import choose  # noqa: E402

TARGETS = ('aarch64-linux-android', 'aarch64-apple-ios', 'aarch64-apple-ios-sim')
lines = []


def ok(text):
    lines.append('ok: ' + text)


def missing(text, fix=None):
    lines.append(f'missing: {text}' + (f' -- {fix}' if fix else ''))


def run(*command, env=None, timeout=60, cwd=None):
    """(exit status, stdout + stderr); (None, reason) when the command cannot run."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=timeout, env=env, cwd=cwd)
        return done.returncode, done.stdout + done.stderr
    except (OSError, subprocess.SubprocessError) as error:
        return None, str(error)


def xcode_versions():
    """{developer dir: (version, build)} for the selected Xcode and every /Applications/Xcode*.app."""
    selected = run('xcode-select', '-p')[1].strip()
    found = {}
    for directory in dict.fromkeys([selected, *sorted(glob.glob('/Applications/Xcode*.app/Contents/Developer'))]):
        status, text = run('xcodebuild', '-version', env=dict(os.environ, DEVELOPER_DIR=directory))
        match = re.search(r'Xcode (\S+)\s+Build version (\w+)', text)
        if status == 0 and match:
            found[directory] = match.groups()
    return selected, found


def check_xcode():
    selected, found = xcode_versions()
    if selected in found:
        ok('Xcode %s (%s) selected at %s' % (*found[selected], selected))
    else:
        missing('a selected Xcode (xcode-select -p)', 'developer action: install Xcode, then sudo xcode-select -s')
    if any(v[0].startswith('26.') for v in found.values()):
        ok('Xcode 26.x installed: ' + ', '.join(f'{v[0]} at {d}' for d, v in found.items() if v[0].startswith('26.')))
    else:
        missing('Xcode 26.x (the previous-SDK half of the iOS 27 canary)',
                'developer action: download it, about 4 GB download and 10+ GB installed')
    status, text = run('xcrun', 'simctl', 'list', '-j', 'runtimes', 'devices')
    try:
        data = json.loads(text)
    except ValueError:
        data = {}
    runtimes = [r['name'] for r in data.get('runtimes', []) if r.get('isAvailable') and r.get('name', '').startswith('iOS 27')]
    ok('Simulator runtime ' + ', '.join(runtimes)) if runtimes else missing('an iOS 27 Simulator runtime', 'developer action: Xcode > Settings > Platforms')
    udid = os.environ.get('SIM_UDID', '')
    device = next((d for group in data.get('devices', {}).values() for d in group if d.get('udid') == udid), None)
    if device and device.get('state') == 'Booted':
        ok(f"Simulator {device['name']} {udid} is booted (scripts never boot, erase or shut it down)")
    else:
        missing(f'the developer\'s Simulator {udid} booted', 'developer action: boot it in Simulator.app; scripts never boot a Simulator')
    ok('xcrun devicectl ' + run('xcrun', 'devicectl', '--version')[1].strip().splitlines()[0]) if run('xcrun', 'devicectl', '--version')[0] == 0 \
        else missing('xcrun devicectl', 'comes with Xcode 15 or later')
    for tool in ('security', 'codesign'):
        ok(tool) if shutil.which(tool) else missing(tool)


def check_android():
    sdk = Path(os.environ.get('ANDROID_HOME', ''))
    ok(f'ANDROID_HOME {sdk}') if sdk.is_dir() else missing(f'ANDROID_HOME {sdk}', 'developer action: Android Studio SDK Manager')
    choice = choose(sdk if sdk.is_dir() else None)
    if choice['missing']:
        for line in choice['missing']:
            missing(line, 'developer action: SDK Manager (build-tools 35 or newer, platform 35 or newer)')
    else:
        ok(f"Android build-tools {choice['build_tools']} and platform {choice['platform']} (manifest targetSdk 35, minSdk 26)")
    ndk = Path(os.environ.get('ANDROID_NDK_HOME', ''))
    clang = ndk / 'toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android26-clang'
    ok(f'NDK {ndk.name}') if clang.is_file() else missing(f'NDK 29.0.14206865 at {ndk}', 'developer action: SDK Manager')
    java = Path(os.environ.get('JAVA_HOME', '')) / 'bin/java'
    status, text = run(str(java), '-version')
    if status == 0 and re.search(r'version "17\.', text) and (java.parent / 'keytool').is_file():
        ok('JDK ' + re.search(r'version "([^"]+)"', text).group(1) + ' with keytool')
    else:
        missing(f'JDK 17 with keytool at {java.parent.parent}' + ('' if status != 0 else ' (found another version)'), 'developer action: install a JDK 17')
    adb = Path(os.environ.get('ADB', ''))
    ok(run(str(adb), 'version')[1].splitlines()[0]) if adb.is_file() and run(str(adb), 'version')[0] == 0 else missing(f'adb at {adb}', 'developer action: SDK Manager platform-tools')
    emulator = sdk / 'emulator/emulator'
    avd = os.environ.get('AVD', '')
    if emulator.is_file() and avd in run(str(emulator), '-list-avds')[1].split():
        ok(f'emulator and AVD {avd} (start it with -no-window -no-snapshot-save, see scripts/mobile/README.md)')
    else:
        missing(f'emulator with AVD {avd}', 'developer action: Android Studio Device Manager')


def check_rust():
    toolchain = (ROOT / 'rust-toolchain.toml').read_text() if (ROOT / 'rust-toolchain.toml').is_file() else ''
    channel = (re.search(r'channel\s*=\s*"([^"]+)"', toolchain) or [None, None])[1]
    status, text = run('rustc', '--version', cwd=ROOT)
    ok(text.strip()) if status == 0 and (channel is None or channel in text) else missing(f'rustc {channel}', 'comes with the pinned rustup toolchain')
    status, text = run('rustup', 'target', 'list', '--installed', cwd=ROOT)
    installed = text.split() if status == 0 else []
    ok('rustup target wasm32-unknown-unknown') if 'wasm32-unknown-unknown' in installed else missing('rustup target wasm32-unknown-unknown', 'rustup target add wasm32-unknown-unknown')
    for triple in TARGETS:
        ok('rustup target ' + triple) if triple in installed else missing(
            'rustup target ' + triple, 'rustup target add aarch64-linux-android aarch64-apple-ios aarch64-apple-ios-sim (about 95 MB each)')
    fetch = ['cargo', 'fetch', '--locked', '--offline'] + [a for t in TARGETS for a in ('--target', t)]
    status, text = run(*fetch, timeout=240, cwd=ROOT)
    if status == 0:
        ok('cargo registry cache holds the crates for the Android and iOS targets')
    else:
        reason = (re.search(r'(failed to (?:download|get|load)[^\n]*|attempting to make an HTTP request[^\n]*|no matching package[^\n]*)', text) or [text.strip()[-160:]])[0]
        missing('cargo registry cache lacks crates the Android or iOS targets need (' + reason[:120] + ')', 'cargo fetch --locked (about 30-80 MB)')
    bindgen = Path(os.environ.get('WASM_BINDGEN', ''))
    status, text = run(str(bindgen), '--version') if bindgen.is_file() else (None, '')
    if status == 0 and '0.2.129' in text:
        ok(text.strip())
    else:
        missing(f'wasm-bindgen 0.2.129 at {bindgen}',
                f"cargo install wasm-bindgen-cli --version 0.2.129 --locked --root {shlex.quote(str(ROOT / '.tools'))} (about 15 MB)")
    ok('web/pkg is built') if (ROOT / 'web/pkg/engine_web_bg.wasm').is_file() else missing('web/pkg is not built', 'scripts/build-web.sh, after installing wasm-bindgen')
    ok('target/debug/engine is built') if (ROOT / 'target/debug/engine').is_file() else missing('target/debug/engine is not built', 'cargo build -p engine_cli --locked -j2')


def check_tools():
    for name in ('python3', 'node'):
        path = shutil.which(name)
        status, text = run(path, '--version') if path else (None, '')
        ok(f'{name} {text.strip().split()[-1]}') if status == 0 else missing(name)
    hl = os.environ.get('HL', '')
    if not hl:
        ok('no heavy lock script (optional, HL unset): builds and device commands run without a lock')
    else:
        ok(f'heavy lock {hl}') if Path(hl).is_file() else missing(f'heavy lock script {hl}')
    free = shutil.disk_usage('/').free // 2 ** 30
    ok(f'{free} GiB free (a proof needs 25)') if free >= 25 else missing(f'25 GiB free disk, have {free}', 'developer action: free disk space')


def main():
    check_xcode()
    check_android()
    check_rust()
    check_tools()
    print('\n'.join(lines))
    sys.exit(1 if any(line.startswith('missing:') for line in lines) else 0)


if __name__ == '__main__':
    main()
