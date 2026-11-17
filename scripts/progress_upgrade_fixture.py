#!/usr/bin/env python3
"""The release A/B fixture shared by the progress upgrade checks (MH-07).

`copy_project` copies `examples/<game>` into a scratch project that builds against this engine
checkout; `progress_sources` returns the game's progress source with its schema-1 fixture
(`scripts/fixtures/progress/<fixture>-v1.rs`) and its current schema-2 text.
`check-progress-upgrade.py` and `check-mobile-upgrade.py` use both unchanged.
"""
import json
from pathlib import Path
import re
import shutil

ROOT = Path(__file__).resolve().parent.parent
GAMES = ("action-game", "tactics-game")
# The schema-1 fixture of each game's progress contract.
FIXTURES = {"action-game": "signal", "tactics-game": "tactics"}


def copy_project(game, project, reuse=False):
    """Copy `examples/<game>` into `project`, pointing its engine and crate paths at this checkout."""
    source = ROOT / "examples" / game
    shutil.copytree(
        source,
        project,
        dirs_exist_ok=reuse,
        ignore=shutil.ignore_patterns(
            ".engine", "target", "exports", "test-results", ".DS_Store"
        ),
    )
    manifest = project / "engine.toml"
    manifest.write_text(re.sub(r'engine_path = "[^"]+"', 'engine_path = ' + json.dumps(str(ROOT)), manifest.read_text()))
    for cargo in project.rglob("Cargo.toml"):
        text = cargo.read_text()
        text = re.sub(r'path = "../../../crates/([^"]+)"', lambda match: 'path = ' + json.dumps(str(ROOT / "crates" / match[1])), text)
        cargo.write_text(text)


def progress_sources(game, project):
    """(path, schema-1 text, schema-2 text) of the copied game's `game/src/progress.rs`."""
    progress_source = project / "game/src/progress.rs"
    version_two = progress_source.read_text()
    version_one = version_two.split("pub fn register(builder:")[0] + (ROOT / f"scripts/fixtures/progress/{FIXTURES[game]}-v1.rs").read_text()
    return progress_source, version_one, version_two
