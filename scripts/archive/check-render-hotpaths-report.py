#!/usr/bin/env python3
"""Exercise report gates against retained real measurements and corrupted copies."""
import copy
import importlib.util
import json
import sys
from pathlib import Path

spec = importlib.util.spec_from_file_location('render_comparison', Path(__file__).with_name('compare-render-hotpaths.py'))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
before, after = [json.loads(Path(p).read_text()) for p in sys.argv[1:]]
module.compare(before, after)
mutations = [
    lambda r: r['cases'][0]['pixels'].__setitem__(0, 'wrong'),
    lambda r: r['cases'][0].__setitem__('checkpoint_sha256', 'wrong'),
    lambda r: r['cases'][0]['work'].__setitem__('copied_view_entities', 1),
    lambda r: r['cases'][0]['work'].__setitem__('material_binding_creations', 1),
    lambda r: r['cases'][0].__setitem__('render_targets_unchanged', False),
    lambda r: r['cases'][0]['samples'][0].__setitem__('submit_ms', float('nan')),
    lambda r: r['cases'].pop(),
]
for index, change in enumerate(mutations):
    candidate = copy.deepcopy(after)
    change(candidate)
    try:
        module.compare(before, candidate)
    except ValueError:
        continue
    raise AssertionError(f'Corrupted report {index} passed')
print(json.dumps({'passed': True, 'negative_controls': len(mutations)}))
