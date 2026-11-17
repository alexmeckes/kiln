#!/usr/bin/env python3
"""Build, validate and launch `engine.lab-request@1` lab runs (SPK-2; Python 3.9, standard library only).

    lab_request.py build --mode M --duration-s N --run-id ID [--report-interval-ms N] [--trace TAPE]
                         [--scenario FILE] [--fault-panic-after-s N | --fault-abort-after-s N]
                         [--render-scale 1|0.5] [--pacing auto|active] --out request.json
    lab_request.py launch --platform android|ios-device|ios-sim --device ID --app APP
                          --request request.json [--push FILE ...] [--dry-run]

`build` checks the request against schemas/lab-request-1.json (and device-lab.md v1's cross-field
rules, which the schema states with if/then), writes the JSON compactly to --out and prints the
unpadded base64url of exactly those bytes: the transport string of spikes.md section 3.1. `launch`
re-validates the file, pushes tapes and scenarios into the app's lab directory (each file's sha256
must be the one the request names), prints the exact launch command, then runs it. It stops the
named app first so the process reads the new request, and clears the previous run's outputs
(OUTPUT_FILES; pushed tapes and scenarios stay) so that a pull right after the launch can only
find what the new run writes. devicectl cannot delete a file, so on an iPhone it replaces
report.json with PLACEHOLDER_REPORT, which pull_report.py never accepts; the app clears the same
files when it opens the lab. It only ever touches an app id from the fixture allowlist
(scripts/mobile/fixture_ids.py once SPK-1 is merged, else the two fixed ids).

This module is also the schema checker pull_report.py and check-lab-report.py use: `validate` is a
small JSON Schema subset (type, enum, const, required, properties, additionalProperties, items,
bounds, pattern, $ref into $defs, allOf, oneOf, not, if/then/else).
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
SCHEMAS = HERE / 'schemas'
FIXED_APP_IDS = ('com.engine.mobilefixture', 'com.engine.w64spike')
MAX_REQUEST_BYTES = 8 * 1024
PLATFORMS = ('android', 'ios-device', 'ios-sim')
ACTIVITY = 'android.app.NativeActivity'  # the development APK's launcher; the template build's is resolved by scripts/mobile/launcher.py
LAB_DIR_ANDROID = '/sdcard/Android/data/{app}/files/engine-lab'
LAB_DIR_IOS = 'Documents/engine-lab'  # in the app's data container, on the iPhone and the Simulator
# A run's outputs and the writer's temporary files: the list `Lab::open_with` (native/mobile/lab.rs)
# clears when the app opens the lab.
OUTPUT_FILES = ('report.json', 'report.json.tmp', 'frames.bin', 'frames.bin.tmp', 'full-report.json')
# What launch leaves as report.json on an iPhone until the app replaces it: never complete, never valid.
PLACEHOLDER_REPORT = {'complete': False, 'placeholder': 'lab_request.py launch: the launched app has not opened the lab yet'}


class LabError(Exception):
    """A request or launch problem to report without a traceback."""


# -- schema validation -----------------------------------------------------------------------

def load_schema(name):
    return json.loads((SCHEMAS / name).read_text())


def _is_type(value, name):
    if name == 'null':
        return value is None
    if name == 'boolean':
        return isinstance(value, bool)
    if name == 'integer':
        return isinstance(value, int) and not isinstance(value, bool)
    if name == 'number':
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if name == 'string':
        return isinstance(value, str)
    if name == 'array':
        return isinstance(value, list)
    if name == 'object':
        return isinstance(value, dict)
    raise ValueError(f'unsupported schema type {name}')


def _same(value, expected):
    """JSON equality that keeps true apart from 1 and accepts 1 for 1.0."""
    return value == expected and isinstance(value, bool) == isinstance(expected, bool)


def validate(value, schema, root=None, path='$'):
    """Problems of `value` against `schema`, as 'path: message' strings (empty when valid)."""
    root = schema if root is None else root
    if '$ref' in schema:
        target = root
        for part in schema['$ref'].lstrip('#/').split('/'):
            target = target[part]
        return validate(value, target, root, path)
    problems = []
    if 'type' in schema:
        names = schema['type'] if isinstance(schema['type'], list) else [schema['type']]
        if not any(_is_type(value, name) for name in names):
            return [f'{path}: expected {"|".join(names)}, got {type(value).__name__}']
    if 'const' in schema and not _same(value, schema['const']):
        problems.append(f'{path}: must be {json.dumps(schema["const"])}')
    if 'enum' in schema and not any(_same(value, option) for option in schema['enum']):
        problems.append(f'{path}: {json.dumps(value)} is not one of {json.dumps(schema["enum"])}')
    if isinstance(value, str):
        if len(value) < schema.get('minLength', 0):
            problems.append(f'{path}: shorter than {schema["minLength"]}')
        if len(value) > schema.get('maxLength', len(value)):
            problems.append(f'{path}: longer than {schema["maxLength"]}')
        if 'pattern' in schema and not re.search(schema['pattern'], value):
            problems.append(f'{path}: does not match {schema["pattern"]}')
    if _is_type(value, 'number'):
        if 'minimum' in schema and value < schema['minimum']:
            problems.append(f'{path}: below {schema["minimum"]}')
        if 'maximum' in schema and value > schema['maximum']:
            problems.append(f'{path}: above {schema["maximum"]}')
        if 'exclusiveMinimum' in schema and value <= schema['exclusiveMinimum']:
            problems.append(f'{path}: not above {schema["exclusiveMinimum"]}')
    if isinstance(value, list):
        if len(value) < schema.get('minItems', 0):
            problems.append(f'{path}: fewer than {schema["minItems"]} items')
        if len(value) > schema.get('maxItems', len(value)):
            problems.append(f'{path}: more than {schema["maxItems"]} items')
        if schema.get('uniqueItems') and len({json.dumps(item, sort_keys=True) for item in value}) != len(value):
            problems.append(f'{path}: items are not unique')
        if 'items' in schema:
            for index, item in enumerate(value):
                problems.extend(validate(item, schema['items'], root, f'{path}[{index}]'))
                if len(problems) > 20:
                    return problems
    if isinstance(value, dict):
        for key in schema.get('required', []):
            if key not in value:
                problems.append(f'{path}: missing "{key}"')
        properties = schema.get('properties', {})
        for key, item in value.items():
            if key in properties:
                problems.extend(validate(item, properties[key], root, f'{path}.{key}'))
            elif schema.get('additionalProperties') is False:
                problems.append(f'{path}: unknown field "{key}"')
    for sub in schema.get('allOf', []):
        problems.extend(validate(value, sub, root, path))
    if 'oneOf' in schema:
        matching = sum(1 for sub in schema['oneOf'] if not validate(value, sub, root, path))
        if matching != 1:
            problems.append(f'{path}: must match exactly one alternative (matched {matching})')
    if 'not' in schema and not validate(value, schema['not'], root, path):
        problems.append(f'{path}: forbidden here')
    if 'if' in schema:
        branch = 'then' if not validate(value, schema['if'], root, path) else 'else'
        if branch in schema:
            problems.extend(validate(value, schema[branch], root, path))
    return problems


def request_problems(request):
    return validate(request, load_schema('lab-request-1.json'))


def report_problems(report):
    return validate(report, load_schema('lab-report-1.json'))


# -- request ---------------------------------------------------------------------------------

def sha256_file(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def encode_request(data):
    """Unpadded base64url of the request bytes."""
    return base64.urlsafe_b64encode(data).decode('ascii').rstrip('=')


def decode_request(text):
    text = text.strip()
    if not re.fullmatch(r'[A-Za-z0-9_-]*', text) or len(text) % 4 == 1:
        raise LabError('not unpadded base64url')
    return base64.urlsafe_b64decode(text + '=' * (-len(text) % 4))


def parse_validation(text):
    """The request's `validation` value for `full` or `periodic:N` (N 1 to 600), or LabError."""
    if text == 'full':
        return 'full'
    match = re.fullmatch(r'periodic:([0-9]{1,3})', text)
    if not match or not 1 <= int(match.group(1)) <= 600:
        raise LabError(f'validation must be full or periodic:N with N 1 to 600, not {text!r}')
    return {'periodic': int(match.group(1))}


