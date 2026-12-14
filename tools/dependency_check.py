"""Direct dependencies only. Generated or macro-only uses warrant review, not failure."""

import re
from collections import defaultdict
from pathlib import Path

from rust_scan import matching, scan

IDENTIFIER = re.compile(r'\b[a-zA-Z_]\w*\b')
SERDE = re.compile(r'#\s*\[\s*serde\s*\(')
SERDE_PATH = re.compile(r'\b(?:serialize_with|deserialize_with|with|crate|remote|from|try_from|into)'
                        r'\s*=\s*"(?:\s*::)?([a-zA-Z_]\w*)(?=::|")')


def check(root, packages, sources):
    identifiers = defaultdict(set)
    for path, text in sources.items():
        used = identifiers[path.split('/')[1]]
        clean, code = scan(text)
        used.update(IDENTIFIER.findall(code))
        # Serde expands these string-valued paths into real Rust references.
        for attr in SERDE.finditer(code):
            used.update(SERDE_PATH.findall(clean, attr.end(), matching(code, attr.end() - 1)))
    versions = defaultdict(set)
    for package in packages:
        path = Path(package['manifest_path']).relative_to(root)
        aliases = defaultdict(set)
        for dep in package['dependencies']:
            name = dep['name']
            aliases[name].add(dep.get('rename') or name)
            versions[name].add((dep.get('source'), dep.get('path'), dep['req']))
        for name, keys in aliases.items():
            if len(keys) > 1:
                yield f'{path}:1: {name} declared under multiple aliases: {sorted(keys)}'
            for key in sorted(keys):
                if key.replace('-', '_') not in identifiers[path.parent.name]:
                    yield f'warning: {path}:1: no Rust reference to {key}; check for generated uses before removing'
    for name, specs in versions.items():
        if len(specs) > 1:
            yield f'Cargo.toml:1: unify sources and requirements for direct dependency {name}'
