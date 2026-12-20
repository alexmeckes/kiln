#!/usr/bin/env python3
"""Verify bounded authored queries and guarded Tactics atlas reimport.

Run after freezing and rebuilding the SDK. Every run owns a fresh game clone and
private Cargo target. Discovery measurements retain actual serialized CLI reply
bytes and call counts; negative controls and verification are separate. Native/
Wasm parity and optional export do not establish browser or GPU acceptance.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import subprocess
import uuid
from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("asset_reimport_proof", ROOT / "scripts/check-asset-reimport.py")
reimport = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reimport)
require = reimport.require
save = reimport.save
digest = reimport.digest
snapshot_files = reimport.snapshot_files


def reference_key(row):
    return tuple(row[key] for key in
                 ("path", "document_kind", "document_id", "entity_id", "component", "field", "kind", "asset_id"))


class Harness(reimport.Harness):
    def __init__(self, args):
        args.game = "tactics-game"
        super().__init__(args)
        self.phase = "setup"
        self.report["format"] = "project-query-tactics-proof-v1"
        self.report["scope"] = ("Bounded public CLI discovery, observation-pinned atlas adoption/reimport, "
                                "exact native/Wasm campaign endpoint and Wasm save continuation")
        self.report["measurements"] = []

    def call(self, *arguments, failure=None):
        try:
            return super().call(*arguments, failure=failure)
        finally:
            path = self.output / f"{self.sequence:03d}-{arguments[0]}.stdout.json"
            if path.exists():
                raw = path.read_bytes()
                try:
                    envelope = json.loads(raw)
                    payload = envelope.get("result", envelope.get("error"))
                    payload_bytes = len(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode())
                except ValueError:
                    payload_bytes = None
                self.report["measurements"].append({
                    "phase": self.phase, "sequence": self.sequence, "command": arguments[0],
                    "expected_failure": failure, "serialized_reply_bytes": len(raw),
                    "compact_result_bytes": payload_bytes,
                })

    def write_report(self):
        phases = sorted({item["phase"] for item in self.report["measurements"]})
        self.report["measurement_totals"] = {
            phase: {"tool_calls": sum(item["phase"] == phase for item in self.report["measurements"]),
                    "serialized_reply_bytes": sum(item["serialized_reply_bytes"] for item in self.report["measurements"] if item["phase"] == phase)}
            for phase in phases}
        totals = self.report["measurement_totals"]
        if "baseline_full_asset_inspection" in totals and "successful_discovery" in totals:
            baseline, compact = totals["baseline_full_asset_inspection"], totals["successful_discovery"]
            page = next(item for item in self.report["measurements"] if item["phase"] == "successful_discovery")
            self.report["discovery_comparison"] = {"baseline": baseline, "compact_query_and_guards": compact,
                "default_query_page_only": {"tool_calls": 1, "serialized_reply_bytes": page["serialized_reply_bytes"]},
                "bytes_saved": baseline["serialized_reply_bytes"] - compact["serialized_reply_bytes"],
                "scope": "Known-asset lookup on the same initial inventory; full asset inspection (include_generated=false) versus all ten consumer rows plus complete guards; failures and tiny-page checks excluded",
                "selection_input": "Atlas asset_id supplied from the baseline tilemap dependency; this is not independent end-to-end asset discovery"}
        if "baseline_full_scene_inspection" in totals and "successful_entity_projection" in totals:
            baseline, compact = totals["baseline_full_scene_inspection"], totals["successful_entity_projection"]
            self.report["projection_comparison"] = {"baseline": baseline, "compact_projection": compact,
                "bytes_saved": baseline["serialized_reply_bytes"] - compact["serialized_reply_bytes"],
                "scope": "Same authored campaign texture field selected from full main-scene inspection versus one component-filtered entity projection; no publication guards included"}
        super().write_report()

    def query(self, request, failure=None):
        before = snapshot_files(self.project)
        result = self.request("query", request, failure=failure)
        require(snapshot_files(self.project) == before, "Authored query modified project content")
        if not failure:
            require(result["read_only"] is True, "Query must report read-only observation")
            require(len(json.dumps(result, ensure_ascii=False, separators=(",", ":")).encode()) <= 64 * 1024,
                    "Query result exceeded 64 KiB")
        return result

    def query_pages(self, request, limit):
        request = {**request, "limit": limit}
        rows, observation, seen = [], None, set()
        while True:
            page = self.query(request)
            if observation is None:
                observation = page["observation"]
            require(page["observation"] == observation, "Pagination changed observation")
            rows.extend(page["rows"])
            cursor = page.get("next_cursor")
            if cursor is None:
                require(page["matched_count"] == len(rows), "Pagination dropped or duplicated matching rows")
                return rows, observation
            key = json.dumps(cursor, sort_keys=True)
            require(page["rows"] and key not in seen, "Pagination did not advance")
            seen.add(key)
            request["cursor"] = cursor

    def discovery(self, asset, phase):
        self.phase = phase
        rows, observation = self.query_pages({"operation": "asset_consumers", "asset_id": asset}, 25)
        guards = self.query({"operation": "guards", "observation": observation})
        require(guards["observation"] == observation, "Guards refreshed the observation")
        return rows, guards

    def warm_private_cache(self):
        if not self.args.cache_from:
            return
        source = self.args.cache_from.resolve()
        require(not self.args.cache_from.is_symlink(), "Cache ownership root cannot be a symlink")
        expected = ROOT / "test-results/asset-reimport/tactics-declared-20261008-1"
        require(source == expected, "Only the reviewed prior Tactics fixture may warm this proof")
        owner = json.loads((source / "fixture-owner.json").read_text())
        require(owner == {"harness": "asset-reimport-game-proof-v1", "source": str(self.source),
                          "output": str(source), "reuse": False}, "Cache source ownership marker mismatch")
        prior_bytes = (source / "report.json").read_bytes()
        prior = json.loads(prior_bytes)
        require(prior["passed"] is True and prior["game"] == self.args.game and prior["sdk"] == str(ROOT),
                "Cache source must be a successful owned Tactics proof")
        source_target = source / "project/.engine/target"
        target = self.project / ".engine/target"
        require(source_target.is_dir() and not source_target.is_symlink() and not target.exists(),
                "Private target must be new and source target must be owned")
        target.parent.mkdir(exist_ok=True)
        # macOS clonefile-backed copies have separate inodes. Never hard-link
        # Cargo targets or copy selected-build state into a fresh fixture.
        result = subprocess.run(["cp", "-cR", str(source_target), str(target)], capture_output=True,
                                text=True, timeout=self.args.timeout)
        require(result.returncode == 0, "Private reflink cache clone failed: " + result.stderr)
        sampled = next(path for path in source_target.rglob("*.rlib") if path.is_file())
        duplicate = target / sampled.relative_to(source_target)
        require(sampled.stat().st_ino != duplicate.stat().st_ino, "Cargo target was hard-linked")
        self.report["cache_warmup"] = {
            "kind": "private_cargo_cache_warmup", "strategy": "APFS cp -cR; separate inode target cache only",
            "from": str(source_target), "to": str(target), "source_fixture_owner": owner,
            "source_proof_report_sha256": digest(prior_bytes),
            "copies_build_selection_or_authored_content": False, "shared_sdk_target": False,
            "status": "Current coherent native/Wasm build still required",
        }
        self.write_report()

    def run(self):
        self.phase = "build"
        build = self.call("build", "--project", self.project, "--profile", "dev")
        self.report["build"] = {key: build[key] for key in ("build_id", "source_hash", "native", "web")}

        self.phase = "negative_controls"
        game_code = self.project / "game/src/lib.rs"
        original_code = game_code.read_bytes()
        selection = self.project / ".engine/build-status.json"
        selected_bytes = selection.read_bytes()
        builds_before = sorted(path.name for path in (self.project / ".engine/builds").iterdir())
        try:
            game_code.write_bytes(original_code + b"\n// Authored-query stale-build negative control.\n")
            self.query({"operation": "entities", "limit": 1}, failure="build_not_fresh")
            require(selection.read_bytes() == selected_bytes and
                    sorted(path.name for path in (self.project / ".engine/builds").iterdir()) == builds_before,
                    "Read-only query rebuilt or changed the selected application")
        finally:
            game_code.write_bytes(original_code)
        self.report["stale_build_control"] = {"rejected": "build_not_fresh", "build_selection_unchanged": True,
                                               "build_directory_unchanged": True, "original_code_restored": True}

        # The baseline retains its whole reply and uses the same immutable game
        # inventory. Its entity oracle is filesystem-only validation, not input
        # to compact consumer discovery or recipe binding selection.
        self.phase = "baseline_full_asset_inspection"
        graph = self.readonly("inspect", include_generated=False)
        original_scenes = reimport.scenes_from_graph(self.project, graph)
        tile_assets = {row["asset_id"] for row in graph["dependencies"] if row["component"] == "engine.tilemap@1"}
        require(len(tile_assets) == 1, "Expected one shared Tactics atlas")
        asset = next(iter(tile_assets))
        self.report["discovery_input"] = {"asset_id": asset, "source": "Baseline full-inspection tilemap dependency",
                                           "independent_end_to_end_discovery": False}
        expected_references = sorted(reference_key(row) for row in graph["dependencies"] if row["asset_id"] == asset)
        consumers, guards = self.discovery(asset, "successful_discovery")
        require(sorted(map(reference_key, consumers)) == expected_references,
                "Compact consumer discovery differs from complete dependency inspection")
        require(len(consumers) == 10, "The original Tactics atlas must have all ten declared references")
        require(sum(row["component"] == "tactics.campaign@1" and row["field"] == "/texture" for row in consumers) == 1,
                "Compact discovery omitted the game-owned campaign texture")
        require(guards["read_set"] == graph["read_set"] and guards["world_roots"] == graph["world_roots"],
                "Query guards must cover the full dependency inventory")
        self.report["original_consumers"] = consumers
        self.report["original_observation"] = guards["observation"]
        self.record("Compact discovery matches all ten full-inspection atlas references, including the declared campaign texture")

        self.phase = "verification"
        tiny, tiny_observation = self.query_pages({"operation": "asset_consumers", "asset_id": asset}, 1)
        require(tiny == consumers and tiny_observation == guards["observation"],
                "Tiny-page traversal differs from the complete ordered result")
        self.phase = "baseline_full_scene_inspection"
        full_scene = self.call("inspect", self.project / "scenes/main.scene.json")
        self.phase = "successful_entity_projection"
        selected = self.query({"operation": "entities", "filter": {"components": ["tactics.campaign@1"]},
                               "fields": ["/components/tactics.campaign@1/texture"]})
        require(selected["matched_count"] == 1 and selected["rows"][0]["fields"][0]["value"] == asset,
                "Custom component projection did not find the campaign texture")
        selected_row = selected["rows"][0]
        require(full_scene["scene"]["entities"][selected_row["entity_id"]]["components"]["tactics.campaign@1"]["texture"] ==
                selected_row["fields"][0]["value"], "Compact projection differs from full-scene inspection")

        assets = sorted((self.project / "assets").glob(asset + ".*"))
        require(len(assets) == 1, "Expected one original immutable atlas")
        original_source = assets[0].read_bytes()
        require(digest(original_source) == asset, "Original immutable atlas has invalid identity")
        source_path = "sources/query-board-atlas.png"
        destination = self.project / source_path
        destination.parent.mkdir(exist_ok=True)
        destination.write_bytes(original_source)
        bindings = [{"kind": "reference", "scene": row["path"], "entity_id": row["entity_id"],
                     "component": row["component"], "field": row["field"]} for row in consumers]
        require(all(row["document_kind"] == "scene" and row["ownership"]["kind"] == "local" for row in consumers),
                "The ten original consumer bindings must be locally authored scene fields")
        recipe_path = "asset-sources/query-board-atlas.asset.json"
        track = {"id": str(uuid.uuid4()), "label": "Query proof atlas", "source_path": source_path,
                 "asset_id": asset, "importer": {"kind": "copy"}, "bindings": bindings}
        adoption = {"path": recipe_path, "expected_revision": None, "source_hash": asset,
                    "track": track, "query_observation": guards["observation"]}
        self.phase = "successful_workflow"
        prepared = self.prepare(adoption)

        # The negative control begins after a one-row page and a valid prepare.
        # A new consumer invalidates both without rewriting the original payload.
        self.phase = "negative_controls"
        tiny_first = self.query({"operation": "asset_consumers", "asset_id": asset, "limit": 1})
        witness_path = "scenes/query-unbound.scene.json"
        witness = copy.deepcopy(original_scenes["scenes/main.scene.json"])
        witness["id"] = str(uuid.uuid4())
        witness["label"] = "Unbound authored-query witness"
        require(not any("engine.world@1" in entity["components"] for entity in witness["entities"].values()),
                "Witness must be a standalone scene")
        reads = copy.deepcopy(guards["read_set"])
        reads[witness_path] = {"document_id": witness["id"], "revision": None}
        self.report["witness_receipt"] = self.request("transact", {
            "operation": "apply_content", "request_id": "query-create-unbound-consumer",
            "validation_catalog": guards["validation_catalog"], "read_set": reads,
            "writes": {witness_path: witness}, "world_roots": guards["world_roots"],
            "query_observation": guards["observation"],
        })
        self.query({"operation": "asset_consumers", "asset_id": asset, "limit": 1,
                    "cursor": tiny_first["next_cursor"]}, failure="stale_query_observation")
        self.query({"operation": "guards", "observation": guards["observation"]}, failure="stale_query_observation")
        self.readonly("apply", request_id="query-reject-stale-adoption", request=adoption,
                      preparation_hash=prepared["preparation_hash"], failure="stale_query_observation")
        require(not (self.project / recipe_path).exists(), "Stale query adoption published a recipe")
        self.record("A new unbound consumer invalidates the original tiny-page cursor, guard lookup and prepared adoption")

        current_consumers, fresh_guards = self.discovery(asset, "successful_workflow")
        require(any(row["path"] == witness_path for row in current_consumers), "Requery missed the new consumer")
        require([row for row in current_consumers if row["path"] != witness_path] == consumers,
                "Requery changed an original consumer")
        # Replanning is explicit: retain reviewed binding scope, but reobserve the
        # new complete inventory. The witness intentionally stays unbound.
        adoption = {**adoption, "query_observation": fresh_guards["observation"]}
        prepared = self.prepare(adoption)
        self.report["adoption_receipt"] = self.apply_twice(adoption, prepared, "query-adopt-atlas")
        require(reimport.scenes_from_graph(self.project, graph) == original_scenes,
                "Adoption changed an original authored scene")
        require(json.loads((self.project / witness_path).read_text()) == witness, "Adoption changed the witness")

        changed_source, mutation = reimport.mutate_png(original_source)
        new_asset = digest(changed_source)
        require(new_asset != asset, "The PNG fixture must change actual pixels")
        destination.write_bytes(changed_source)
        self.report["mutation"] = mutation
        self.report["old_asset_id"], self.report["new_asset_id"] = asset, new_asset
        _, current_guards = self.discovery(asset, "successful_workflow")
        require(recipe_path in current_guards["read_set"], "Query inventory omitted the newly adopted recipe")
        request = {"path": recipe_path, "expected_revision": current_guards["read_set"][recipe_path]["revision"],
                   "source_hash": new_asset, "query_observation": current_guards["observation"]}
        prepared = self.prepare(request)
        receipt = self.apply_twice(request, prepared, "query-reimport-atlas")
        self.report["reimport_receipt"] = receipt

        expected = copy.deepcopy(original_scenes)
        expected[witness_path] = witness
        for row in consumers:
            component = expected[row["path"]]["entities"][row["entity_id"]]["components"][row["component"]]
            reimport.pointer_set(component, row["field"], new_asset)
        after = {path: json.loads((self.project / path).read_text()) for path in expected}
        require(after == expected, "Reimport changed fields outside the ten query-selected atlas references")
        require(assets[0].read_bytes() == original_source, "Reimport changed the original immutable atlas")
        campaign = next(row for row in consumers if row["component"] == "tactics.campaign@1")
        require(any(document["path"] == campaign["path"] and document["write"] for document in receipt["documents"]),
                "Campaign texture was not committed with the original atlas recipe")
        self.report["tracked_game_configuration"] = {"recipe_path": recipe_path,
            "transaction_id": receipt["transaction_id"], "reference": campaign, "separate_repair_operation": False}
        self.report["scene_semantic_hashes"] = {
            path: digest(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()) for path, value in after.items()}
        self.record("Original-payload adoption/reimport retries are exact; one recipe updates all ten references and preserves every unrelated scene value")

        self.phase = "verification"
        final_graph = self.readonly("inspect", path=recipe_path)
        require(final_graph["recipe"]["asset_id"] == new_asset, "Recipe failed to advance its immutable asset")
        new_consumers, _ = self.query_pages({"operation": "asset_consumers", "asset_id": new_asset}, 1)
        require(len(new_consumers) == 10 and {row["path"] for row in new_consumers} <= set(original_scenes),
                "New atlas did not retain the exact ten reviewed consumers")
        old_consumers, _ = self.query_pages({"operation": "asset_consumers", "asset_id": asset}, 2)
        require(old_consumers and {row["path"] for row in old_consumers} == {witness_path},
                "Unbound witness failed to retain its original atlas")
        status = self.call("build-status", "--project", self.project)
        require(status["status"] == "ready" and status["stale"] is False and status["build_id"] == build["build_id"],
                "SDK changed during proof or authored edits invalidated compiled code")
        self.conformance(build, original_scenes, after, new_asset, asset)
        require(snapshot_files(self.source) == self.original_files, "Proof modified the original game")
        self.report["passed"] = True

    def conformance(self, build, original_scenes, after, new_asset, old_asset):
        self.phase = "runtime_verification"
        scenario = json.loads((self.project / "tests/campaign.scenario.json").read_text())
        native = self.request("scenario", scenario)
        require(native["passed"] is True, "Public native campaign assertions failed")
        presentation = native["snapshot"]["entities"]
        authored_ids = set(original_scenes[scenario["path"]]["entities"])
        spawned = [{"entity_id": entity["id"], "texture": entity["sprite"]["texture"]}
                   for entity in presentation if "sprite" in entity and entity["id"] not in authored_ids]
        textures = {entity[component]["texture"] for entity in presentation
                    for component in ("sprite", "tilemap") if component in entity}
        require(any(item["texture"] == new_asset for item in spawned) and old_asset not in textures,
                "Runtime campaign did not use the reimported atlas for spawned sprites")
        self.report["runtime_spawned_sprites"] = spawned
        self.report["runtime_presentation_textures"] = sorted(textures)
        native_path = self.output / "campaign.native-result.json"
        save(native_path, native)
        source = (self.request("world", {"path": scenario["path"], "op": "bundle"})["bundle"]
                  if scenario.get("mode") == "session" else after[scenario["path"]])
        source_file = self.output / "campaign.runtime-source.json"
        save(source_file, source)
        config = self.output / "conformance-config.json"
        save(config, {"web": build["web"], "source": str(source_file), "native": str(native_path),
                      "scenario": str(self.project / "tests/campaign.scenario.json"), "output": str(self.output)})
        result = subprocess.run(["node", str(ROOT / "scripts/fixtures/asset-reimport-conformance.mjs"), str(config)],
                                cwd=ROOT, capture_output=True, text=True, timeout=self.args.timeout)
        (self.output / "conformance.log").write_text(result.stdout + result.stderr)
        require(result.returncode == 0, "Native/Wasm conformance failed: " + result.stderr[-6000:])
        self.report["conformance"] = json.loads((self.output / "conformance-report.json").read_text())
        require(self.report["conformance"]["passed"] is True, "Conformance helper did not pass")
        self.record("Native campaign passes; Wasm reaches its exact complete endpoint and restores through 12 idle ticks")
        if self.args.export:
            self.phase = "export"
            self.report["export"] = self.call("export", "--project", self.project, "--scene", scenario["path"],
                                               "--web", ROOT / "web", "--output", self.output / "release-export")
            exported = set(self.report["export"]["manifest"]["assets"])
            require(new_asset in exported and textures <= exported, "Release export omitted a campaign texture")
            self.record("Fresh release export contains the changed atlas and runtime campaign textures")


def main():
    if not __debug__:
        raise SystemExit("Run the acceptance harness without Python -O or -OO")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--continue-build", action="store_true",
                        help="Resume only this harness's owned untouched initial-build fixture")
    parser.add_argument("--cache-from", type=Path,
                        help="Privately reflink only the reviewed prior tactics-declared-20261008-1 Cargo target")
    parser.add_argument("--prepare-only", action="store_true",
                        help="Create owned fresh clone/private cache and stop before any build; resume after SDK freeze")
    parser.add_argument("--export", action="store_true")
    parser.add_argument("--timeout", type=int, default=1800)
    parser.add_argument("--keep-build-cache", action="store_true")
    args = parser.parse_args()
    require(not (args.continue_build and args.cache_from), "Do not reseed a continuation's existing private target")
    harness = Harness(args)
    require_build_space(harness.output)
    harness.clone()
    if args.cache_from:
        harness.warm_private_cache()
    if args.prepare_only:
        print(json.dumps({"prepared": True, "report": str(harness.output / "report.json"), "built": False}), flush=True)
        return
    try:
        require_build_space(harness.output)
        harness.run()
    except BaseException as error:
        harness.report["error"] = f"{type(error).__name__}: {str(error)[:6000]}"
        raise
    finally:
        harness.report['storage_cleanup'] = finish_proof(harness.project, keep_cache=args.keep_build_cache)
        harness.write_report()
    print(json.dumps({"passed": harness.report["passed"], "report": str(harness.output / "report.json"),
                      "checks": len(harness.report["checks"]), "seconds": harness.report["seconds"]}), flush=True)


if __name__ == "__main__":
    main()
