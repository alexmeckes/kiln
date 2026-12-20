#!/usr/bin/env python3
"""Build an independent plugin and prove declared dependencies through export.

The output must be fresh. A cache copy is optional and never shares a mutable
Cargo target. Native/Wasm equality is exact; browser rendering is a separate check.
"""
import argparse
from build_storage import finish_proof, require_build_space
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import struct
import subprocess

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("reimport", ROOT / "scripts/check-asset-reimport.py")
reimport = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reimport)
save, require = reimport.save, reimport.require
ENTITY = "98000000-0000-4000-8000-000000000002"
RECIPE = "asset-sources/active.asset.json"


def wave():
    return (b"RIFF" + struct.pack("<I", 38) + b"WAVEfmt "
            + struct.pack("<IHHIIHH", 16, 1, 1, 8000, 16000, 2, 16)
            + b"data" + struct.pack("<Ih", 2, 31))


class Proof:
    def __init__(self, args):
        self.args = args
        self.output = args.output.resolve()
        self.output.mkdir(parents=True, exist_ok=False)
        self.project = self.output / "project"
        self.sequence = 0
        self.report = {"format": "declared-assets-project-proof-v1", "passed": False,
                       "checks": [], "limitations": ["Browser/GPU rendering is checked separately",
                       "No performance or runtime-computed asset coverage claim"]}

    def call(self, *args):
        self.sequence += 1
        result = subprocess.run([str(ROOT / "target/debug/engine"), *map(str, args)],
                                cwd=ROOT, text=True, capture_output=True, timeout=2400)
        stem = self.output / f"{self.sequence:03d}-{args[0]}"
        stem.with_suffix(".stdout.json").write_text(result.stdout)
        stem.with_suffix(".stderr.log").write_text(result.stderr)
        require(result.returncode == 0, f"{args[0]} failed: {result.stderr[-3000:]} {result.stdout[-3000:]}")
        envelope = json.loads(result.stdout)
        require(envelope["ok"] is True, str(envelope))
        return envelope["result"]

    def request(self, operation, value):
        path = self.output / f"{self.sequence + 1:03d}-{operation}.request.json"
        save(path, value)
        return self.call(operation, "--project", self.project, "--request", path)

    def check(self, text):
        self.report["checks"].append(text)
        save(self.output / "report.json", self.report)
        print(text, flush=True)

    def fixture(self):
        # Public scaffolding supplies the matching native/Wasm application hosts.
        self.call("new", self.project, "--template", "game")
        for directory in ["game/src", "scenes", "assets", "sources"]:
            (self.project / directory).mkdir(parents=True, exist_ok=True)
        (self.project / "engine.toml").write_text(
            'format_version = 1\nname = "Declared Asset Lab"\nentry_scene = "scenes/main.scene.json"\n'
            'game_crate = "game"\nengine_path = ' + json.dumps(str(ROOT)) + '\n')
        dependencies = "\n".join(f'{name} = {{ path = {json.dumps(str(ROOT / "crates" / name))} }}'
                                 for name in ["engine_core", "engine_model"])
        (self.project / "game/Cargo.toml").write_text(
            '[package]\nname = "game"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\n'
            + dependencies + '\nserde = { version = "1", features = ["derive"] }\n'
            'serde_json = { version = "1", features = ["float_roundtrip"] }\n'
            'bevy_ecs = { version = "=0.19.1", default-features = false, features = ["std"] }\n')
        shutil.copyfile(ROOT / "scripts/fixtures/asset-dependency-game.rs", self.project / "game/src/lib.rs")
        atlas = (ROOT / "test-assets/particles/atlas.png").read_bytes()
        dormant, _ = reimport.mutate_png(atlas)
        changed, _ = reimport.mutate_png(dormant)
        self.changed = changed
        self.assets = []
        for data, extension in [(atlas, "png"), (dormant, "png"), (wave(), "wav")]:
            asset_id = hashlib.sha256(data).hexdigest()
            (self.project / f"assets/{asset_id}.{extension}").write_bytes(data)
            self.assets.append(asset_id)
        (self.project / "sources/active.png").write_bytes(atlas)
        transform = {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}
        self.scene = {"schema_version": 1, "id": "98000000-0000-4000-8000-000000000001",
                      "label": "Independent declared assets", "entities": {
            ENTITY: {"label": "Custom configuration", "parent": None, "components": {"fixture.media@1": {
                "active": self.assets[0], "optional": None, "variants": {"boss/phase~2": [self.assets[1]]},
                "sound": self.assets[2], "ordinary_string": "f" * 64}}},
            "98000000-0000-4000-8000-000000000003": {"label": "Camera", "parent": None,
                "components": {"engine.transform3d@1": transform, "engine.camera2d@1": {"height": 6}}}}}
        save(self.project / "scenes/main.scene.json", self.scene)
        if self.args.cache_from:
            source = self.args.cache_from.resolve()
            require(source.is_dir() and source.name == "target", "Cache source must be an existing Cargo target")
            (self.project / ".engine").mkdir()
            subprocess.run(["cp", "-cR", str(source), str(self.project / ".engine/target")], check=True)
            self.report["cache_copy"] = {"source": str(source), "method": "exclusive APFS clone; original untouched"}
        save(self.output / "report.json", self.report)

    def run(self):
        self.fixture()
        build = self.call("build", "--project", self.project, "--profile", "release")
        self.report["build"] = build
        graph = self.request("asset-pipeline", {"operation": "inspect"})
        dependencies = graph["dependencies"]
        require({item["field"] for item in dependencies} == {"/active", "/variants/boss~1phase~02/0", "/sound"},
                "Discovery must expand exact declared fields and ignore ordinary hash strings")
        self.check("Independent factory discovers optional/map/array paths and dormant texture/audio")
        request = {"path": RECIPE, "expected_revision": None, "source_hash": self.assets[0], "track": {
            "id": "98000000-0000-4000-8000-000000000005", "label": "Active atlas", "source_path": "sources/active.png",
            "asset_id": self.assets[0], "importer": {"kind": "copy"}, "bindings": [{"kind": "reference",
                "scene": "scenes/main.scene.json", "entity_id": ENTITY, "component": "fixture.media@1", "field": "/active"}]}}
        for phase in ["adopt", "reimport"]:
            if phase == "reimport":
                (self.project / "sources/active.png").write_bytes(self.changed)
                graph = self.request("asset-pipeline", {"operation": "inspect", "path": RECIPE})
                request = {"path": RECIPE, "expected_revision": graph["read_set"][RECIPE]["revision"],
                           "source_hash": graph["source"]["hash"]}
            plan = self.request("asset-pipeline", {"operation": "prepare", "request": request})
            require(plan["ready"], "Expected conflict-free preparation")
            apply = {"operation": "apply", "request_id": phase, "request": request, "preparation_hash": plan["preparation_hash"]}
            receipt = self.request("asset-pipeline", apply)
            require(self.request("asset-pipeline", apply) == receipt, "Retry must return historical receipt")
        new_asset = hashlib.sha256(self.changed).hexdigest()
        self.scene["entities"][ENTITY]["components"]["fixture.media@1"]["active"] = new_asset
        require(json.loads((self.project / "scenes/main.scene.json").read_text()) == self.scene,
                "Reimport must change exactly the bound custom field")
        self.check("One guarded custom-field reimport preserves dormant and ordinary data; retries return exact receipts")
        scenario = {"path": "scenes/main.scene.json", "seed": 17, "ticks": 24, "actions": [], "assertions": [
            {"path": "/tick", "op": "eq", "value": 24}, {"path": "/fault", "op": "eq", "value": None},
            {"path": "/scene/entities/98000000-0000-4000-8000-000000000004/components/engine.sprite@1/texture",
             "op": "eq", "value": new_asset}]}
        native = self.request("scenario", scenario)
        require(native["passed"], "Native custom startup scenario failed")
        save(self.output / "native.json", native)
        save(self.output / "scenario.json", scenario)
        save(self.output / "source.json", self.scene)
        config = {"web": build["web"], "source": str(self.output / "source.json"), "native": str(self.output / "native.json"),
                  "scenario": str(self.output / "scenario.json"), "output": str(self.output)}
        save(self.output / "conformance-config.json", config)
        result = subprocess.run(["node", str(ROOT / "scripts/fixtures/asset-reimport-conformance.mjs"),
                                 str(self.output / "conformance-config.json")], text=True, capture_output=True, timeout=120)
        (self.output / "conformance.log").write_text(result.stdout + result.stderr)
        require(result.returncode == 0, result.stderr)
        self.report["conformance"] = json.loads((self.output / "conformance-report.json").read_text())
        self.check("Exact complete native/Wasm state and 12-tick Wasm save continuation pass")
        exported = self.call("export", "--project", self.project, "--scene", "scenes/main.scene.json",
                             "--web", ROOT / "web", "--output", self.output / "release-export")
        require(set(exported["manifest"]["assets"]) == {new_asset, self.assets[1], self.assets[2]},
                "Export must include dormant declarations and omit old/undeclared hashes")
        self.report["export"] = exported
        self.check("Release manifest packages exactly active texture, dormant texture and dormant audio")
        self.report["passed"] = True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cache-from", type=Path, help="Optional exclusive APFS clone of an existing Cargo target")
    parser.add_argument("--keep-build-cache", action="store_true")
    proof = Proof(parser.parse_args())
    try:
        require_build_space(proof.output)
        proof.run()
    except BaseException as error:
        proof.report["error"] = str(error)[:6000]
        raise
    finally:
        proof.report['storage_cleanup'] = finish_proof(proof.project, keep_cache=proof.args.keep_build_cache)
        save(proof.output / "report.json", proof.report)