def build_request(args):
    request = {'format': 'engine.lab-request@1', 'run_id': args.run_id, 'mode': args.mode, 'duration_s': args.duration_s}
    if args.report_interval_ms is not None:
        request['report_interval_ms'] = args.report_interval_ms
    for flag, key, directory in ((args.trace, 'trace', 'tapes'), (args.scenario, 'scenario', 'scenarios')):
        if flag is None:
            continue
        path = Path(flag)
        if not path.is_file():
            raise LabError(f'{flag}: no such file')
        digest = sha256_file(path)
        relative = f'{directory}/{path.stem}.json'
        request[key] = {'tape' if key == 'trace' else 'sha256': digest, 'path': relative}
    if args.fault_panic_after_s is not None and args.fault_abort_after_s is not None:
        raise LabError('use one of --fault-panic-after-s, --fault-abort-after-s')
    if args.fault_panic_after_s is not None:
        request['fault'] = {'panic_after_s': args.fault_panic_after_s}
    if args.fault_abort_after_s is not None:
        request['fault'] = {'abort_after_s': args.fault_abort_after_s}
    if args.render_scale is not None:
        request['host'] = {'render_scale': args.render_scale}
    validation = parse_validation(args.validation)
    if validation != 'full':
        request['validation'] = validation
    if args.presentation_faults is not None:
        request['presentation_faults'] = args.presentation_faults.split(',')
    if args.pacing == 'active':
        request['pacing'] = 'active'
    return request


