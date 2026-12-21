#!/usr/bin/env python3
"""Re-sign an unsigned iOS device app with a development identity and provisioning profile (SPK-1).

  sign-ios-dev.py --list
  sign-ios-dev.py --app Game.app --identity SHA1 --profile FILE.mobileprovision --output NEW.app [--device UDID]

The developer chooses the identity and the profile (U-03); this tool never picks one, creates one, signs
in, or lets Xcode update provisioning (it never passes -allowProvisioningUpdates). `--list` only prints
`security find-identity -v -p codesigning` and the profiles in Xcode's profile folders; it changes nothing.

Signing copies the app, embeds the profile, derives the entitlements from the profile (`security cms -D -i`),
checks that the profile's application-identifier is `<team>.<bundle id>`, that it has not expired, that the
chosen identity's certificate is one the profile lists and, with --device, that the profile provisions that
device. It then runs `codesign --force --sign SHA1 --entitlements FILE --timestamp=none` and
`codesign --verify --strict`. The bundle id must be an allowlisted fixture app id (scripts/mobile).
"""
import argparse
import datetime
import hashlib
import json
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'mobile'))
from fixture_ids import allowed_ids  # noqa: E402

PROFILE_DIRS = (Path.home() / 'Library/Developer/Xcode/UserData/Provisioning Profiles',
                Path.home() / 'Library/MobileDevice/Provisioning Profiles')
SHA1 = re.compile(r'[0-9A-Fa-f]{40}')


def decode_profile(path):
    """The profile's plist, read from its CMS envelope by `security cms -D -i`."""
    data = subprocess.run(['security', 'cms', '-D', '-i', str(path)], check=True, capture_output=True, timeout=30).stdout
    return plistlib.loads(data)


def application_identifier_matches(pattern, team, bundle_id):
    """`TEAM.bundle.id` exactly, or a wildcard profile `TEAM.*` / `TEAM.prefix.*`."""
    full = f'{team}.{bundle_id}'
    return pattern == full or (pattern.endswith('*') and full.startswith(pattern[:-1]) and pattern.startswith(team + '.'))


def profile_problems(profile, bundle_id, identity_sha1, device=None, now=None):
    """Every reason this profile cannot sign this app for this identity (and device); empty when it can."""
    problems = []
    now = now or datetime.datetime.utcnow()
    entitlements = profile.get('Entitlements') or {}
    team = (profile.get('TeamIdentifier') or [None])[0]
    pattern = entitlements.get('application-identifier', '')
    if not team or not application_identifier_matches(pattern, team, bundle_id):
        problems.append(f'profile application-identifier {pattern!r} does not match {team}.{bundle_id}')
    expires = profile.get('ExpirationDate')
    if expires is not None and expires.replace(tzinfo=None) <= now:
        problems.append(f'profile expired {expires}')
    certificates = [hashlib.sha1(c).hexdigest().upper() for c in profile.get('DeveloperCertificates') or []]
    if identity_sha1.upper() not in certificates:
        problems.append(f'identity {identity_sha1.upper()} is not one of the profile certificates')
    if device is not None and device.lower() not in [d.lower() for d in profile.get('ProvisionedDevices') or []]:
        problems.append(f'profile does not provision device {device}')
    return problems


def valid_identities():
    output = subprocess.run(['security', 'find-identity', '-v', '-p', 'codesigning'], capture_output=True, text=True, timeout=30).stdout
    return {m.group(1).upper(): m.group(2) for m in re.finditer(r'^\s*\d+\)\s+([0-9A-Fa-f]{40})\s+"(.*)"', output, re.MULTILINE)}, output


def list_available():
    identities, output = valid_identities()
    print('Signing identities (security find-identity -v -p codesigning):')
    print(output.strip() or '  none')
    found = 0
    print('Provisioning profiles:')
    for folder in PROFILE_DIRS:
        for path in sorted(folder.glob('*.mobileprovision')) if folder.is_dir() else []:
            try:
                profile = decode_profile(path)
            except (subprocess.SubprocessError, plistlib.InvalidFileException, ValueError) as error:
                print(f'  {path.name}: unreadable ({error})')
                continue
            found += 1
            certs = [hashlib.sha1(c).hexdigest().upper() for c in profile.get('DeveloperCertificates') or []]
            print(f"  {path}\n    name={profile.get('Name')} team={(profile.get('TeamIdentifier') or ['?'])[0]} "
                  f"app-id={(profile.get('Entitlements') or {}).get('application-identifier')} expires={profile.get('ExpirationDate')} "
                  f"devices={len(profile.get('ProvisionedDevices') or [])} identities={[c for c in certs if c in identities]}")
    if not found:
        print('  none')


def sign(args):
    app, output, profile_path = Path(args.app), Path(args.output), Path(args.profile)
    info = plistlib.loads((app / 'Info.plist').read_bytes())
    bundle_id = info['CFBundleIdentifier']
    if bundle_id not in allowed_ids():
        raise ValueError(f'{bundle_id} is not an allowlisted fixture app id')
    if not SHA1.fullmatch(args.identity):
        raise ValueError('--identity must be the 40-hex SHA-1 of an identity listed by --list')
    identities, _ = valid_identities()
    if args.identity.upper() not in identities:
        raise ValueError(f'identity {args.identity.upper()} is not a valid codesigning identity on this Mac (see --list)')
    if output.exists() or output.suffix != '.app':
        raise ValueError('--output must be a new path ending in .app')
    if any(p.suffix in ('.framework', '.appex', '.dylib') for p in app.rglob('*')):
        raise ValueError('nested code is outside this tool: it signs the flat cargo-built bundle only')
    profile = decode_profile(profile_path)
    problems = profile_problems(profile, bundle_id, args.identity, args.device)
    if problems:
        raise ValueError('; '.join(problems))
    shutil.copytree(app, output, symlinks=True)
    try:
        shutil.rmtree(output / '_CodeSignature', ignore_errors=True)
        shutil.copyfile(profile_path, output / 'embedded.mobileprovision')
        with tempfile.TemporaryDirectory(prefix='ios-entitlements-') as temp:
            entitlements = Path(temp) / 'entitlements.plist'
            entitlements.write_bytes(plistlib.dumps(profile['Entitlements']))
            subprocess.run(['codesign', '--force', '--sign', args.identity.upper(), '--entitlements', str(entitlements),
                            '--timestamp=none', str(output)], check=True, timeout=120)
        subprocess.run(['codesign', '--verify', '--strict', '--verbose=2', str(output)], check=True, timeout=60)
    except BaseException:
        shutil.rmtree(output, ignore_errors=True)  # never leave a half-signed app behind
        raise
    print(json.dumps({'signed_app': str(output), 'bundle_id': bundle_id, 'team': profile['TeamIdentifier'][0],
                      'profile_name': profile.get('Name'), 'profile_uuid': profile.get('UUID'),
                      'expires': str(profile.get('ExpirationDate')), 'device_provisioned': args.device is not None}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--list', action='store_true', help='print identities and profiles; change nothing')
    parser.add_argument('--app', type=Path)
    parser.add_argument('--identity', help='SHA-1 of the development identity the developer chose')
    parser.add_argument('--profile', type=Path, help='the .mobileprovision the developer chose')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--device', help='require the profile to provision this UDID')
    args = parser.parse_args()
    if args.list:
        list_available()
        return
    if not (args.app and args.identity and args.profile and args.output):
        parser.error('signing needs --app, --identity, --profile and --output (this tool never chooses them)')
    sign(args)


if __name__ == '__main__':
    main()
