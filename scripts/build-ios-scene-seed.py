#!/usr/bin/env python3
"""Rebuild an iOS native export around the Swift UIScene shell (CONT-6).

The winit host does not launch on the iOS 27 SDK: UIKit requires the scene life
cycle. This keeps the export's content and replaces the executable and Info.plist of
`Game.app` with `hosts/ios-scene-seed`, a Swift UIScene shell that drives the Rust
player through the C ABI of `crates/engine_ios_scene`. It re-signs a Simulator app ad
hoc (a device app stays unsigned for sign-ios-dev.py) and rewrites the executable,
plist and signature hashes in export-manifest.json, so check-ios-player.py's
integrity checks pass unchanged. Temporary by design: MH-03a replaces it.

  build-ios-scene-seed.py --export EXPORT_DIR --platform simulator|device --out NEW_DIR

EXPORT_DIR is an `engine export --target ios --backend native` output of the same
platform. Without --project the Rust side is the SDK's built-in player (the Arena
fixture). With --project it is the project's `game::application`, built in a
generated wrapper crate from the project's `.engine/ios-player` manifest, so run
`engine export` for that project first (this path has not been run against a game).
The build identity comes from the export manifest and the authoring identity from the
caller's ENGINE_PROJECT_AUTHORING_ID. One that is empty or unset stays out of cargo's
environment, so the game keeps its local development identity.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SEED = ROOT / 'hosts/ios-scene-seed'
TARGETS = {
    'simulator': {'triple': 'aarch64-apple-ios-sim', 'sdk': 'iphonesimulator', 'swift': 'arm64-apple-ios16.0-simulator'},
    'device': {'triple': 'aarch64-apple-ios', 'sdk': 'iphoneos', 'swift': 'arm64-apple-ios16.0'},
}
SIGNATURE = '_CodeSignature/CodeResources'
IDENTITY_VARIABLES = ('ENGINE_PROJECT_BUILD_ID', 'ENGINE_PROJECT_AUTHORING_ID')
# A project wrapper builds outside this checkout, where rust-toolchain.toml does not apply.
TOOLCHAIN = '+' + re.search(r'channel\s*=\s*"([^"]+)"', (ROOT / 'rust-toolchain.toml').read_text()).group(1)


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def run(command, **kwargs):
    return subprocess.run([str(part) for part in command], check=True, **kwargs)


def output(command):
    return subprocess.check_output([str(part) for part in command], text=True, timeout=60).strip()


def cargo_environment(extra_env, environ=os.environ):
    """The environment cargo runs in. A game reads its identities with option_env!, so an
    empty value is Some("") and the builder rejects it: an identity variable is set only
    when non-empty, and an empty one inherited from the caller is dropped."""
    environment = dict(environ, IPHONEOS_DEPLOYMENT_TARGET='16.0', **extra_env)
    for name in IDENTITY_VARIABLES:
        if not environment.get(name):
            environment.pop(name, None)
    return environment


def cargo_staticlib(directory, package_args, crate, triple, extra_env):
    """Build the staticlib and return (path, native link arguments).

    `rustc --print=native-static-libs` names the frameworks and libraries the Rust
    code needs, so the Swift link does not guess them. Cargo replays that note for an
    unchanged build because the extra rustc argument is part of the fingerprint.
    """
    command = [
        'cargo', TOOLCHAIN, 'rustc', *package_args, '--lib', '--crate-type', 'staticlib', '--release',
        '--locked', '--target', triple, '--message-format=json', '--', '--print=native-static-libs',
    ]
    environment = cargo_environment(extra_env)
    process = subprocess.Popen([str(part) for part in command], cwd=directory, env=environment,
                               stdout=subprocess.PIPE, universal_newlines=True)
    artifact, libraries = None, None
    for line in process.stdout:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get('reason') == 'compiler-artifact' and message['target']['name'] == crate:
            archives = [name for name in message['filenames'] if name.endswith('.a')]
            artifact = archives[0] if archives else artifact
        elif message.get('reason') == 'compiler-message':
            text = message['message']
            if text['message'].startswith('native-static-libs:'):
                libraries = text['message'].split(':', 1)[1].split()
            elif text['level'] == 'error':
                print(text['rendered'], file=sys.stderr)
    if process.wait() != 0:
        raise RuntimeError('cargo failed building the iOS staticlib')
    if artifact is None or libraries is None:
        raise RuntimeError(f'cargo reported no staticlib or no native-static-libs note for {crate}; '
                           f'run `cargo clean -p {crate} --release --target {triple}` and retry')
    return Path(artifact), libraries


def lock_packages(text):
    return set(re.findall(r'name = "([^"]+)"\nversion = "([^"]+)"', text))


def project_wrapper(project, triple, destination):
    """A staticlib wrapper crate for the project, next to the exported iOS build.

    `engine export` writes `.engine/ios-player/Cargo.toml` with toml::to_string, which
    keeps the game dependency, profiles, patches and workspace settings. Python 3.9
    has no TOML parser, so swap its known binary target for a library target and
    fail loudly if that block ever changes shape.
    """
    source = project / '.engine/ios-player'
    if not (source / 'Cargo.toml').is_file():
        raise ValueError(f'{source}/Cargo.toml is missing: run engine export --target ios for the project first')
    manifest = (source / 'Cargo.toml').read_text()
    binary = '[[bin]]\nname = "engine-ios"\npath = "src/main.rs"\n'
    if manifest.count(binary) != 1 or 'engine_ios_scene' in manifest:
        raise ValueError('Unexpected iOS wrapper manifest shape')
    manifest = manifest.replace(binary, '[lib]\ncrate-type = ["staticlib"]\nname = "engine_ios_scene_game"\npath = "src/lib.rs"\n')
    manifest += '\n[dependencies.engine_ios_scene]\ndefault-features = false\nfeatures = ["bind-factory", "lab"]\npath = {}\n'.format(
        json.dumps(str(ROOT / 'crates/engine_ios_scene')))
    (destination / 'src').mkdir(parents=True)
    (destination / 'Cargo.toml').write_text(manifest)
    (destination / 'src/lib.rs').write_text('engine_ios_scene::export_scene_entry!(game::application);\n')
    lock = (source / 'Cargo.lock').read_text()
    (destination / 'Cargo.lock').write_text(lock)
    # Let Cargo add the new path package to the copied lock, then require that it moved no other pin.
    run(['cargo', TOOLCHAIN, 'metadata', '--format-version=1', '--filter-platform', triple], cwd=destination,
        stdout=subprocess.DEVNULL, timeout=600)
    if not lock_packages(lock) <= lock_packages((destination / 'Cargo.lock').read_text()):
        raise ValueError('Resolving the scene wrapper changed locked package versions')


def fill_plist(original):
    """The shell's Info.plist: the exporter's values in the template, plus the scene manifest."""
    values = {
        '@APP_ID@': original['CFBundleIdentifier'],
        '@APP_NAME@': original['CFBundleDisplayName'],
        '@APP_VERSION@': original['CFBundleShortVersionString'],
        '@EXECUTABLE@': original['CFBundleExecutable'],
        '@PLATFORM@': original['CFBundleSupportedPlatforms'][0],
    }

    def fill(value):
        if isinstance(value, dict):
            return {key: fill(item) for key, item in value.items()}
        if isinstance(value, list):
            return [fill(item) for item in value]
        return values.get(value, value) if isinstance(value, str) else value

    info = fill(plistlib.loads((SEED / 'Info.plist.template').read_bytes()))
    changed = [key for key, value in original.items() if info.get(key) != value]
    if changed or set(info) - set(original) != {'UIApplicationSceneManifest'}:
        raise ValueError(f'Info.plist.template no longer matches package-ios.py (differs: {changed})')
    return plistlib.dumps(info)


def check_payloads(app, manifest):
    """The integrity check check-ios-player.py makes, plus the bundle holding exactly the payloads."""
    listed = {item['path']: item for item in manifest['payloads']}
    found = sorted(str(path.relative_to(app)) for path in app.rglob('*') if path.is_file())
    if found != sorted(listed):
        raise ValueError(f'Game.app files differ from the export manifest payloads: {found} vs {sorted(listed)}')
    for path, item in listed.items():
        data = (app / path).read_bytes()
        if len(data) != item['bytes'] or hashlib.sha256(data).hexdigest() != item['sha256']:
            raise ValueError('Package integrity mismatch: ' + path)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--export', type=Path, required=True)
    parser.add_argument('--platform', choices=sorted(TARGETS), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--project', type=Path)
    args = parser.parse_args()
    export, out = args.export.resolve(), args.out.resolve()
    target = TARGETS[args.platform]
    manifest = json.loads((export / 'export-manifest.json').read_text())
    if (manifest['package_kind'], manifest['target'], manifest['platform'], manifest['app']) != (
            'ios_player', 'ios', args.platform, 'Game.app'):
        raise ValueError(f'Expected an iOS {args.platform} native export with Game.app')
    if out.exists():
        raise ValueError('Output must be new')
    out.parent.mkdir(parents=True, exist_ok=True)
    try:
        build(args, export, out, manifest, target)
    except BaseException:
        shutil.rmtree(out, ignore_errors=True)
        raise


def build(args, export, out, manifest, target):
    triple = target['triple']
    shutil.copytree(export, out, symlinks=True)
    app = out / 'Game.app'
    original = plistlib.loads((app / 'Info.plist').read_bytes())
    executable = app / original['CFBundleExecutable']
    replaced = sha256(executable)
    if args.project is None:
        staticlib, libraries = cargo_staticlib(ROOT, ['-p', 'engine_ios_scene', '--features', 'lab'], 'engine_ios_scene', triple, {})
    else:
        project = args.project.resolve()
        wrapper = out / 'build'
        project_wrapper(project, triple, wrapper)
        identity = {'ENGINE_PROJECT_BUILD_ID': manifest['build'].get('simulation_identity') or '',
                    'ENGINE_PROJECT_AUTHORING_ID': os.environ.get('ENGINE_PROJECT_AUTHORING_ID', ''),
                    'CARGO_TARGET_DIR': str(project / '.engine/desktop-target')}
        staticlib, libraries = cargo_staticlib(wrapper, [], 'engine_ios_scene_game', triple, identity)
    with tempfile.TemporaryDirectory(prefix='ios-scene-seed-') as scratch:
        shell = Path(scratch) / 'shell'
        sources = sorted(SEED.glob('*.swift'))
        run(['xcrun', '-sdk', target['sdk'], 'swiftc', '-target', target['swift'], '-swift-version', '5',
             '-parse-as-library', '-O', '-module-name', 'EngineSceneSeed',
             '-import-objc-header', SEED / 'engine_scene.h', *sources, staticlib, *libraries,
             '-Xlinker', '-dead_strip', '-o', shell], timeout=900)
        shutil.copy2(shell, executable)
    executable.chmod(0o755)
    expected = 'IOSSIMULATOR' if args.platform == 'simulator' else 'IOS'
    platforms = [line.split()[-1] for line in output(['xcrun', 'vtool', '-show-build', executable]).splitlines()
                 if line.strip().startswith('platform ')]
    if platforms != [expected]:
        raise ValueError(f'Shell platform {platforms} does not match {expected}')
    (app / 'Info.plist').write_bytes(fill_plist(original))
    if args.platform == 'simulator':
        run(['codesign', '--force', '--sign', '-', '--timestamp=none', app], timeout=60)
        run(['codesign', '--verify', '--strict', app], timeout=30)
    else:
        # The linker ad-hoc signs; a device package must not imply a usable identity.
        run(['codesign', '--remove-signature', executable], timeout=30)
    rewritten = []
    for item in manifest['payloads']:
        if item['path'] in (executable.name, 'Info.plist', SIGNATURE):
            data = (app / item['path']).read_bytes()
            item['bytes'], item['sha256'] = len(data), hashlib.sha256(data).hexdigest()
            rewritten.append(item['path'])
    check_payloads(app, manifest)
    (out / 'export-manifest.json').write_text(json.dumps(manifest, indent=2, sort_keys=True))
    version = output(['xcodebuild', '-version']).splitlines()
    (out / 'scene-seed.json').write_text(json.dumps({
        'format': 'engine.ios-scene-seed@1',
        'platform': args.platform,
        'target': triple,
        'xcode': '{} ({})'.format(version[0].replace('Xcode ', ''), version[1].replace('Build version ', '')),
        'developer_dir': output(['xcode-select', '-p']),
        'swiftc': output(['xcrun', 'swiftc', '--version']).splitlines()[0],
        'staticlib': {'sha256': sha256(staticlib), 'bytes': staticlib.stat().st_size},
        'native_static_libs': libraries,
        'swift_sources': {path.name: sha256(path) for path in sorted(SEED.glob('*'))},
        'executable': {'path': executable.name, 'sha256': sha256(executable), 'bytes': executable.stat().st_size},
        'replaced_executable_sha256': replaced,
        'rewritten_payloads': rewritten,
        'export_manifest_build': 'unchanged: still describes the replaced winit executable',
        'project': str(args.project.resolve()) if args.project else None,
        'source_export': str(export),
    }, indent=2, sort_keys=True) + '\n')


if __name__ == '__main__':
    main()