def read_request(path):
    """(bytes, request) of a request file, validated: what launch sends is what was checked."""
    data = Path(path).read_bytes()
    if len(data) > MAX_REQUEST_BYTES:
        raise LabError(f'{path}: request exceeds {MAX_REQUEST_BYTES} bytes')
    try:
        request = json.loads(data)
    except ValueError as error:
        raise LabError(f'{path}: not JSON ({error})')
    problems = request_problems(request)
    if problems:
        raise LabError(f'{path}: invalid lab request:\n  ' + '\n  '.join(problems))
    return data, request


# -- app ids ---------------------------------------------------------------------------------

def check_app(app):
    """The app id to act on, or LabError. Lab scripts never touch another app."""
    mobile = HERE.parent / 'mobile'
    if (mobile / 'fixture_ids.py').is_file():
        sys.path.insert(0, str(mobile))
        try:
            import fixture_ids
            return fixture_ids.resolve(app)
        except ValueError as error:
            raise LabError(str(error))
        finally:
            sys.path.pop(0)
    if app not in FIXED_APP_IDS:
        raise LabError(f'{app} is not an allowed lab app id (allowed: {", ".join(FIXED_APP_IDS)})')
    return app


# -- launch ----------------------------------------------------------------------------------

def adb_binary():
    return os.environ.get('ADB') or shutil.which('adb') or 'adb'


def pushes(request, files):
    """[(local path, relative destination)]: each file must be the tape or scenario the request names by sha256."""
    wanted = {}
    if 'trace' in request:
        wanted[request['trace']['tape']] = request['trace']['path']
    if 'scenario' in request:
        wanted[request['scenario']['sha256']] = request['scenario']['path']
    out = []
    for name in files:
        path = Path(name)
        if not path.is_file():
            raise LabError(f'{name}: no such file')
        digest = sha256_file(path)
        if digest not in wanted:
            raise LabError(f'{name}: sha256 {digest} is neither the request\'s tape nor its scenario')
        out.append((path, wanted[digest]))
    return out


def is_placeholder(report):
    return report == PLACEHOLDER_REPORT


def launch_component(device, app):
    """`package/Class` of the app's launcher activity on an Android device (NativeActivity when the device cannot say)."""
    sys.path.insert(0, str(HERE.parent / 'mobile'))
    try:
        import launcher
        return launcher.component(adb_binary(), device, app)
    finally:
        sys.path.pop(0)


