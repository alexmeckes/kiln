#!/usr/bin/env python3
"""Verify fixed Engine::state_hash replays against one cross-platform reference."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXPECTED = ROOT / "crates/engine_runtime/examples/support/determinism_expected.json"
REPORTS = ROOT / "test-results/determinism-replays"
EXAMPLE = "determinism_replays"
PACKAGES = ("-p", "engine_runtime")
NAMES = ("script", "physics3d", "physics2d", "animation", "navigation2d",
         "navigation3d", "particles", "mixed")
CADENCE = 12
TICKS = range(25)
SAMPLES = TICKS[::CADENCE]
HASH = re.compile(r"[0-9a-f]{64}")
ENTITY = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
LEAF = re.compile(r"(?P<f32>f32:0x[0-9a-f]{8})|(?P<f64>f64:0x[0-9a-f]{16})"
                  r"|(?P<integer>0|-?[1-9][0-9]*)|(?P<boolean>true|false)")
# Particle state uses u32/u64. The fixture reads the script variable with as_i64().
# Simulation state must stay finite, so an all-ones exponent is never valid.
NON_FINITE = {"f32": 0x7F800000, "f64": 0x7FF0000000000000}
INTEGER_RANGES = {
    "age_ticks": ("u32", 0, 2**32),
    "emitted": ("u64", 0, 2**64),
    "expired": ("u64", 0, 2**64),
    "boosts": ("i64", -(2**63), 2**63),
}
METADATA = {"schema_version", "toolchain", "cadence", "replays"}
REPORT = METADATA | {"platform", "arch", "backend", "passed", "error"}


def require(condition, problem):
    if not condition:
        raise ValueError(problem)


def parse(text):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, f"duplicate JSON key {key!r}")
            result[key] = value
        return result

    def reject(value):
        raise ValueError(f"expected exact bits, got JSON number {value}")

    return json.loads(text, object_pairs_hook=unique, parse_float=reject, parse_constant=reject)


def fields(data, keys, where):
    require(isinstance(data, dict), f"{where}: expected an object")
    require(data.keys() == keys, f"{where}: missing or extra fields {sorted(data.keys() ^ keys)}")


def nonempty(value):
    return isinstance(value, str) and value.strip()


def check_roster(initial, current, where):
    if initial.keys() != current.keys():
        missing = sorted(initial.keys() - current.keys())
        extra = sorted(current.keys() - initial.keys())
        raise ValueError(f"{where}: roster mismatch, missing={missing}, extra={extra}")


def initialized_leaves(groups):
    # The first input presses drive, samples each agent and emits a particle.
    # Derive their pointers from the component roster, even if tick 1 is corrupt.
    additions = {}
    for entity, components in groups.items():
        if entity.startswith("$"):
            continue
        if "engine.script@1" in components:
            additions[f"/$resources/engine.script_state@1/entity_vars/{entity}/boosts"] = "integer"
        if "engine.navigation_agent_state2d@1" in components:
            additions[f"/{entity}/engine.navigation_agent_state2d@1/sample/velocity/1"] = "f32"
        if "engine.navigation_agent_state@1" in components:
            additions[f"/{entity}/engine.navigation_agent_state@1/sample/requested/2"] = "f32"
        if "engine.particle_state@1" in components:
            additions[f"/{entity}/engine.particle_state@1/particles/0/age_ticks"] = "integer"
    return additions


def validate_tick(frame, tick, where, initial):
    fields(frame, {"tick", "state_hash", "digests", "values"}, where)
    require(type(frame["tick"]) is int and frame["tick"] == tick, f"{where}: wrong tick")
    digest = frame["state_hash"]
    require(isinstance(digest, str) and HASH.fullmatch(digest), f"{where}: invalid state_hash")
    groups = frame["digests"]
    require(isinstance(groups, dict), f"{where}: expected digest groups")
    if initial is not None:
        check_roster(initial, groups, f"{where} digest groups")
    require({"$resources", "$world"} < groups.keys(),
            f"{where}: expected world, resource and entity digests")
    has_component = False
    for entity, components in groups.items():
        require(isinstance(components, dict), f"{where}: invalid digests for {entity}")
        if initial is not None:
            check_roster(initial[entity], components, f"{where} entity={entity}")
        if entity == "$world":
            require(components.keys() == {"events", "scene"},
                    f"{where}: expected events and scene world data")
        elif entity == "$resources":
            require(components, f"{where}: missing resource digests")
        else:
            require(ENTITY.fullmatch(entity) and "$meta" in components,
                    f"{where}: invalid entity or missing $meta for {entity}")
            has_component |= len(components) > 1
        for name, value in components.items():
            require(nonempty(name) and isinstance(value, str) and HASH.fullmatch(value),
                    f"{where}: invalid digest for {entity}/{name}")
    require(has_component, f"{where}: no entity component digests")
    values = frame["values"]
    require(isinstance(values, dict) and values, f"{where}: missing exact leaf values")
    encodings = {}
    for path, value in values.items():
        encoding = isinstance(value, str) and LEAF.fullmatch(value)
        require(path.startswith("/") and len(path) > 1 and not re.search(r"~(?![01])", path)
                and encoding,
                f"{where}: invalid pointer or exact value {path!r}={value!r}")
        parts = [part.replace("~1", "/").replace("~0", "~") for part in path[1:].split("/")]
        require(len(parts) >= 3 and parts[1] in groups.get(parts[0], {}),
                f"{where}: leaf has no matching digest {path!r}")
        if encoding.lastgroup in NON_FINITE:
            mask = NON_FINITE[encoding.lastgroup]
            require(int(value[4:], 16) & mask != mask, f"{where}: {path} is not finite: {value!r}")
        if encoding.lastgroup == "integer":
            require(parts[-1] in INTEGER_RANGES, f"{where}: unexpected integer {path}")
            kind, lower, upper = INTEGER_RANGES[parts[-1]]
            require(len(value) <= 20 and lower <= int(value) < upper,
                    f"{where}: {path} expected {kind}, got {value!r}")
        encodings[path] = encoding.lastgroup
    return encodings


def validate_replays(replays, *, reference=False, new_roster=False):
    require(isinstance(replays, list) and len(replays) == len(NAMES), f"expected replays {NAMES}")
    schedule = SAMPLES if reference else TICKS
    # Only the committed samples define the roster. A report can be consistently
    # truncated at every tick, including tick 0, even on both sides of --compare.
    # --update --allow-roster-change starts a new roster from the trace's own tick 0.
    own = reference or new_roster
    roster = replays if own else read_document(EXPECTED, reference=True)["replays"]
    for replay, name, fixture in zip(replays, NAMES, roster):
        fields(replay, {"name", "seed", "checkpoint_tick", "ticks"}, name)
        require(replay["name"] == name, f"expected replay {name}, got {replay['name']!r}")
        require(replay["seed"] == 42 and replay["checkpoint_tick"] == 12,
                f"{name}: wrong seed or checkpoint")
        ticks = replay["ticks"]
        require(isinstance(ticks, list) and len(ticks) == len(schedule),
                f"{name}: expected ticks {list(schedule)}")
        # These scenes keep the same entities, components and resources throughout.
        first = fixture["ticks"][0]
        initial_leaves = validate_tick(first, 0, f"{name} tick 0", None)
        additions = initialized_leaves(first["digests"])
        early = additions.keys() & initial_leaves.keys()
        require(not early, f"{name} tick 0: premature exact leaf pointers {sorted(early)}")
        active_leaves = {**initial_leaves, **additions}
        for tick, frame in zip(schedule, ticks):
            where = f"{name} tick {tick}"
            leaves = validate_tick(frame, tick, where, first["digests"])
            expected_leaves = active_leaves if tick else initial_leaves
            fields(leaves, expected_leaves.keys(), f"{where} exact leaf pointers")
            for path, encoding in leaves.items():
                require(encoding == expected_leaves[path],
                        f"{where}: {path} expected {expected_leaves[path]}, got {encoding}")
    return replays


class InvalidTrace(ValueError):
    """Preserve backend evidence even when its diagnostics fail roster validation."""

    def __init__(self, problem, replays):
        super().__init__(str(problem))
        self.replays = replays


def raw_replays(text, new_roster=False):
    raw = parse(text)
    if isinstance(raw, dict) and raw.get("ok") is False:
        raise ValueError(f"replay execution failed: {raw.get('error')}")
    fields(raw, {"ok", "result"}, "response")
    fields(raw["result"], {"passed", "replays"}, "result")
    require(raw["ok"] is True and raw["result"]["passed"] is True,
            "replay execution did not explicitly pass")
    replays = raw["result"]["replays"]
    try:
        return validate_replays(replays, new_roster=new_roster)
    except (OSError, ValueError) as exc:
        raise InvalidTrace(exc, replays) from exc


def validate_document(data, *, reference=False, new_roster=False):
    fields(data, METADATA if reference else REPORT, "reference" if reference else "report")
    require(type(data["schema_version"]) is int and data["schema_version"] > 0
            and nonempty(data["toolchain"]) and data["cadence"] == CADENCE, "invalid metadata")
    if not reference:
        require(nonempty(data["platform"]) and nonempty(data["arch"])
                and data["backend"] in ("native", "wasm"), "invalid platform or backend")
        # A failed comparison still carries a complete trace worth comparing.
        require((data["passed"] is True and data["error"] is None)
                or (data["passed"] is False and nonempty(data["error"])), "invalid report status")
    validate_replays(data["replays"], reference=reference, new_roster=new_roster)
    return data


def read_document(path, *, reference=False):
    try:
        return validate_document(parse(path.read_bytes()), reference=reference)
    except ValueError as exc:
        raise ValueError(f"{path}: {exc}") from exc


def reference_for(report, new_roster=False):
    validate_document(report, new_roster=new_roster)
    sampled = [dict(r, ticks=r["ticks"][::CADENCE]) for r in report["replays"]]
    return validate_document(dict(schema_version=1, cadence=CADENCE, toolchain=report["toolchain"],
                                  replays=sampled), reference=True)


def label(data):
    if "backend" not in data:
        return "committed reference"
    return f"{data['platform']}/{data['arch']} {data['backend']}"


def details(left, right):
    a, b = left["digests"], right["digests"]
    av, bv = left["values"], right["values"]
    changed = [key for key in sorted(av.keys() | bv.keys()) if av.get(key) != bv.get(key)]
    # Prefer an entity with a changed sampled leaf over a related resource.
    paths = {key: [part.replace("~1", "/").replace("~0", "~") for part in key.split("/")]
             for key in changed}
    first = None
    for entity in sorted(a.keys() | b.keys(), key=lambda key: (key.startswith("$"), key)):
        x, y = a.get(entity, {}), b.get(entity, {})
        for component in sorted(x.keys() | y.keys()):
            desc = f"entity={entity} component={component}"
            if x.get(component) != y.get(component):
                desc += (f" digest expected={x.get(component, '<missing>')}"
                         f" actual={y.get(component, '<missing>')}")
                first = first or desc
            for key, parts in paths.items():
                if entity in parts and component in parts:
                    return (f"{desc} {key} expected={av.get(key, '<missing>')}"
                            f" actual={bv.get(key, '<missing>')}")
    info = first or "no differing component digest"
    if changed:
        key = changed[0]
        info += f" {key} expected={av.get(key, '<missing>')} actual={bv.get(key, '<missing>')}"
    return info


def difference(expected, actual):
    # Inputs were checked against the same roster. A reference has only three
    # samples, whereas two uploaded reports can expose even a one-tick drift.
    pairs = list(zip(expected["replays"], actual["replays"]))
    for index in range(len(pairs[0][0]["ticks"])):
        for left, right in pairs:
            a = left["ticks"][index]
            b = right["ticks"][a["tick"]]
            if a != b:
                return (f"{left['name']} tick {a['tick']}: {label(expected)} vs {label(actual)} "
                        f"state_hash expected={a['state_hash']} actual={b['state_hash']} "
                        f"{details(a, b)}")
    return None


def save(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(data, sort_keys=True, indent=2, ensure_ascii=False) + "\n"
    with tempfile.TemporaryDirectory(dir=path.parent) as scratch:
        temp = Path(scratch) / path.name
        temp.write_bytes(payload.encode("utf-8"))
        temp.replace(path)


def execute(backend, new_roster=False, packages=PACKAGES):
    command = ["cargo", "build", "--locked", *packages, "--example", EXAMPLE,
               "--message-format=json-render-diagnostics"]
    if backend == "wasm":
        # The profile that exported browser games ship with.
        command += ["--profile", "wasm-release", "--target", "wasm32-unknown-unknown"]
    # Cargo resolves target-dir overrides, platform suffixes and profile paths.
    output = subprocess.check_output(command, cwd=ROOT)
    artifacts = [json.loads(line) for line in output.splitlines()]
    paths = [a["executable"] for a in artifacts if a.get("reason") == "compiler-artifact"
             and a["target"]["name"] == EXAMPLE and a.get("executable")]
    require(len(paths) == 1, f"Cargo did not identify exactly one {EXAMPLE} executable")
    run = (["node", "scripts/verify/run-determinism-replays.mjs", paths[0]]
           if backend == "wasm" else paths)
    process = subprocess.run(run, cwd=ROOT, stdout=subprocess.PIPE)
    # A failed example may provide its diagnostic on stdout before exiting.
    if process.stdout:
        replays = raw_replays(process.stdout, new_roster)
        process.check_returncode()
        return replays
    process.check_returncode()
    raise ValueError("empty replay response")


def verify(backend, update, new_roster=False, packages=PACKAGES):
    report = dict(schema_version=1, toolchain="unknown", platform=platform.system(),
                  arch=platform.machine(), backend=backend, cadence=CADENCE,
                  passed=False, error=None, replays=[])
    try:
        report["toolchain"] = subprocess.check_output(["rustc", "--version"], cwd=ROOT,
                                                      encoding="utf-8").strip()
        report["replays"] = execute(backend, new_roster, packages)
        report["passed"] = True
        if update:
            save(EXPECTED, reference_for(report, new_roster))
        else:
            validate_document(report)
            expected = read_document(EXPECTED, reference=True)
            error = difference(expected, report)
            if error:
                raise ValueError(error)
    except (OSError, subprocess.SubprocessError, ValueError) as exc:
        if isinstance(exc, InvalidTrace) and isinstance(exc.replays, list):
            report["replays"] = exc.replays
        problem = str(exc)
        if update and not new_roster and isinstance(exc, InvalidTrace):
            problem += (" (if a reviewed change added or removed entities, components or resources,"
                        " rerun with --update --allow-roster-change)")
        report.update(passed=False, error=problem)
    path = REPORTS / (backend + ".json")
    save(path, report)
    print(f"{label(report)}: {report['error'] or 'passed'} ({path})", flush=True)
    return report["passed"]


def options(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--native", action="store_true")
    parser.add_argument("--wasm", action="store_true")
    parser.add_argument("--update", action="store_true", help="replace reference from native only")
    parser.add_argument("--allow-roster-change", action="store_true",
                        help="with --update, accept added or removed entities, components and resources")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--self-test", action="store_true")
    mode.add_argument("--compare", nargs=2, type=Path, metavar=("A.json", "B.json"))
    # Cargo picks features for the packages it is given, so a CI job that names the
    # packages it has already built gets this example without compiling them again.
    cut = argv.index("--") if "--" in argv else len(argv)
    args = parser.parse_args(argv[:cut])
    args.packages = tuple(argv[cut + 1:]) or PACKAGES
    require(args.update or not args.allow_roster_change, "--allow-roster-change requires --update")
    if args.self_test or args.compare:
        require(not (args.native or args.wasm or args.update), "standalone mode required")
    elif args.update:
        require("CI" not in os.environ, "--update refused when CI is set")
        require(not args.wasm, "--update requires native alone")
        args.native = True
    else:
        require(args.native or args.wasm, "select --native, --wasm, --self-test or --compare")
    return args


def main(argv):
    args = options(argv)
    if args.self_test:
        return self_test()
    if args.compare:
        a, b = [read_document(path) for path in args.compare]
        error = difference(a, b)
        print(error or f"All ticks agree: {label(a)} vs {label(b)}")
        return int(bool(error))
    failed = False
    for backend in ("native", "wasm"):
        if getattr(args, backend):
            try:
                if not verify(backend, args.update, args.allow_roster_change, args.packages):
                    failed = True
            except OSError as exc:
                print(f"{backend} report write failed: {exc}", file=sys.stderr)
                failed = True
    return int(failed)


def self_test():
    import contextlib
    import copy
    import io
    import unittest
    from unittest.mock import patch

    uid = "00000000-0000-0000-0000-000000000001"
    second = "00000000-0000-0000-0000-000000000002"
    pointer = f"/{uid}/pose/x"
    impulse = f"/{second}/engine.physics_joint_state@1/linear_impulse"
    position = f"/{second}/engine.physics_joint_state@1/position"
    bogus = f"/{second}/engine.physics_joint_state@1/does_not_exist"
    boosts = f"/$resources/engine.script_state@1/entity_vars/{uid}/boosts"
    age = f"/{uid}/engine.particle_state@1/particles/0/age_ticks"
    emitted = f"/{uid}/engine.particle_state@1/emitted"
    expired = f"/{uid}/engine.particle_state@1/expired"
    velocity = f"/{uid}/engine.navigation_agent_state2d@1/sample/velocity/1"
    requested = f"/{uid}/engine.navigation_agent_state@1/sample/requested/2"

    def frame(name, tick):
        digest = f"{tick:064x}"
        groups = {uid: {"$meta": digest, "pose": digest, "script": digest},
                  second: {"$meta": digest, "pose": digest},
                  "$resources": {"clock": digest}, "$world": {"events": digest, "scene": digest}}
        values = {pointer: "f32:0x3f800000"}
        if name == "physics3d":
            groups[second]["engine.physics_joint_state@1"] = digest
            values[impulse] = "f32:0x00000000"
            values[position] = "f32:0x00000000"
        if name in ("script", "animation", "particles", "mixed"):
            groups[uid]["engine.script@1"] = digest
            groups["$resources"]["engine.script_state@1"] = digest
            if tick:
                values[boosts] = "1"
        if name in ("particles", "mixed"):
            groups[uid]["engine.particle_state@1"] = digest
            values[emitted] = str(tick)
            values[expired] = "0"
            if tick:
                values[age] = str(tick - 1)
        if name in ("navigation2d", "navigation3d"):
            path = velocity if name == "navigation2d" else requested
            groups[uid][path.split("/")[2]] = digest
            if tick:
                values[path] = "f32:0x00000000"
        return dict(tick=tick, state_hash=digest, digests=groups, values=values)

    def response():
        replays = [dict(name=name, seed=42, checkpoint_tick=12, ticks=[frame(name, t) for t in TICKS])
                   for name in NAMES]
        return dict(ok=True, result=dict(passed=True, replays=replays))

    def perturb(tick):
        tick["state_hash"] = "a" * 64
        tick["digests"][uid]["pose"] = "b" * 64
        tick["values"][pointer] = "f32:0x3f800001"

    class Checks(unittest.TestCase):
        def setUp(self):
            self.temp = tempfile.TemporaryDirectory()
            self.addCleanup(self.temp.cleanup)
            self.root = Path(self.temp.name)
            fixture = patch.dict(globals(), EXPECTED=self.root / "expected.json")
            fixture.start()
            self.addCleanup(fixture.stop)
            samples = [dict(r, ticks=r["ticks"][::CADENCE]) for r in response()["result"]["replays"]]
            save(EXPECTED, dict(schema_version=1, toolchain="rustc original", cadence=CADENCE,
                                replays=samples))
            self.good = dict(schema_version=1, toolchain="rustc synthetic", cadence=CADENCE,
                             platform="test", arch="x86_64", backend="native", passed=True,
                             error=None, replays=raw_replays(json.dumps(response())))

        def test_transient(self):
            other = copy.deepcopy(self.good)
            other.update(arch="arm64", backend="wasm", toolchain="rustc other", schema_version=2)
            self.assertIsNone(difference(self.good, other))
            perturb(other["replays"][-1]["ticks"][5])
            self.assertIsNone(difference(reference_for(self.good), other))
            perturb(other["replays"][0]["ticks"][12])
            self.assertIn("script tick 12", difference(reference_for(self.good), other))
            other.update(passed=False, error="sample mismatch")
            a, b = self.root / "a.json", self.root / "b.json"
            save(a, self.good)
            save(b, other)
            with contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertEqual(main(["--compare", str(a), str(b)]), 1)
            for term in ("mixed tick 5", "test/arm64 wasm", uid, "component=pose",
                         "expected=f32:0x3f800000", "actual=f32:0x3f800001"):
                self.assertIn(term, output.getvalue())

        def test_invalid(self):
            for text in ('{"ok":true,"ok":true}', '{"ok":false,"error":"failed"}',
                         '{"ok":true,"result":{"passed":true,"replays":[]}}', '1.2', 'NaN'):
                self.assertRaises(ValueError, raw_replays, text)
            for mutate in (lambda rows: rows.pop(), lambda rows: rows.append(rows[0]),
                           lambda rows: rows.__setitem__(1, rows[0]),
                           lambda rows: rows[0].update(seed=0),
                           lambda rows: rows[0].update(checkpoint_tick=11),
                           lambda rows: rows[0]["ticks"].pop(),
                           lambda rows: rows[0]["ticks"].reverse()):
                raw = response()
                mutate(raw["result"]["replays"])
                self.assertRaises(ValueError, raw_replays, json.dumps(raw))
            for bad in (dict(tick=False), dict(state_hash="A" * 64), dict(state_hash="dead"),
                        dict(digests={}), dict(values={}), dict(values={pointer: "1.0"})):
                raw = response()
                raw["result"]["replays"][0]["ticks"][0].update(bad)
                self.assertRaises(ValueError, raw_replays, json.dumps(raw))
            raw = response()
            raw["result"]["passed"] = False
            self.assertRaises(ValueError, raw_replays, json.dumps(raw))
            raw["result"]["passed"] = True
            raw["ok"] = 1
            self.assertRaises(ValueError, raw_replays, json.dumps(raw))
            for bad in (dict(passed=False), dict(backend="other"), dict(toolchain=""),
                        dict(replays=[]), dict(cadence=1), dict(arch=None)):
                self.assertRaises(ValueError, validate_document, dict(self.good, **bad))
            self.assertRaises(ValueError, validate_document, self.good, reference=True)

        def test_integer_boundaries(self):
            for name, path, lower, upper in (
                ("particles", age, 0, 2**32 - 1),
                ("particles", emitted, 0, 2**64 - 1),
                ("particles", expired, 0, 2**64 - 1),
                ("script", boosts, -(2**63), 2**63 - 1),
            ):
                for value in (lower, upper):
                    with self.subTest(path=path, value=value):
                        raw = response()
                        ticks = raw["result"]["replays"][NAMES.index(name)]["ticks"]
                        ticks[5]["values"][path] = str(value)
                        raw_replays(json.dumps(raw))

        def test_malformed_traces(self):
            reference = self.root / "expected.json"
            good, bad = self.root / "good.json", self.root / "bad.json"
            # A rewrite must be observable even when only unsampled ticks changed.
            save(reference, dict(reference_for(self.good), toolchain="rustc original"))
            save(good, self.good)
            before = reference.read_bytes()

            def leaf(path):
                return lambda frame: frame.update(values={path: "false"})

            digest = "a" * 64
            mutations = (
                lambda frame: frame["digests"]["$resources"].clear(),
                lambda frame: frame["digests"]["$resources"].update(extra=digest),
                lambda frame: frame["digests"].update({"$resources": {"other": digest}}),
                lambda frame: frame["digests"]["$world"].pop("events"),
                lambda frame: frame["digests"]["$world"].update(
                    unrelated=frame["digests"]["$world"].pop("scene")),
                lambda frame: frame["digests"][uid].update(
                    other=frame["digests"][uid].pop("pose")),
                leaf("/wrong/entity/no-such-component"),
                leaf(f"/{uid}/missing/x"),
                leaf("/$resources/missing/x"),
                leaf(f"/{uid}/pose"),
            )
            extra = "00000000-0000-0000-0000-000000000003"
            cases = [(mutate, "script tick 5") for mutate in mutations]
            cases.extend([
                (lambda frame: frame["digests"][uid].pop("script"), f"script tick 5.*{uid}.*script"),
                (lambda frame: frame["digests"][uid].update(fake=digest), f"script tick 5.*{uid}.*fake"),
                (lambda frame: frame["digests"].pop(second), f"script tick 5.*{second}"),
                (lambda frame: frame["digests"].update({extra: {"$meta": digest, "pose": digest}}),
                 f"script tick 5.*{extra}"),
            ])
            cases = [("script", 5, mutate, diagnostic) for mutate, diagnostic in cases]
            for mutate in (
                lambda f: f["values"].pop(impulse),
                lambda f: f["values"].update({bogus: f["values"].pop(impulse)}),
                lambda f: f["values"].update({bogus: f["values"][impulse]}),
                lambda f: f["values"].update({impulse: "false"}),
                lambda f: f["values"].update({impulse: "f64:0x0000000000000000"}),
            ):
                cases.append(("physics3d", 5, mutate,
                              "physics3d tick 5.*engine.physics_joint_state"))
            for name, path in (("script", boosts), ("navigation2d", velocity),
                               ("navigation3d", requested), ("particles", age)):
                cases.extend([
                    (name, 0, lambda f, p=path: f["values"].update({p: "1"}), f"{name} tick 0"),
                    (name, 1, lambda f, p=path: f["values"].pop(p), f"{name} tick 1"),
                    (name, 5, lambda f, p=path: f["values"].update({p: "true"}), f"{name} tick 5"),
                ])

            def remove_joint(frame):
                del frame["digests"][second]
                del frame["values"][impulse], frame["values"][position]

            cases.extend([
                ("physics3d", None, remove_joint, f"physics3d tick 0.*{second}"),
                ("physics3d", None, lambda f: f["values"].update({bogus: f["values"].pop(impulse)}),
                 "physics3d tick 0.*does_not_exist"),
            ])
            for name, path, kind, invalid in (
                ("particles", age, "u32", (-1, 2**32)),
                ("particles", emitted, "u64", (-1, 2**64)),
                ("particles", expired, "u64", (-1, 2**64)),
                ("script", boosts, "i64", (-(2**63) - 1, 2**63)),
            ):
                for value in invalid:
                    cases.append((name, 5, lambda f, p=path, v=value: f["values"].update({p: str(v)}),
                                  f"{name} tick 5.*{re.escape(path)}.*{kind}"))
            for bits in ("f32:0x7fc00000", "f32:0x7f800000", "f32:0xff800000"):
                cases.append(("physics3d", 5, lambda f, b=bits: f["values"].update({impulse: b}),
                              "physics3d tick 5.*linear_impulse is not finite"))
            for index, (name, tick, mutate, diagnostic) in enumerate(cases):
                with self.subTest(mutation=index, replay=name, tick=tick):
                    raw = response()
                    ticks = raw["result"]["replays"][NAMES.index(name)]["ticks"]
                    for frame in ticks if tick is None else [ticks[tick]]:
                        mutate(frame)
                    text = json.dumps(raw)
                    self.assertRaisesRegex(ValueError, diagnostic, raw_replays, text)
                    report = dict(self.good, replays=raw["result"]["replays"])
                    self.assertRaisesRegex(ValueError, diagnostic, reference_for, report)
                    save(bad, report)
                    for pair in ((good, bad), (bad, good), (bad, bad)):
                        with self.assertRaisesRegex(ValueError, diagnostic):
                            main(["--compare", *map(str, pair)])
                    with patch.dict(globals(), EXPECTED=reference, REPORTS=self.root,
                                    execute=lambda backend, new_roster, _: raw_replays(text, new_roster)), \
                            patch.object(subprocess, "check_output", return_value="rustc synthetic"), \
                            patch.dict(os.environ), \
                            contextlib.redirect_stdout(io.StringIO()):
                        os.environ.pop("CI", None)
                        self.assertEqual(main(["--native", "--wasm"]), 1)
                        for command in ("--native", "--wasm", "--update"):
                            self.assertEqual(main([command]), 1)
                            backend = "wasm" if command == "--wasm" else "native"
                            report = parse((self.root / (backend + ".json")).read_bytes())
                            self.assertFalse(report["passed"])
                            self.assertRegex(report["error"], diagnostic)
                            self.assertEqual(report["replays"], raw["result"]["replays"])
                        self.assertEqual(before, reference.read_bytes())

        def test_reviewed_roster_change(self):
            reference = self.root / "expected.json"
            save(reference, reference_for(self.good))
            before = reference.read_bytes()
            raw = response()
            for frame in raw["result"]["replays"][0]["ticks"]:
                frame["digests"][second]["added"] = "b" * 64
            text = json.dumps(raw)
            with patch.dict(globals(), EXPECTED=reference, REPORTS=self.root,
                            execute=lambda backend, new_roster, _: raw_replays(text, new_roster)), \
                    patch.object(subprocess, "check_output", return_value="rustc synthetic"), \
                    patch.dict(os.environ), contextlib.redirect_stdout(io.StringIO()) as output:
                os.environ.pop("CI", None)
                self.assertEqual(main(["--update"]), 1)
                self.assertIn("--allow-roster-change", output.getvalue())
                self.assertEqual(before, reference.read_bytes())
                self.assertEqual(main(["--update", "--allow-roster-change"]), 0, output.getvalue())
                self.assertEqual(main(["--native"]), 0, output.getvalue())
                # A new roster must still hold at every tick.
                del raw["result"]["replays"][0]["ticks"][5]["digests"][second]["added"]
                text, before = json.dumps(raw), reference.read_bytes()
                self.assertEqual(main(["--update", "--allow-roster-change"]), 1)
                self.assertEqual(before, reference.read_bytes())

        def test_guards(self):
            for ci in ("", "false", "true"):
                with patch.dict(os.environ, CI=ci):
                    self.assertRaisesRegex(ValueError, "CI", main, ["--update"])
            with patch.dict(os.environ, {}, clear=True):
                self.assertTrue(options(["--update"]).native)
                self.assertRaises(ValueError, options, ["--update", "--wasm"])
                self.assertRaises(ValueError, options, ["--self-test", "--native"])
                self.assertRaises(ValueError, options, ["--native", "--allow-roster-change"])
                self.assertEqual(options(["--native"]).packages, PACKAGES)
                chosen = ["--workspace", "--exclude", "engine_cli"]
                self.assertEqual(options(["--native", "--", *chosen]).packages, tuple(chosen))

        def test_failure_reports(self):
            reference = self.root / "expected.json"
            native, wasm = self.root / "native.json", self.root / "wasm.json"
            save(reference, reference_for(self.good))

            def run(backend, *_):
                if backend == "native":
                    raise subprocess.CalledProcessError(101, ["cargo", "build"])
                return self.good["replays"]

            with patch.dict(globals(), EXPECTED=reference, REPORTS=self.root, execute=run), \
                    patch.object(subprocess, "check_output", return_value="rustc synthetic"), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(main(["--native", "--wasm"]), 1)
                failed = parse(native.read_bytes())
                self.assertFalse(failed["passed"])
                self.assertIn("101", failed["error"])
                self.assertTrue(read_document(wasm)["passed"])
                with self.assertRaisesRegex(ValueError, "native.json"):
                    main(["--compare", str(wasm), str(native)])
                valid = reference_for(self.good)
                save(reference, dict(valid, replays=[]))
                self.assertEqual(main(["--wasm"]), 1)
                save(reference, valid)
                failed = read_document(wasm)
                self.assertFalse(failed["passed"])
                self.assertIn("expected.json", failed["error"])
                self.assertEqual(failed["replays"], self.good["replays"])

        def test_cargo_artifact_and_adapter(self):
            for backend, suffix in (("native", ".exe"), ("wasm", ".wasm")):
                path = str(self.root / "shared target" / (EXAMPLE + suffix))
                artifact = dict(reason="compiler-artifact", target={"name": EXAMPLE}, executable=path)
                run = subprocess.CompletedProcess([], 0, stdout=json.dumps(response()))
                with patch.object(subprocess, "check_output", return_value=json.dumps(artifact)) as cargo, \
                        patch.object(subprocess, "run", return_value=run) as invoke:
                    self.assertEqual(execute(backend), self.good["replays"])
                    command = cargo.call_args.args[0]
                    self.assertIn("--locked", command)
                    self.assertEqual("wasm-release" in command, backend == "wasm")
                    self.assertIn("engine_runtime", command)
                    self.assertEqual("wasm32-unknown-unknown" in command, backend == "wasm")
                    prefix = ["node", "scripts/verify/run-determinism-replays.mjs"] if backend == "wasm" else []
                    self.assertEqual(invoke.call_args.args[0], [*prefix, path])
                    run.returncode = 1
                    self.assertRaises(subprocess.CalledProcessError, execute, backend)
                    run.stdout = '{"ok":false,"error":"restore drift"}'
                    self.assertRaisesRegex(ValueError, "restore drift", execute, backend)

        def test_independent_reports_and_update(self):
            reference = self.root / "expected.json"
            bad = copy.deepcopy(self.good["replays"])
            perturb(bad[1]["ticks"][24])
            with patch.dict(globals(), EXPECTED=reference, REPORTS=self.root), \
                    patch.dict(os.environ), \
                    patch.object(subprocess, "check_output", return_value="rustc synthetic"), \
                    patch.dict(globals(), execute=lambda backend, *_: bad if backend == "wasm"
                               else self.good["replays"]), contextlib.redirect_stdout(io.StringIO()) as output:
                os.environ.pop("CI", None)
                self.assertEqual(main(["--update"]), 0, output.getvalue())
                before = reference.read_bytes()
                self.assertEqual(parse(before), reference_for(self.good))
                self.assertEqual(main(["--native", "--wasm"]), 1)
                for backend in ("native", "wasm"):
                    doc = validate_document(parse((self.root / (backend + ".json")).read_bytes()))
                    self.assertEqual(doc["passed"], backend == "native")
                self.assertEqual(doc["replays"], bad)
                with patch.dict(globals(), execute=lambda backend, *_: bad if backend == "native"
                                else self.good["replays"]):
                    self.assertEqual(main(["--native", "--wasm"]), 1)
                    self.assertFalse(parse((self.root / "native.json").read_bytes())["passed"])
                    self.assertTrue(parse((self.root / "wasm.json").read_bytes())["passed"])
                with patch.dict(globals(), execute=lambda backend, *_: []):
                    self.assertEqual(main(["--update"]), 1)
                self.assertEqual(before, reference.read_bytes())

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(Checks)
    return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError) as error:
        sys.exit(str(error))
