"""Exercise the actual CI inventories and phase commands without builds or Playwright."""
import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]


def load(name):
    path = ROOT / "scripts/verify" / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class BrowserShards(unittest.TestCase):
    def test_campaign_requires_current_dev_and_matching_exported_release(self):
        # Reuse the publication harness's format2 fixtures. Only the build-status
        # subprocess is simulated. Run the workflow guard and verifier on disk.
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        guard = textwrap.dedent(workflow.split("node --input-type=module <<'JS'\n", 1)[1]
                                .split("\n          JS", 1)[0])
        harness = (ROOT / "scripts/verify/check-build-publication.mjs").read_text(encoding="utf-8")
        fixture = harness[harness.index("async function fixture("):harness.index("function request(")]
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            script = guard[:guard.index("const project =")] + """
                import { mkdir, writeFile, chmod } from 'node:fs/promises';
                import { join, dirname } from 'node:path';
                import { hashStringMap, publicationIdentity } from './scripts/verify/verify-build-publication.mjs';
                const marker = 'const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID';
                const temporary = process.argv[1];
                process.chdir(temporary);
            """ + fixture + """
                const project = resolve('game');
                async function make(profile) {
                  const {base, web, buildId, provenance} = await fixture('game', false, profile);
                  provenance.profile = profile;
                  await writeFile(join(base, 'provenance.json'), JSON.stringify(provenance));
                  const native = join(base, 'engine_project');
                  await chmod(native, 0o755);
                  const {identities, source_hash} = provenance;
                  return {profile, native, web, provenance, source_hash, identities,
                    status: 'ready', stale: false, build_id: buildId,
                    current_identities: identities, current_source_hash: source_hash};
                }
                async function check(build) {
            """ + guard[guard.index("const campaign ="):] + """
                }
                const dev = await make('dev'), release = await make('release');
                const build = {...dev, retained_profiles: {dev, release}};
                const player = 'test-results/player';
                await mkdir(player + '/pkg', {recursive: true});
                for (const file of ['engine_web.js', 'engine_web_bg.wasm']) {
                  await writeFile(player + '/pkg/' + file, readFileSync(join(release.web, 'pkg', file)));
                }
                const save = app => writeFile(player + '/export-manifest.json',
                    JSON.stringify({entry_kind:'world', application_build: app}));
                await save(release);
                await check(build);
                await assert.rejects(check({...release, retained_profiles: {dev, release}}));
                await assert.rejects(check({...build, retained_profiles: {dev, release: {...release, stale:true}}}));
                await save({...release, identities: dev.profile});
                await assert.rejects(check(build), /Export differs on identities/);
                await save(release);
                await writeFile(player + '/pkg/engine_web.js', 'wrong binding');
                await assert.rejects(check(build), /Export differs on pkg/);
            """
            subprocess.run(["node", "--input-type=module", "-e", script, tmp], check=True,
                           cwd=ROOT, env={**os.environ, "FIXTURE": "campaign"})

    def test_actual_inventory_partitions_every_backend_once(self):
        for suite, expected in (
            ("lab", ["physics", "animation", "movement", "characters", "locomotion", "collision"]),
            ("world", ["studio", "player"]),
        ):
            script = ROOT / f"scripts/browser/check-{suite}-browser.mjs"
            inventory = subprocess.check_output(["node", script, "--list-shards"], text=True)
            self.assertEqual(json.loads(inventory), expected)
            subprocess.run(["node", "--input-type=module", "-e", """
                import assert from 'node:assert/strict';
                import { browserSelection, assertBrowserRuns } from './scripts/browser/ci-browser-shards.mjs';
                const inventory = JSON.parse(process.argv[1]);
                for (const invalid of [[], [''], ['a', 'a'], ['a', null]]) {
                  assert.throws(() => browserSelection(invalid, {}, []));
                }
                for (const flag of [undefined, 'all', 'webgl', 'webgpu']) {
                  const args = flag ? ['--backend', flag] : [];
                  const full = browserSelection(inventory, {}, args);
                  const backends = flag && flag !== 'all' ? [flag] : ['webgpu', 'webgl'];
                  assert.deepEqual(full.names, inventory);
                  assert.deepEqual(full.backends, backends);
                  assert.equal(full.expectedRuns, inventory.length * backends.length);
                  const runs = inventory.flatMap(name => {
                    const part = browserSelection(inventory, {}, [...args, '--shard', name]);
                    assert.deepEqual(part.names, [name]);
                    assert.equal(part.expectedRuns, backends.length);
                    return part.backends.map(backend => ({ surface: part.names[0], backend }));
                  });
                  const verify = cases => assertBrowserRuns(cases, full.names, full.backends);
                  verify(runs);
                  assert.throws(() => verify(runs.slice(1)));
                  assert.throws(() => verify([runs[1], ...runs.slice(1)]));
                  assert.throws(() => verify([...runs, runs[0]]));
                  assert.throws(() => verify([{ scene: 'unassigned' }, ...runs.slice(1)]));
                  assert.throws(() => assertBrowserRuns(runs, [...inventory, 'added'], backends));
                }
            """, inventory], cwd=ROOT, check=True)
            for invalid in (["--shard"], ["--shard="], ["--shard", "unknown"],
                            ["--shard", expected[0], "--shard", expected[0]],
                            ["--list-shards", "--shard", expected[0]]):
                result = subprocess.run(["node", script, *invalid], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("--shard", result.stderr)


class GamePhases(unittest.TestCase):
    def setUp(self):
        self.runner = load("check-ci-game")
        temp = tempfile.TemporaryDirectory(dir=ROOT)
        self.addCleanup(temp.cleanup)
        root = self.runner.ROOT = Path(temp.name)
        self.project = root / "examples/example"
        self.player = root / "test-results/player"
        self.build_id = "a" * 64
        self.base = self.project / ".engine/builds" / self.build_id
        web = self.base / "web"
        (web / "pkg").mkdir(parents=True)
        (self.project / "engine.toml").write_text('entry_scene = "intro.json"\ntests = ["one", "two"]\n')
        native = self.base / ("engine_project.exe" if os.name == "nt" else "engine_project")
        native.write_bytes(b"exe")
        native.chmod(0o755)
        (self.base / "inputs.json").write_bytes(b"{}")
        files = {"pkg/engine_web.js": b"js", "pkg/engine_web_bg.wasm": b"wasm"}
        for path, data in files.items():
            (web / path).write_bytes(data)

        def sha(data):
            return hashlib.sha256(data).hexdigest()

        tree = json.dumps({p: sha(data) for p, data in files.items()}, separators=(",", ":"))
        identity = dict(build_id=self.build_id, source_hash="b" * 64, identities={"simulation": "sim"})
        provenance = dict(**identity, profile="release", input_hash=sha(b"{}"),
                          payloads=dict(native=sha(b"exe"), wasm=sha(b"wasm"), web=sha(tree.encode())))
        (self.base / "provenance.json").write_text(json.dumps(provenance))
        release = dict(**identity, profile="release", status="ready", stale=False, native=str(native),
                       current_source_hash="b" * 64, current_identities=identity["identities"],
                       web=str(web), provenance=provenance)
        self.status = dict(**release, retained_profiles={"release": copy.deepcopy(release)})
        self.suite = dict(passed=True, rust_tests="passed", build_id=self.build_id,
                          tests=[dict(path=p, result=dict(passed=True)) for p in ("one", "two")])
        self.package = dict(source_scene="intro.json", application_build=copy.deepcopy(
            dict(**identity, provenance=provenance)))
        self.replies = {"build": release, "build-status": self.status, "test": self.suite,
                        "export": {"manifest": self.package}}
        self.commands = []
        self.stderr = io.StringIO()

    def stub(self, command, **kwargs):
        self.assertEqual(command[0], str(self.runner.ROOT / "target/debug/engine"))
        self.commands.append(command[1:])
        phase = command[1]
        if phase == "export":
            self.player.mkdir(parents=True, exist_ok=True)
            (self.player / "export-manifest.json").write_text(json.dumps(self.package))
        return subprocess.CompletedProcess(command, 0, json.dumps({"ok": True, "result": self.replies[phase]}))

    def execute(self, *args, stub=None):
        self.commands.clear()
        with patch.object(sys, "argv", ["check-ci-game.py", "--game", "example", *args]), \
                patch.object(subprocess, "run", side_effect=stub or self.stub), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(self.stderr):
            self.runner.main()
        return [c for c in self.commands if c[0] != "build-status"]

    def test_unfiltered_commands_and_exact_phase_union(self):
        phases = json.loads(subprocess.check_output([sys.executable, self.runner.__file__, "--list-shards"]))
        self.assertEqual(phases, ["build", "test", "export"])
        full = self.execute()
        self.assertEqual(full, [
            ["build", "--project", str(self.project), "--profile", "release"],
            ["test", "--project", str(self.project)],
            ["export", "--project", str(self.project), "--scene", "intro.json", "--output", str(self.player)],
        ])
        self.assertEqual(full, [cmd for p in phases for cmd in self.execute("--shard", p)])
        for args in (["--shard", "bad"], ["--shard", ""], ["--shard", "test", "--shard", "test"]):
            with self.assertRaises(SystemExit):
                self.execute(*args)
            self.assertFalse(self.commands)

    def test_downstream_rejects_invalid_selection_before_command(self):
        for phase in ("test", "export"):
            for record in (self.status, self.status["retained_profiles"]["release"]):
                for key, value in (("profile", "dev"), ("stale", True), ("status", "failed"),
                                   ("current_source_hash", "old"), ("build_id", "c" * 64),
                                   ("current_identities", {}), ("native_only", True), ("web", "relocated")):
                    with self.subTest(phase=phase, field=key), patch.dict(record, {key: value}):
                        with self.assertRaises(RuntimeError):
                            self.execute("--shard", phase)
                        self.assertEqual([c[0] for c in self.commands], ["build-status"])
        for file in ("inputs.json", "web/pkg/engine_web.js", "web/pkg/engine_web_bg.wasm"):
            path = self.base / file
            data = path.read_bytes()
            path.unlink()
            with self.assertRaises((RuntimeError, OSError, KeyError)):
                self.execute("--shard", "test")
            path.write_bytes(data + b"corrupt")
            with self.assertRaises(RuntimeError):
                self.execute("--shard", "export")
            path.write_bytes(data)

    def test_suite_and_provenance_fail_closed(self):
        for update in (dict(rust_tests="skipped"), dict(passed=False), dict(build_id="old"),
                       dict(tests=self.suite["tests"][:1]),
                       dict(tests=[self.suite["tests"][0], dict(path="two", result=dict(passed=False))])):
            with patch.dict(self.suite, update), self.assertRaises(RuntimeError):
                self.execute()
            self.assertNotIn("export", [cmd[0] for cmd in self.commands])
        for key in ("build_id", "source_hash", "identities", "provenance"):
            with patch.dict(self.package["application_build"], {key: "other"}), self.assertRaises(RuntimeError):
                self.execute("--shard", "export")

    def test_process_and_protocol_failures_include_reproduction(self):
        for rc, output, error in ((7, "{}", subprocess.CalledProcessError),
                                  (0, '{"ok":false}', RuntimeError), (0, "bad", ValueError)):
            with self.assertRaises(error):
                self.execute(stub=lambda cmd, **kw: subprocess.CompletedProcess(cmd, rc, output))
            self.assertIn("example/build FAIL", self.stderr.getvalue())
            self.assertIn("--game example --shard build", self.stderr.getvalue())


class SdkOverlap(unittest.TestCase):
    def setUp(self):
        self.workflow = load("check-project-workflow")
        temp = tempfile.TemporaryDirectory(dir=ROOT)
        self.addCleanup(temp.cleanup)
        self.workflow.ROOT = Path(temp.name)
        self.project = self.workflow.ROOT / "game"
        wasm = self.project / ".engine/target/wasm32-unknown-unknown/release/engine_project_web.wasm"
        wasm.parent.mkdir(parents=True)
        wasm.touch()
        self.spawn = subprocess.Popen

    def sdk(self, code, *, expire=False):
        def substitute(cmd, **kwargs):
            self.assertEqual(kwargs["cwd"], self.workflow.ROOT)
            self.assertIn('build.build-dir="target"', cmd)
            self.assertEqual(cmd[cmd.index("--target-dir") + 1], "target")
            self.assertIn("--locked", cmd)
            self.child = self.spawn([sys.executable, "-c", code], **kwargs)
            if expire:
                wait = self.child.wait

                def expire_deadline(timeout=None):
                    if timeout is not None:
                        self.assertEqual(timeout, 900)
                        raise subprocess.TimeoutExpired(cmd, timeout)
                    return wait()

                self.child.wait = expire_deadline
            return self.child
        return patch.object(subprocess, "Popen", side_effect=substitute)

    def test_join_and_failure_propagation(self):
        with self.sdk("import sys; sys.exit(5)"), self.assertRaisesRegex(AssertionError, "failed .*5"):
            with self.workflow.sdk_rebuild(self.project):
                self.assertIsNotNone(self.child)
        self.assertEqual(self.child.returncode, 5)
        with self.sdk("pass"), self.workflow.sdk_rebuild(self.project):
            self.assertIsNotNone(self.child)
        self.assertEqual(self.child.returncode, 0)

    def test_foreground_exception_reaps_sdk(self):
        with self.sdk("import time; time.sleep(30)"), self.assertRaisesRegex(ValueError, "foreground"):
            with self.workflow.sdk_rebuild(self.project):
                raise ValueError("foreground")
        self.assertIsNotNone(self.child.returncode)
        self.assertNotEqual(self.child.returncode, 0)

    def test_sdk_deadline_reaps_child_and_blocks_next_phase(self):
        with self.sdk("import time; time.sleep(30)", expire=True), self.assertRaises(subprocess.TimeoutExpired):
            with self.workflow.sdk_rebuild(self.project):
                pass
            self.fail("Continued past an expired SDK rebuild")
        self.assertIsNotNone(self.child.returncode)


if __name__ == "__main__":
    unittest.main()
