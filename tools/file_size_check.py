"""Count physical lines, reporting embedded test content separately on large files."""

from rust_scan import production, test_only_paths

WARN = 800
LIMIT = 1500
# Reviewed exceptions only. Lower the ceiling on shrinkage, never raise it.
CEILINGS = {}


def check(root, sources, ceilings=CEILINGS):
    test_files = test_only_paths(sources)
    for path in sorted(ceilings.keys() - sources.keys()):
        yield f'{path}:1: remove obsolete file-size exception'
    for path, text in sources.items():
        count = text.count('\n') + int(bool(text) and not text.endswith('\n'))
        maximum = ceilings.get(path, LIMIT)
        if count > maximum:
            yield f'{path}:{maximum + 1}: {count} lines exceed {maximum}; split the module'
        elif path in ceilings:
            if count < maximum:
                change = 'remove exception' if count <= LIMIT else f'lower ceiling to {count}'
                yield f'{path}:1: {change} in tools/file_size_check.py'
        elif count > WARN:
            live = 0 if path in test_files else sum(bool(s.strip()) for s in production(text).splitlines())
            yield f'warning: {path}:1: {count} lines (~{live} nonblank production lines); consider splitting'
