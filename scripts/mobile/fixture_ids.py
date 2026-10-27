"""The app ids a device script may install, clear or uninstall (SPK-1; Python 3.9, standard library only).

`fixture-ids.json` (committed) lists the dedicated fixture ids. When Apple refuses to register one on
the developer's Personal Team (U-03), the git-ignored `fixture-ids.local.json` has the same shape plus
`"replaces": {"com.engine.mobilefixture": "<prefix>.mobilefixture"}`; scripts then use the replacement
and accept exactly the replacement ids. Every device script (SPK-1, SPK-2, SPK-3) goes through this
module and refuses any other id.
"""
import json
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
BASE = HERE / 'fixture-ids.json'
LOCAL = HERE / 'fixture-ids.local.json'
FORMAT = 'engine.fixture-ids@1'
_ID = re.compile(r'[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+', re.ASCII)


def _read(path):
    value = json.loads(Path(path).read_text())
    unknown = set(value) - {'format', 'allowed', 'replaces'}
    if value.get('format') != FORMAT or unknown or not isinstance(value.get('allowed'), list):
        raise ValueError(f'{path}: expected {FORMAT} with "allowed" (and, in the local file, "replaces"); unknown keys: {sorted(unknown)}')
    if not all(isinstance(i, str) and _ID.fullmatch(i) for i in value['allowed']):
        raise ValueError(f'{path}: "allowed" must hold lowercase Java-package style app ids')
    return value


def _tables(base=None, local=None):
    """(logical ids, replacements) from the committed file plus the optional local one."""
    base_file = _read(BASE if base is None else base)
    if 'replaces' in base_file:
        raise ValueError(f'{BASE}: "replaces" belongs only in fixture-ids.local.json')
    logical = set(base_file['allowed'])
    replaces = {}
    local = LOCAL if local is None else Path(local)
    if local.exists():
        extra = _read(local)
        logical |= set(extra['allowed'])
        replaces = extra.get('replaces', {})
        if (not isinstance(replaces, dict) or not set(replaces) <= logical
                or not all(isinstance(v, str) and _ID.fullmatch(v) for v in replaces.values())
                or len(set(replaces.values())) != len(replaces)
                or set(replaces.values()) & (logical - set(replaces))):
            raise ValueError(f'{local}: "replaces" must map allowed ids to distinct valid ids that no other allowed id uses')
    return logical, replaces


def allowed_ids(base=None, local=None):
    """The ids a script may touch on a device: each allowed id, or its replacement when one is set."""
    logical, replaces = _tables(base, local)
    return {replaces.get(i, i) for i in logical}


def resolve(app_id, base=None, local=None):
    """The id to install for a requested fixture id (the id itself, or its replacement)."""
    logical, replaces = _tables(base, local)
    if app_id in logical:
        return replaces.get(app_id, app_id)
    if app_id in set(replaces.values()):
        return app_id
    raise ValueError(f'{app_id} is not an allowed fixture app id (allowed: {sorted(allowed_ids(base, local))})')
