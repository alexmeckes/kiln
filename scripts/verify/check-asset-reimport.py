#!/usr/bin/env python3
"""Exercise tracked reimport on a fresh isolated copy of a real game.

Run only after freezing and rebuilding the SDK. This harness never edits the
original game. Each output must be new; its project has a private Cargo target.
Native/Wasm endpoint and Wasm save continuation checks do not establish GPU,
browser, physical-input, visual quality or mobile acceptance. --export additionally
packages a fresh release, but does not launch its player.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import time
import uuid
import zlib
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parents[2]
IGNORED = {".engine", ".git", "target", "exports", "test-results", "node_modules", ".DS_Store"}


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


def snapshot_files(project):
    """Hash all non-cache files, including sources, content, code and immutable blobs."""
    result = {}
    for path in sorted(project.rglob("*")):
        relative = path.relative_to(project)
        if any(part in IGNORED for part in relative.parts):
            continue
        require(not path.is_symlink(), f"Fixture must not contain symlink {relative}")
        if path.is_file():
            result[relative.as_posix()] = digest(path.read_bytes())
    return result


def scenes_from_graph(project, graph):
    paths = sorted({dependency["path"] for dependency in graph["dependencies"]
                    if dependency["document_kind"] == "scene"}
                   | {path for path in graph["read_set"] if path.endswith(".scene.json")})
    return {path: json.loads((project / path).read_text()) for path in paths}


def pointer_set(value, pointer, replacement):
    require(pointer.startswith("/"), f"Expected component-relative pointer: {pointer}")
    parts = [part.replace("~1", "/").replace("~0", "~") for part in pointer[1:].split("/")]
    for part in parts[:-1]:
        value = value[int(part)] if isinstance(value, list) else value[part]
    key = int(parts[-1]) if isinstance(value, list) else parts[-1]
    value[key] = replacement


def under_root(scene, entity_id, root_id):
    visited = set()
    while entity_id is not None:
        if entity_id == root_id:
            return True
        require(entity_id not in visited, "Unexpected hierarchy cycle in admitted scene")
        visited.add(entity_id)
        entity_id = scene["entities"][entity_id].get("parent")
    return False


def mutate_glb(data):
    require(data[:4] == b"glTF" and struct.unpack_from("<I", data, 4)[0] == 2, "Expected GLB 2")
    require(struct.unpack_from("<I", data, 8)[0] == len(data), "GLB length mismatch")
    chunks = []
    offset = 12
    while offset < len(data):
        length, kind = struct.unpack_from("<II", data, offset)
        payload = data[offset + 8:offset + 8 + length]
        require(len(payload) == length, "Truncated GLB chunk")
        chunks.append((kind, payload))
        offset += 8 + length
    require(offset == len(data) and chunks[0][0] == 0x4E4F534A, "Missing GLB JSON")
    document = json.loads(chunks[0][1])
    old_document = copy.deepcopy(document)
    require(document.get("materials"), "Character needs an imported material")
    material = document["materials"][0].setdefault("pbrMetallicRoughness", {})
    old_factor = material.get("baseColorFactor", [1, 1, 1, 1])
    material["baseColorFactor"] = [0.27, 0.71, 0.48, old_factor[3]]
    material["roughnessFactor"] = 0.79
    require(document != old_document, "Fixture must make a genuine source material change")
    encoded = json.dumps(document, separators=(",", ":")).encode()
    chunks[0] = (chunks[0][0], encoded + b" " * (-len(encoded) % 4))
    body = b"".join(struct.pack("<II", len(payload), kind) + payload for kind, payload in chunks)
    changed = b"glTF" + struct.pack("<II", 2, len(body) + 12) + body
    return changed, {"kind": "glb_material", "material_index": 0,
                     "before": old_document["materials"][0], "after": document["materials"][0],
                     "binary_chunks_unchanged": True, "topology_unchanged": True}


def mutate_png(data):
    """Decode bounded noninterlaced 8-bit RGB(A), tint pixels, preserve dimensions/alpha."""
    require(data.startswith(b"\x89PNG\r\n\x1a\n"), "Board texture must be PNG")
    offset, compressed, header = 8, bytearray(), None
    while offset < len(data):
        length = struct.unpack_from(">I", data, offset)[0]
        kind = data[offset + 4:offset + 8]
        payload = data[offset + 8:offset + 8 + length]
        require(len(payload) == length, "Truncated PNG chunk")
        checksum = struct.unpack_from(">I", data, offset + 8 + length)[0]
        require(zlib.crc32(kind + payload) == checksum, "Invalid PNG fixture CRC")
        if kind == b"IHDR":
            header = payload
        if kind == b"IDAT":
            compressed.extend(payload)
        offset += length + 12
    require(header is not None, "Missing PNG dimensions")
    width, height, depth, color, compression, filtering, interlace = struct.unpack(">IIBBBBB", header)
    require(depth == 8 and color in (2, 6) and (compression, filtering, interlace) == (0, 0, 0),
            "Fixture tint supports noninterlaced 8-bit RGB/RGBA only")
    require(0 < width <= 4096 and 0 < height <= 4096 and width * height <= 4_194_304,
            "Fixture texture exceeds engine limits")
    channels = 4 if color == 6 else 3
    stride = width * channels
    raw = zlib.decompress(compressed)
    require(len(raw) == (stride + 1) * height, "Unexpected PNG decoded size")
    previous, rows, changed_pixels = bytearray(stride), [], 0
    for row_index in range(height):
        start = row_index * (stride + 1)
        filter_kind = raw[start]
        row = bytearray(raw[start + 1:start + 1 + stride])
        require(0 <= filter_kind <= 4, "Unsupported PNG scanline filter")
        for column in range(stride):
            left = row[column - channels] if column >= channels else 0
            above = previous[column]
            upper_left = previous[column - channels] if column >= channels else 0
            paeth = left + above - upper_left
            distances = [abs(paeth - left), abs(paeth - above), abs(paeth - upper_left)]
            prediction = [left, above, upper_left][distances.index(min(distances))]
            delta = [0, left, above, (left + above) // 2, prediction][filter_kind]
            row[column] = (row[column] + delta) & 255
        previous = row[:]
        for column in range(0, stride, channels):
            if channels == 3 or row[column + 3] != 0:
                row[column] = (row[column] + 61) & 255
                row[column + 1] = (row[column + 1] + 23) & 255
                changed_pixels += 1
        rows.append(b"\0" + row)

    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))

    require(changed_pixels > 0, "Fixture tint must change visible pixels")
    changed = (data[:8] + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(b"".join(rows), 9))
               + chunk(b"IEND", b""))
    return changed, {"kind": "png_pixel_tint", "width": width, "height": height,
                     "changed_visible_pixels": changed_pixels, "alpha_unchanged": True}


class Harness:
    def __init__(self, args):
        self.args = args
        self.output = args.output.resolve()
        self.project = self.output / "project"
        self.source = ROOT / "examples" / args.game
        self.engine = args.engine.resolve()
        self.sequence = 0
        self.started = time.monotonic()
        self.report = {"format": "asset-reimport-game-proof-v1", "passed": False,
                       "game": args.game, "project": str(self.project), "sdk": str(ROOT),
                       "checks": [], "scope": "Public CLI authoring, native campaign endpoint, exact native/Wasm endpoint and Wasm save continuation",
                       "limitations": ["No GPU/browser or physical-input acceptance", "No visual-quality or performance claim",
                                       "No native restored-continuation comparison in this harness"]}

    def record(self, message):
        self.report["checks"].append(message)
        self.write_report()
        print(json.dumps({"check": message, "seconds": round(time.monotonic() - self.started, 2)}), flush=True)

    def write_report(self):
        self.report["seconds"] = round(time.monotonic() - self.started, 2)
        save(self.output / "report.json", self.report)

    def call(self, *arguments, failure=None):
        self.sequence += 1
        stem = f"{self.sequence:03d}-{arguments[0]}"
        result = subprocess.run([str(self.engine), *map(str, arguments)], cwd=ROOT,
                                capture_output=True, text=True, timeout=self.args.timeout)
        (self.output / f"{stem}.stdout.json").write_text(result.stdout)
        (self.output / f"{stem}.stderr.log").write_text(result.stderr)
        try:
            envelope = json.loads(result.stdout)
        except ValueError as error:
            raise AssertionError(result.stderr[-6000:] + result.stdout[-6000:]) from error
        if failure:
            require(result.returncode != 0 and envelope.get("ok") is False, f"Expected rejection {failure}")
            require(envelope["error"]["code"] == failure, str(envelope)[:6000])
            return envelope["error"]
        require(result.returncode == 0 and envelope.get("ok") is True, str(envelope)[:6000])
        return envelope["result"]

    def request(self, command, value, failure=None):
        path = self.output / f"{self.sequence + 1:03d}-{command}.request.json"
        save(path, value)
        return self.call(command, "--project", self.project, "--request", path, failure=failure)

    def pipeline(self, operation, **fields):
        return self.request("asset-pipeline", {"operation": operation, **fields})

    def readonly(self, operation, failure=None, **fields):
        before = snapshot_files(self.project)
        result = self.request("asset-pipeline", {"operation": operation, **fields}, failure=failure)
        require(snapshot_files(self.project) == before, f"{operation} mutated authored, source or immutable asset files")
        return result

    def prepare(self, request):
        result = self.readonly("prepare", request=request)
        require(result["read_only"] is True and result["ready"] is True and not result["conflicts"],
                "Preparation must be read-only and conflict-free")
        return result

    def apply_twice(self, request, prepared, request_id):
        operation = {"operation": "apply", "request_id": request_id, "request": request,
                     "preparation_hash": prepared["preparation_hash"]}
        first = self.request("asset-pipeline", operation)
        before = snapshot_files(self.project)
        second = self.request("asset-pipeline", operation)
        require(first == second, "Retry did not return the exact original transaction receipt")
        require(snapshot_files(self.project) == before, "Retry changed authored files or asset blobs")
        return first

    def refresh_after_reimport(self, build, receipt, request, prepared):
        status = self.call("build-status", "--project", self.project)
        require(status["build_id"] == build["build_id"], "Selected build changed during reimport")
        if status["stale"] is False:
            return build

        # A Rust include can make an authored scene a real compiler input.
        # Rebuild only when every invalidation is a scene write in this receipt.
        invalidation = status["invalidation"]
        written = {f"project/{doc['path']}": (doc["before_revision"], doc["after_revision"])
                   for doc in receipt["documents"] if doc["write"] and doc["path"].endswith(".scene.json")}
        changes = invalidation["changed_inputs"]
        require(changes and not invalidation["truncated"] and invalidation["total_changed"] == len(changes)
                and invalidation["previous_input_index_available"] and invalidation["previous_configuration_available"]
                and not invalidation["environment_or_policy_changed"]
                and all(not change["path_truncated"] and written.get(change["path"]) == (change["before"], change["after"])
                        for change in changes), "Unexpected compiled input changed during reimport")

        retry = {"operation": "apply", "request_id": receipt["request_id"], "request": request,
                 "preparation_hash": prepared["preparation_hash"]}
        before = snapshot_files(self.project)
        self.request("asset-pipeline", {**retry, "preparation_hash": "0" * 64}, failure="request_id_conflict")
        self.request("asset-pipeline", {**retry, "request_id": "uncommitted-" + receipt["request_id"]},
                     failure="build_not_fresh")
        require(before == snapshot_files(self.project), "Rejected stale requests changed project content")
        rebuilt = self.call("build", "--project", self.project, "--profile", "dev")
        require(rebuilt["build_id"] != build["build_id"] and rebuilt["source_hash"] == status["current_source_hash"],
                "Rebuild did not publish the observed post-reimport inputs")
        self.report.setdefault("embedded_scene_rebuilds", []).append({
            "previous": build["build_id"], "current": rebuilt["build_id"], "changes": changes})
        return rebuilt

    def clone(self):
        require(self.output != self.source and self.source not in self.output.parents and self.output not in self.source.parents,
                "Evidence must not replace or be nested inside the original game")
        identity = {"harness": self.report["format"], "source": str(self.source),
                    "output": str(self.output), "reuse": False}
        if self.args.continue_build:
            require(not self.output.is_symlink() and not self.project.is_symlink(), "Continuation cannot follow symlinked fixture roots")
            require(json.loads((self.output / "fixture-owner.json").read_text()) == identity,
                    "Continuation requires this harness's exact ownership marker")
            prior_bytes = (self.output / "report.json").read_bytes()
            prior = json.loads(prior_bytes)
            require(prior["game"] == self.args.game and prior["sdk"] == str(ROOT)
                    and prior["project"] == str(self.project) and not prior["checks"] and not prior["passed"],
                    "Continuation is limited to an unfinished initial build before any proof checks")
            require(not list((self.project / "asset-sources").glob("*.asset.json")),
                    "An adopted recipe cannot be reused by build continuation")
            self.original_files = snapshot_files(self.source)
            expected = dict(self.original_files)
            for relative in expected:
                if relative == "engine.toml":
                    text = re.sub(r'engine_path\s*=\s*"[^"]+"', 'engine_path = ' + json.dumps(str(ROOT)),
                                  (self.source / relative).read_text())
                    expected[relative] = digest(text.encode())
                elif Path(relative).name == "Cargo.toml":
                    text = re.sub(r'path\s*=\s*"../../../crates/([^"]+)"',
                                  lambda match: 'path = ' + json.dumps(str(ROOT / "crates" / match[1])),
                                  (self.source / relative).read_text())
                    expected[relative] = digest(text.encode())
            require(snapshot_files(self.project) == expected,
                    "Continuation requires unchanged cloned game content and exact pinned SDK paths")
            attempt = 1
            while (self.output / f"attempt-{attempt:03d}.report.json").exists():
                attempt += 1
            archive = self.output / f"attempt-{attempt:03d}.report.json"
            with archive.open("xb") as handle:
                handle.write(prior_bytes)
            self.sequence = max((int(match.group(1)) for path in self.output.iterdir()
                                 if (match := re.match(r"^(\d+)-", path.name))), default=0)
            self.report["continued_initial_build"] = {"previous_report": archive.name,
                                                       "previous_error": prior.get("error"),
                                                       "first_command_sequence": self.sequence + 1}
            if "cache_warmup" in prior:
                self.report["cache_warmup"] = prior["cache_warmup"]
            self.write_report()
            return
        self.output.mkdir(parents=True, exist_ok=False)
        save(self.output / "fixture-owner.json", identity)
        self.original_files = snapshot_files(self.source)
        shutil.copytree(self.source, self.project, ignore=shutil.ignore_patterns(*IGNORED))
        manifest = self.project / "engine.toml"
        text, count = re.subn(r'engine_path\s*=\s*"[^"]+"', 'engine_path = ' + json.dumps(str(ROOT)), manifest.read_text())
        require(count == 1, "Expected one engine_path in fixture manifest")
        manifest.write_text(text)
        for cargo in self.project.rglob("Cargo.toml"):
            text = re.sub(r'path\s*=\s*"../../../crates/([^"]+)"',
                          lambda match: 'path = ' + json.dumps(str(ROOT / "crates" / match[1])), cargo.read_text())
            cargo.write_text(text)
        require(not (self.project / ".engine").exists(), "Private build cache must start absent")
        self.write_report()

    def choose_recipe(self, graph, scenes):
        if self.args.game == "action-game":
            candidates = []
            for path, scene in scenes.items():
                for entity_id, entity in scene["entities"].items():
                    if "engine.skin@1" not in entity["components"]:
                        continue
                    asset = entity["components"]["engine.mesh@1"]["asset"]
                    current = entity_id
                    while current and "engine.rig@1" not in scene["entities"][current]["components"]:
                        current = scene["entities"][current].get("parent")
                    require(current is not None, "Skinned character has no rig ancestor")
                    candidates.append((asset, path, current))
            require(candidates and len({item[0] for item in candidates}) == 1, "Expected one shared courier source")
            asset = candidates[0][0]
            inspected = self.request("character", {"operation": "inspect", "asset_id": asset})
            names = [clip["name"] for clip in inspected["summary"]["clips"]]
            require("animation_0" in names, "Expected inspected Cesium locomotion source")
            bindings = [{"kind": "character", "scene": path, "root_id": root}
                        for _, path, root in sorted(set(candidates))]
            importer = {"kind": "character", "autoplay": None, "clips": {
                "idle": {"source": None, "looped": True},
                **{name: {"source": "animation_0", "looped": True}
                   for name in ("walk", "run")}}}
            self.report["preserved_character_clips"] = {
                binding["scene"]: sorted(scenes[binding["scene"]]["entities"][binding["root_id"]]["components"]["engine.rig@1"]["clips"])
                for binding in bindings}
            return asset, bindings, importer, "courier", mutate_glb
        tile_assets = {dependency["asset_id"] for dependency in graph["dependencies"]
                       if dependency["document_kind"] == "scene" and dependency["component"] == "engine.tilemap@1"}
        require(len(tile_assets) == 1, "Expected a shared Tactics board atlas")
        asset = next(iter(tile_assets))
        campaigns = [(path, entity_id, entity["components"]["tactics.campaign@1"])
                     for path, scene in scenes.items() for entity_id, entity in scene["entities"].items()
                     if "tactics.campaign@1" in entity["components"]]
        require(len(campaigns) == 1, "Expected one Tactics campaign configuration")
        expected_campaign_fields = {(path, entity_id, "/" + field): campaign[field]
                                    for path, entity_id, campaign in campaigns for field in ("texture", "sound")}
        custom_dependencies = [item for item in graph["dependencies"]
                               if item["document_kind"] == "scene" and item["component"] == "tactics.campaign@1"]
        require({(item["path"], item["entity_id"], item["field"]): item["asset_id"]
                 for item in custom_dependencies} == expected_campaign_fields,
                "Typed dependency discovery must include both campaign texture and sound")
        require(campaigns[0][2]["texture"] == asset, "Campaign sprites must use the tracked board atlas")
        self.report["declared_game_dependencies"] = custom_dependencies
        consumers = [dependency for dependency in graph["dependencies"] if dependency["asset_id"] == asset]
        require(all(item["document_kind"] == "scene" and not item["prefab_linked"] for item in consumers),
                "Board atlas consumers must be independently authorable scenes")
        bindings = [{"kind": "reference", "scene": item["path"], "entity_id": item["entity_id"],
                     "component": item["component"], "field": item["field"]} for item in consumers]
        self.report["bound_texture_components"] = sorted({item["component"] for item in consumers})
        self.report["level_map_present"] = any("level_map" in component for scene in scenes.values()
                                              for entity in scene["entities"].values() for component in entity["components"])
        return asset, bindings, {"kind": "copy"}, "board-atlas", mutate_png

    def run(self):
        build = self.call("build", "--project", self.project, "--profile", "dev")
        self.report["build"] = {key: build[key] for key in ("build_id", "source_hash", "native", "web")}
        graph = self.readonly("inspect")
        original_scenes = scenes_from_graph(self.project, graph)
        asset, bindings, importer, label, mutate = self.choose_recipe(graph, original_scenes)
        assets = sorted((self.project / "assets").glob(asset + ".*"))
        require(len(assets) == 1, "Expected one immutable original blob")
        original_source = assets[0].read_bytes()
        require(digest(original_source) == asset, "Original blob has invalid content identity")
        source_path = f"sources/{label}{assets[0].suffix}"
        destination = self.project / source_path
        destination.parent.mkdir(exist_ok=True)
        destination.write_bytes(original_source)
        # Imported animation baselines are substantial. Each character scene has
        # its own bounded recipe and publication; this is deliberately not one
        # atomic transaction across every character in the project.
        groups = [[binding] for binding in bindings] if importer["kind"] == "character" else [bindings]
        recipe_paths = [f"asset-sources/{label}-{index + 1:02d}.asset.json" for index in range(len(groups))]
        self.report["publication_scope"] = {"recipe_count": len(groups), "all_recipes_atomic": len(groups) == 1,
                                            "description": "Each recipe is reviewed and committed independently against its own fresh complete read set"}
        self.report["adoption_receipts"] = {}
        for index, (recipe_path, group) in enumerate(zip(recipe_paths, groups)):
            observation = self.readonly("inspect", source_path=source_path)
            track = {"id": str(uuid.uuid4()), "label": f"Reimport proof: {label} {index + 1}", "source_path": source_path,
                     "asset_id": asset, "importer": importer, "bindings": group}
            adoption = {"path": recipe_path, "expected_revision": None, "source_hash": observation["source"]["hash"], "track": track}
            prepared = self.prepare(adoption)
            self.report["adoption_receipts"][recipe_path] = self.apply_twice(adoption, prepared, f"adopt-source-{index + 1}")
        require(scenes_from_graph(self.project, graph) == original_scenes, "Adoption changed authored game content")
        self.record("Adoption and exact retry preserve every authored scene; preparation writes no content or blob")

        changed_source, mutation = mutate(original_source)
        new_asset = digest(changed_source)
        require(new_asset != asset, "Source mutation must change content identity")
        destination.write_bytes(changed_source)
        self.report["mutation"] = mutation
        self.report["old_asset_id"], self.report["new_asset_id"] = asset, new_asset
        recipe_path = recipe_paths[0]
        observation = self.readonly("inspect", path=recipe_path)
        request = {"path": recipe_path, "expected_revision": observation["read_set"][recipe_path]["revision"],
                   "source_hash": observation["source"]["hash"]}
        require(request["source_hash"] == new_asset, "Source inspection did not see changed bytes")
        self.readonly("prepare", request={**request, "source_hash": asset}, failure="asset_source_conflict")
        prepared = self.prepare(request)
        self.record("Changed source is fully prepared without writes; the stale source digest is rejected")

        # Introduce a valid independent scene through the public transaction API.
        # It was absent from preparation and remains deliberately outside bindings.
        witness_path = "scenes/reimport-unbound.scene.json"
        require(witness_path not in observation["read_set"], "Witness path must be absent")
        witness = copy.deepcopy(original_scenes["scenes/main.scene.json"])
        witness["id"] = str(uuid.uuid4())
        witness["label"] = "Unbound reimport dependency witness"
        require(not any("engine.world@1" in entity["components"] for entity in witness["entities"].values()),
                "Witness must be a standalone source scene")
        reads = copy.deepcopy(observation["read_set"])
        reads[witness_path] = {"document_id": witness["id"], "revision": None}
        self.report["witness_receipt"] = self.request("transact", {"operation": "apply_content", "request_id": "create-new-dependent",
            "validation_catalog": prepared["validation_catalog"], "read_set": reads,
            "writes": {witness_path: witness}, "world_roots": observation["world_roots"]})
        self.readonly("apply", request_id="reject-stale-inventory", request=request,
                      preparation_hash=prepared["preparation_hash"], failure="asset_preparation_conflict")
        observation = self.readonly("inspect", path=recipe_path)
        require(any(item["path"] == witness_path and item["asset_id"] == asset for item in observation["dependencies"]),
                "New unbound consumer was omitted from complete dependency discovery")
        before = scenes_from_graph(self.project, observation)
        expected = copy.deepcopy(before)
        changed_references = []
        for dependency in observation["dependencies"]:
            if dependency["asset_id"] != asset or dependency["document_kind"] != "scene":
                continue
            chosen = any(
                binding["scene"] == dependency["path"] and (
                    (binding["kind"] == "reference" and all(binding[key] == dependency[key] for key in ("entity_id", "component", "field")))
                    or (binding["kind"] == "character" and under_root(before[dependency["path"]], dependency["entity_id"], binding["root_id"])))
                for binding in bindings)
            if chosen:
                component = expected[dependency["path"]]["entities"][dependency["entity_id"]]["components"][dependency["component"]]
                pointer_set(component, dependency["field"], new_asset)
                changed_references.append(dependency)
        require(changed_references, "Fixture must replace at least one bound typed reference")
        self.report["reimport_receipts"] = {}
        for index, recipe_path in enumerate(recipe_paths):
            # The first old plan was explicitly rejected after witness creation.
            # Every iteration is a new intentional plan, never a stale apply with
            # substituted guards; prior per-scene commits are now in its read set.
            current = self.readonly("inspect", path=recipe_path)
            request = {"path": recipe_path, "expected_revision": current["read_set"][recipe_path]["revision"],
                       "source_hash": current["source"]["hash"]}
            require(request["source_hash"] == new_asset, "Source changed between independent recipe plans")
            prepared = self.prepare(request)
            receipt = self.apply_twice(request, prepared, f"publish-reviewed-reimport-{index + 1}")
            self.report["reimport_receipts"][recipe_path] = receipt
            build = self.refresh_after_reimport(build, receipt, request, prepared)
            after_graph = self.readonly("inspect", path=recipe_path)
            require(after_graph["recipe"]["asset_id"] == new_asset, "Recipe did not advance to reviewed source")
        after = scenes_from_graph(self.project, after_graph)
        require(after == expected, "Reimport changed content beyond explicitly bound immutable asset references")
        require(after[witness_path] == witness, "Unbound new consumer changed")
        require(assets[0].read_bytes() == original_source, "Reimport overwrote an immutable original asset")
        require(snapshot_files(self.source) == self.original_files, "Harness altered the original example game")
        self.report["changed_references"] = changed_references
        self.report["scene_semantic_hashes"] = {path: digest(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()) for path, value in after.items()}
        self.record("New consumers invalidate the old preparation; reviewed reimport and exact retry update only bound references")
        self.record("Entire-scene comparison preserves custom clips, root transforms/parents, animation controllers, cells, tags and collision; unbound scene keeps original asset")

        if self.args.game == "tactics-game":
            custom_changes = [item for item in changed_references
                              if item["component"] == "tactics.campaign@1" and item["field"] == "/texture"]
            require(len(custom_changes) == 1 and len(recipe_paths) == 1,
                    "The campaign texture and built-in atlas references must share one recipe transaction")
            receipt = self.report["reimport_receipts"][recipe_paths[0]]
            require(any(document["path"] == custom_changes[0]["path"] and document["write"]
                        for document in receipt["documents"]), "Reimport receipt omitted the campaign scene write")
            self.report["tracked_game_configuration"] = {
                "recipe_path": recipe_paths[0], "transaction_id": receipt["transaction_id"],
                "references": custom_changes, "separate_repair_operation": False}
            self.record("Declared campaign texture and built-in atlas references change in the same guarded recipe transaction; no separate game configuration repair")

        status = self.call("build-status", "--project", self.project)
        require(status["status"] == "ready" and status["stale"] is False and status["build_id"] == build["build_id"],
                "Selected build must match the reviewed inputs before campaign verification")
        scenario = json.loads((self.project / "tests/campaign.scenario.json").read_text())
        native = self.request("scenario", scenario)
        require(native["passed"] is True, "Public native campaign assertions failed")
        if self.args.game == "tactics-game":
            presentation = native["snapshot"]["entities"]
            authored_ids = set(original_scenes[scenario["path"]]["entities"])
            spawned = [{"entity_id": entity["id"], "texture": entity["sprite"]["texture"]}
                       for entity in presentation if "sprite" in entity and entity["id"] not in authored_ids]
            textures = {entity[component]["texture"] for entity in presentation
                        for component in ("sprite", "tilemap") if component in entity}
            require(any(item["texture"] == new_asset for item in spawned),
                    "Runtime-spawned sprites must consume the reimported campaign texture")
            require(asset not in textures, "Runtime presentation retained the old campaign atlas")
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
        self.record("Public native campaign passes; Wasm reaches the exact complete native endpoint and restores through 12 idle ticks")
        if self.args.export:
            self.report["export"] = self.call("export", "--project", self.project, "--scene", scenario["path"],
                                               "--web", ROOT / "web", "--output", self.output / "release-export")
            require(new_asset in self.report["export"]["manifest"]["assets"],
                    "Export must package the changed source asset used by the campaign")
            require(set(self.report.get("runtime_presentation_textures", []))
                    <= set(self.report["export"]["manifest"]["assets"]),
                    "Export omitted a texture used by the campaign endpoint presentation")
            self.record("Fresh release export includes the changed asset; player execution remains a separate acceptance step")
        require(snapshot_files(self.source) == self.original_files, "Original game changed during proof")
        self.report["passed"] = True


def main():
    if not __debug__:
        raise SystemExit("Run this acceptance harness without Python -O or -OO")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", choices=["action-game", "tactics-game"], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--continue-build", action="store_true",
                        help="Resume only an owned untouched clone whose initial build failed; archive its report and append raw logs")
    parser.add_argument("--export", action="store_true", help="Additionally build/package a fresh release; no player launch")
    parser.add_argument("--timeout", type=int, default=1800, help="Maximum seconds for each build/scenario subprocess")
    parser.add_argument("--keep-build-cache", action="store_true")
    harness = Harness(parser.parse_args())
    require_build_space(harness.output)
    # Complete ownership/continuation checks before enabling destructive teardown.
    harness.clone()
    try:
        harness.run()
    except BaseException as error:
        harness.report["error"] = f"{type(error).__name__}: {str(error)[:6000]}"
        raise
    finally:
        harness.report['storage_cleanup'] = finish_proof(harness.project, keep_cache=harness.args.keep_build_cache)
        harness.write_report()
    print(json.dumps({"passed": harness.report["passed"], "game": harness.args.game,
                      "report": str(harness.output / "report.json"),
                      "checks": len(harness.report["checks"]), "seconds": harness.report["seconds"],
                      "export": harness.report.get("export", {}).get("output")}), flush=True)


if __name__ == "__main__":
    main()
