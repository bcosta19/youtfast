"""Check inheritance before Cargo's normalized package model hides overrides."""

import tomllib
from pathlib import Path


def inherited(value):
    return isinstance(value, dict) and value.get('workspace') is True


def dependencies(manifest):
    for table in (manifest, *manifest.get('target', {}).values()):
        for section in ('dependencies', 'dev-dependencies', 'build-dependencies'):
            yield from table.get(section, {}).items()


def check(root, packages):
    workspace = tomllib.loads((root / 'Cargo.toml').read_text(encoding='utf-8'))['workspace']
    lint = workspace.get('lints', {}).get('rust', {}).get('unsafe_code')
    if isinstance(lint, dict):
        lint = lint.get('level')
    if lint != 'deny':
        yield 'Cargo.toml:1: keep workspace.lints.rust.unsafe_code = "deny"'
    used = set()
    for package in packages:
        path = Path(package['manifest_path'])
        location = path.relative_to(root).as_posix()
        manifest = tomllib.loads(path.read_text(encoding='utf-8'))
        if not package['name'].startswith('youtfast'):
            yield f'{location}:1: crate names must start with youtfast for log redaction'
        if not inherited(manifest.get('lints')):
            yield f'{location}:1: inherit [lints] with workspace = true'
        for field in workspace['package']:
            if not inherited(manifest['package'].get(field)):
                yield f'{location}:1: inherit package.{field} from the workspace'
        for key, spec in dependencies(manifest):
            used.add(key)
            if not inherited(spec):
                yield f'{location}:1: declare {key} in workspace.dependencies and inherit it'
    for key in sorted(workspace['dependencies'].keys() - used):
        yield f'Cargo.toml:1: remove unused workspace dependency {key}'