def android_lab_dirs(base, relatives):
    """The `adb shell` script that creates the lab directory and the pushed files' directories.

    A directory the shell creates under Android/data is shell:ext_data_rw 2770, which the app's
    own uid cannot enter (EI-697: a fresh install's scenario was `scenario_missing` and report.json
    `Permission denied`). Android hands `Android/data/<app>/files` to the app when it starts, but
    never the lab's own directories, so every one the shell owns is made 2777; one the app made
    stays as it is. Android/data is per-app storage, so this opens nothing to other apps."""
    dirs = [base]
    for relative in relatives:
        parts = relative.split('/')[:-1]
        dirs += [f'{base}/{"/".join(parts[:i + 1])}' for i in range(len(parts))]
    dirs = list(dict.fromkeys(dirs))
    return (f'mkdir -p {base.rsplit("/", 1)[0]} && for d in {" ".join(dirs)}; '
            'do { [ -d $d ] || mkdir $d; } && { [ ! -O $d ] || chmod 2777 $d; } || exit 1; done')


def plan(platform, device, app, b64, request, files, placeholder):
    """The commands of a launch as (description, argv, extra environment) steps; nothing runs here.

    `placeholder` is the local file holding PLACEHOLDER_REPORT that an iPhone launch copies over
    the previous run's report.json."""
    steps = []
    uploads = pushes(request, files)
    if platform == 'android':
        adb = [adb_binary(), '-s', device]
        steps.append(('stop the app so it reads the new request', adb + ['shell', 'am', 'force-stop', app], None))
        base = LAB_DIR_ANDROID.format(app=app)
        steps.append(("clear the previous run's outputs", adb + ['shell', 'rm', '-f'] + [f'{base}/{name}' for name in OUTPUT_FILES], None))
        if uploads:
            steps.append(('create the lab directories the app can enter', adb + ['shell', android_lab_dirs(base, [r for _, r in uploads])], None))
        for local, relative in uploads:
            steps.append((f'push {relative}', adb + ['push', str(local), f'{base}/{relative}'], None))
        steps.append(('launch', adb + ['shell', 'am', 'start', '-n', launch_component(device, app), '--es', 'engine.lab', b64], None))
    elif platform == 'ios-device':
        devicectl = ['xcrun', 'devicectl', 'device']
        for local, relative in uploads:
            steps.append((f'push {relative}', devicectl + ['copy', 'to', '--device', device, '--domain-type', 'appDataContainer', '--domain-identifier', app,
                                                           '--source', str(local), '--destination', f'{LAB_DIR_IOS}/{relative}'], None))
        steps.append(("replace the previous run's report.json with a placeholder (devicectl cannot delete files)",
                      devicectl + ['copy', 'to', '--device', device, '--domain-type', 'appDataContainer', '--domain-identifier', app,
                                   '--source', str(placeholder), '--destination', f'{LAB_DIR_IOS}/report.json'], None))
        steps.append(('launch', devicectl + ['process', 'launch', '--device', device, '--terminate-existing', '--environment-variables',
                                             json.dumps({'ENGINE_LAB': b64}), app], None))
    else:
        steps.append(("stop the app and clear the previous run's outputs", ['simctl-clear', device, app], None))
        for local, relative in uploads:
            steps.append((f'push {relative}', ['simctl-copy', device, app, str(local), relative], None))
        steps.append(('launch', ['xcrun', 'simctl', 'launch', '--terminate-running-process', device, app], {'SIMCTL_CHILD_ENGINE_LAB': b64}))
    return steps


def simulator_lab_dir(device, app):
    """The Simulator's lab directory: plain files in the app's data container."""
    container = subprocess.run(['xcrun', 'simctl', 'get_app_container', device, app, 'data'], check=True,
                               stdout=subprocess.PIPE, text=True).stdout.strip()
    return Path(container) / LAB_DIR_IOS


def simulator_copy(device, app, local, relative):
    destination = simulator_lab_dir(device, app) / relative
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(local, destination)


