#!/usr/bin/env python3
"""Package a cross-built Rust executable as a Simulator or unsigned device app.

No Xcode DerivedData copy or project-specific renderer is needed. Device signing
and provisioning are explicit downstream distribution steps, never inferred.
"""
import argparse
import json
import plistlib
from pathlib import Path
import shutil
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('resources', 'executable', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--sdk', choices=['iphonesimulator', 'iphoneos'], required=True)
    args = parser.parse_args()
    if args.output.exists():
        raise ValueError('iOS output must be new')
    simulator = args.sdk == 'iphonesimulator'
    build = subprocess.check_output(['xcrun', 'vtool', '-show-build', str(args.executable)], text=True, timeout=30)
    expected = 'IOSSIMULATOR' if simulator else 'IOS'
    platforms = [line.split()[-1] for line in build.splitlines() if line.strip().startswith('platform ')]
    if platforms != [expected]:
        raise ValueError(f'Executable platform {platforms} does not match {expected}')
    arch = subprocess.check_output(['xcrun', 'lipo', '-archs', str(args.executable)], text=True, timeout=30).strip()
    if arch != 'arm64':
        raise ValueError('Initial iOS export requires a single arm64 executable')
    config = json.loads((args.resources / 'desktop.json').read_text())
    args.output.mkdir()
    # Resources is reserved by Apple's bundle-layout detection (case-insensitive).
    # A top-level directory with that name makes this flat iOS bundle ambiguous.
    shutil.copytree(args.resources, args.output / 'EngineContent')
    binary = args.output / 'engine-ios'
    shutil.copy2(args.executable, binary)
    binary.chmod(0o755)
    info = {
        'CFBundleIdentifier': config['app_id'],
        'CFBundleDisplayName': config['app_name'],
        'CFBundleName': config['app_name'],
        'CFBundleExecutable': 'engine-ios',
        'CFBundlePackageType': 'APPL',
        'CFBundleInfoDictionaryVersion': '6.0',
        'CFBundleShortVersionString': config['app_version'],
        'CFBundleVersion': '1',
        'CFBundleSupportedPlatforms': ['iPhoneSimulator' if simulator else 'iPhoneOS'],
        'MinimumOSVersion': '16.0',
        'LSRequiresIPhoneOS': True,
        'UIDeviceFamily': [1, 2],
        'UIRequiredDeviceCapabilities': ['arm64', 'metal'],
        'UILaunchScreen': {},
        'UISupportedInterfaceOrientations': ['UIInterfaceOrientationPortrait', 'UIInterfaceOrientationLandscapeLeft', 'UIInterfaceOrientationLandscapeRight'],
        'UIApplicationSupportsIndirectInputEvents': True,
        'NSHighResolutionCapable': True,
    }
    (args.output / 'Info.plist').write_bytes(plistlib.dumps(info))
    if simulator:
        subprocess.run(['codesign', '--force', '--sign', '-', '--timestamp=none', str(args.output)], check=True, timeout=60)
        subprocess.run(['codesign', '--verify', '--strict', str(args.output)], check=True, timeout=30)
    else:
        # Rust's linker may attach an ad-hoc signature. A device package must not
        # imply a usable development identity or provisioning profile.
        subprocess.run(['codesign', '--remove-signature', str(binary)], check=True, timeout=30)


if __name__ == '__main__':
    main()
