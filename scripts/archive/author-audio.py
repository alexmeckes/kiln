#!/usr/bin/env python3
"""Publish original audio assets and mixer sources through guarded operations.

Requires a current compiled project. Scene observations are pinned before candidate
construction. A retained request must be retried unchanged after an uncertain reply.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import uuid

from audio_assets import assets

SDK = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("workflow", SDK / "scripts/check-agent-workflow.py")
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)
PROJECTS = {
    "action-game": ("30000000-0000-4000-8000-000000000997", [
        "scenes/main.scene.json", "scenes/hub.scene.json", "scenes/relay-yard.scene.json",
        "scenes/navigation.scene.json"]),
    "tactics-game": ("20000000-0000-4000-8000-000000000997", ["scenes/main.scene.json"]),
    "engine-lab": ("89000000-0000-4000-8000-000000000997", ["scenes/sprites.scene.json"]),
}


def mixer(imported, spatial):
    def variant(name):
        return dict(asset=imported[name][0], duration_ticks=imported[name][1])

    cues = {}
    for name in ["step", "jump", "impact", "pickup", "ui", "victory", "hurt"]:
        cue = dict(variants=[variant("step_a"), variant("step_b")] if name == "step" else [variant(name)],
                   bus="ui" if name in ["ui", "victory"] else "sfx",
                   priority=50 if name in ["pickup", "victory"] else 10,
                   concurrency=4, cooldown_ticks=4 if name == "step" else 0,
                   gain=[.7, 1.] if name == "step" else [1., 1.])
        if spatial and name not in ["ui", "victory"]:
            cue["spatial"] = dict(min_distance=5., max_distance=45., rolloff="inverse")
        cues[name] = cue
    for name in ["bed", "bass", "rhythm"]:
        cues[name] = dict(variants=[variant(name)], bus="music", priority=100,
                         concurrency=1, looped=True, gain=[1., 1.])
    return dict(seed=1729, voice_limit=32,
        buses={"master": dict(gain=.65), "music": dict(parent="master", gain=.55),
               "sfx": dict(parent="master", gain=.85), "ui": dict(parent="master", gain=.7),
               "ambience": dict(parent="master", gain=.5)}, cues=cues,
        ducks=[dict(source_bus="sfx", target_bus="music", gain=.55, attack_ticks=3, release_ticks=18)],
        music=dict(layers={name: dict(cue=name) for name in ["bed", "bass", "rhythm"]},
            states={"exploration": dict(bed=1., bass=.3, rhythm=0.),
                    "combat": dict(bed=.7, bass=1., rhythm=1.),
                    "victory": dict(bed=1., bass=.5, rhythm=.65),
                    "quiet": dict(bed=.3, bass=0., rhythm=0.)},
            initial_state="exploration", autoplay=True))


def author(name, generated):
    project = SDK / "examples" / name
    mixer_id, paths = PROJECTS[name]
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", project, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                       "clientInfo": {"name": "audio-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            imported = {}
            for asset_name, (wav, ticks) in generated.items():
                path = project / "content" / "audio" / f"{asset_name}.wav"
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(wav)
                receipt = client.tool("engine_asset_import", {"path": str(path.relative_to(project))})
                imported[asset_name] = (receipt["asset_id"], ticks)
            schema = client.tool("engine_schema")
            read_set, writes = {}, {}
            for path in paths:
                observed = client.tool("engine_inspect", {"path": path})
                raw = (project / path).read_bytes()
                if hashlib.sha256(raw).hexdigest() != observed["document_revision"]:
                    raise RuntimeError("Scene changed after inspection")
                scene = json.loads(raw)
                scene["entities"][mixer_id] = dict(label="Audio director · cues and adaptive music", parent=None,
                    components={"engine.audio_mixer@1": mixer(imported, name == "action-game")})
                read_set[path] = dict(document_id=observed["document_id"], revision=observed["document_revision"])
                writes[path] = scene
            request = dict(operation="apply", request_id=str(uuid.uuid4()),
                validation_catalog=schema["validation_catalog"], read_set=read_set, writes=writes, world_roots=[])
            pending = project / ".engine" / f"audio-{request['request_id']}.json"
            pending.write_text(json.dumps(request, indent=2) + "\n")
            receipt = client.tool("engine_transact", {"request": request})
            return dict(project=name, assets=imported, receipt=receipt)
        finally:
            client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=[*PROJECTS, "all"], default="all")
    options = parser.parse_args()
    names = PROJECTS if options.project == "all" else [options.project]
    generated = assets()
    print(json.dumps([author(name, generated) for name in names], indent=2))
