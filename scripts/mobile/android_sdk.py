#!/usr/bin/env python3
"""Choose the Android build-tools and platform directories (SPK-1; Python 3.9, standard library only).

One rule, shared with the Rust doctor in crates/engine_cli/src/doctor/prerequisites.rs:

* build-tools: ENGINE_ANDROID_BUILD_TOOLS (a directory name such as 36.1.0) if set, else the
  highest installed build-tools/<v> with v >= 35.0.0 that contains aapt, zipalign and apksigner.
* platform: ENGINE_ANDROID_PLATFORM (a directory name such as android-36) if set, else the
  highest installed platforms/android-<n> with n >= 35 that contains android.jar.

The APK manifest keeps targetSdkVersion 35 and minSdkVersion 26 whichever build-tools build it.
`python3 android_sdk.py [--sdk DIR]` prints the choice as `build_tools=<v>` and `platform=<name>`
and exits 1 with one `missing:` line per unresolved item. It never installs anything.
"""
import argparse
import os
from pathlib import Path
import re
import sys

MIN_BUILD_TOOLS = '35.0.0'
MIN_PLATFORM = '35'
BUILD_TOOLS_FILES = ('aapt', 'zipalign', 'apksigner')
_NUMERIC = re.compile(r'[0-9]+(\.[0-9]+)*', re.ASCII)


def version_key(name):
    """'36.1.0' -> (36, 1, 0); a name with a non-numeric part (36.0.0-rc1) is not a release -> None."""
    return tuple(int(part) for part in name.split('.')) if _NUMERIC.fullmatch(name) else None


def _highest(directory, prefix, minimum, usable):
    best = None
    try:
        names = sorted(os.listdir(directory))[:256]
    except OSError:
        return None
    for name in names:
        key = version_key(name[len(prefix):]) if name.startswith(prefix) else None
        if key is None or key < version_key(minimum) or not usable(Path(directory) / name):
            continue
        if best is None or key > best[0]:
            best = (key, name)
    return best[1] if best else None


def choose(sdk, environ=None):
    """Return {'build_tools', 'platform', 'missing'}: directory names (None when unresolved) and findings."""
    environ = os.environ if environ is None else environ
    sdk = Path(sdk) if sdk else None
    build_tools = environ.get('ENGINE_ANDROID_BUILD_TOOLS') or (sdk and _highest(
        sdk / 'build-tools', '', MIN_BUILD_TOOLS,
        lambda d: all((d / tool).is_file() for tool in BUILD_TOOLS_FILES)))
    platform = environ.get('ENGINE_ANDROID_PLATFORM') or (sdk and _highest(
        sdk / 'platforms', 'android-', MIN_PLATFORM, lambda d: (d / 'android.jar').is_file()))
    where = sdk or '$ANDROID_HOME (unset)'
    missing = []
    if not build_tools:
        missing.append(f'Android build-tools >= {MIN_BUILD_TOOLS} with {", ".join(BUILD_TOOLS_FILES)} under {where}/build-tools')
    if not platform:
        missing.append(f'Android platform android-{MIN_PLATFORM} or newer with android.jar under {where}/platforms')
    return {'build_tools': build_tools or None, 'platform': platform or None, 'missing': missing}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sdk', default=os.environ.get('ANDROID_HOME'))
    choice = choose(parser.parse_args().sdk)
    for key in ('build_tools', 'platform'):
        if choice[key]:
            print(f'{key}={choice[key]}')
    for line in choice['missing']:
        print('missing: ' + line)
    sys.exit(1 if choice['missing'] else 0)


if __name__ == '__main__':
    main()
