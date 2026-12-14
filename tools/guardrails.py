"""Run repository checks with one Cargo query and one source snapshot."""

import argparse
import os
import re
import subprocess
import sys

import allocation_check
import arch_check
import blocking_check
import boundaries_check
import cache_check
import dependency_check
import file_size_check
import http_check
import i18n_check
import manifest_check
import persistence_check
import privacy_check
import unsafe_check
import youtube_format_check

ROOT = arch_check.ROOT
SOURCE_CHECKS = (http_check, privacy_check, unsafe_check, youtube_format_check,
                 file_size_check, blocking_check, allocation_check, persistence_check,
                 cache_check, i18n_check)


def report(name, diagnostic):
    warning = diagnostic.startswith('warning: ')
    message = diagnostic.removeprefix('warning: ')
    level = 'warning' if warning else 'error'
    location = re.fullmatch(r'([^:\n]+):(\d+): (.*)', message)
    if os.getenv('GITHUB_ACTIONS') and location:
        path, number, reason = location.groups()
        path = path.replace('%', '%25').replace(',', '%2C')
        print(f"::{level} file={path},line={number}::{name}: {reason.replace('%', '%25')}")
    else:
        print(f'{level}: {name}: {message}', file=sys.stderr)
    return not warning


def checks(root, resolved):
    metadata = arch_check.metadata_for(root, resolved)
    packages = arch_check.workspace(metadata)
    layers = arch_check.layers((root / 'docs/ARCHITECTURE.md').read_text(encoding='utf-8'))
    errors = arch_check.violations(layers, packages)
    yield 'architecture', errors
    if resolved:
        if not errors:
            yield 'resolved paths', arch_check.resolved_violations(layers, metadata)
        return
    yield 'manifest', manifest_check.check(root, packages)
    sources = {path.relative_to(root).as_posix(): path.read_text(encoding='utf-8')
               for path in sorted((root / 'crates').rglob('*.rs'))}
    yield 'dependencies', dependency_check.check(root, packages, sources)
    yield 'boundaries', boundaries_check.check(root, packages, sources)
    for module in SOURCE_CHECKS:
        yield module.__name__.removesuffix('_check'), module.check(root, sources)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resolved-only', action='store_true',
                        help='only check layers and all-feature resolved paths (may download dependencies)')
    args = parser.parse_args()
    failed = []
    total = warnings = 0
    try:
        for name, diagnostics in checks(ROOT, args.resolved_only):
            total += 1
            errors = 0
            for diagnostic in diagnostics:
                if report(name, diagnostic):
                    errors += 1
                else:
                    warnings += 1
            if errors:
                failed.append(name)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f'guardrails: cannot read check inputs: {error}', file=sys.stderr)
        return 1
    print(f'guardrails: {total - len(failed)}/{total} passed, {warnings} warnings')
    if failed:
        print('failed: ' + ', '.join(failed), file=sys.stderr)
    return int(bool(failed))


if __name__ == '__main__':
    sys.exit(main())