def simulator_clear(device, app):
    """Stop the app (it may not be running), then delete its previous run's outputs."""
    subprocess.run(['xcrun', 'simctl', 'terminate', device, app], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    directory = simulator_lab_dir(device, app)
    for name in OUTPUT_FILES:
        (directory / name).unlink(missing_ok=True)


def show(argv, env):
    if argv[0] == 'simctl-copy':
        _, device, app, local, relative = argv
        return f'cp {local} "$(xcrun simctl get_app_container {device} {app} data)/{LAB_DIR_IOS}/{relative}"'
    if argv[0] == 'simctl-clear':
        _, device, app = argv
        return (f'xcrun simctl terminate {device} {app}; '
                f'(cd "$(xcrun simctl get_app_container {device} {app} data)/{LAB_DIR_IOS}" 2>/dev/null && rm -f {" ".join(OUTPUT_FILES)})')
    prefix = ' '.join(f'{k}={v}' for k, v in (env or {}).items())
    return (prefix + ' ' if prefix else '') + ' '.join(argv)


def launch(args):
    app = check_app(args.app)
    data, request = read_request(args.request)
    b64 = encode_request(data)
    with tempfile.TemporaryDirectory(prefix='lab-launch-') as scratch:
        placeholder = Path(scratch) / 'report.json'
        placeholder.write_text(json.dumps(PLACEHOLDER_REPORT))
        for description, argv, env in plan(args.platform, args.device, app, b64, request, args.push or [], placeholder):
            print(f'# {description}')
            print(show(argv, env))
            if args.dry_run:
                continue
            if argv[0] == 'simctl-copy':
                simulator_copy(*argv[1:])
            elif argv[0] == 'simctl-clear':
                simulator_clear(*argv[1:])
            else:
                subprocess.run(argv, check=True, env=dict(os.environ, **env) if env else None)
    if 'trace' in request and not any(Path(f).is_file() and sha256_file(f) == request['trace']['tape'] for f in args.push or []):
        print(f'# note: {request["trace"]["path"]} was not pushed by this call; the app refuses the run if it is missing or differs', file=sys.stderr)
    return 0


def build(args):
    request = build_request(args)
    problems = request_problems(request)
    if problems:
        raise LabError('invalid lab request:\n  ' + '\n  '.join(problems))
    data = json.dumps(request, separators=(',', ':')).encode()
    if len(data) > MAX_REQUEST_BYTES:
        raise LabError(f'request exceeds {MAX_REQUEST_BYTES} bytes')
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
    print(encode_request(data))
    return 0


def parser():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    b = commands.add_parser('build', help='validate a request, write it, print its base64url')
    b.add_argument('--mode', required=True, choices=('play', 'soak', 'headless_profile', 'fault'))
    b.add_argument('--duration-s', required=True, type=int)
    b.add_argument('--run-id', required=True)
    b.add_argument('--report-interval-ms', type=int)
    b.add_argument('--trace', help='input tape file (its sha256 goes into the request)')
    b.add_argument('--scenario', help='headless scenario file (headless_profile only)')
    b.add_argument('--fault-panic-after-s', type=int)
    b.add_argument('--fault-abort-after-s', type=int)
    b.add_argument('--render-scale', type=float, choices=(1.0, 0.5))
    b.add_argument('--validation', default='full', help='full or periodic:N (headless_profile only; default full, omitted from the request)')
    b.add_argument('--presentation-faults', metavar='K1,K2', help='kinds to fail on purpose (mesh, texture, audio, material_program, instance_table; lab builds, play and soak only)')
    b.add_argument('--pacing', choices=('auto', 'active'), default='auto', help='active holds the frame pacer Active while the run records (play and soak only); auto (default) is left out of the request')
    b.add_argument('--out', required=True)
    b.set_defaults(run=build)
    l = commands.add_parser('launch', help='push tapes, print and run the launch command')
    l.add_argument('--platform', required=True, choices=PLATFORMS)
    l.add_argument('--device', required=True, help='adb serial or device/Simulator UDID')
    l.add_argument('--app', required=True)
    l.add_argument('--request', required=True)
    l.add_argument('--push', action='append', metavar='FILE', help='tape or scenario file named by the request (repeatable)')
    l.add_argument('--dry-run', action='store_true', help='print the commands, run nothing')
    l.set_defaults(run=launch)
    return parser


def main(argv=None):
    args = parser().parse_args(argv)
    try:
        return args.run(args)
    except LabError as error:
        print(f'lab_request: {error}', file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as error:
        print(f'lab_request: command failed with exit {error.returncode}: {show(error.cmd, None)}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
