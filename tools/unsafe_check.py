"""The compiler denies unsafe_code; guard local lint overrides and the allocator exception."""

import re

from rust_scan import line, mask, matching

BENCH = 'crates/youtfast-ui/src/bench.rs'
UI = 'crates/youtfast-ui/src/lib.rs'
OVERRIDE = re.compile(r'\b(?:allow|expect|warn)\s*\([^)]*\bunsafe_code\b')
ALLOCATOR = re.compile(r'\bunsafe\s+impl\s+GlobalAlloc\s+for\s+Counting\s*\{')


def check(root, sources):
    for path, text in sources.items():
        if path.startswith('crates/youtfast-mpv/src/'):
            continue
        code = mask(text)
        for match in OVERRIDE.finditer(code):
            if path != BENCH:
                yield f'{path}:{line(text, match.start())}: do not weaken the workspace unsafe_code lint'
        if path == BENCH:
            if not re.search(r'#\s*\[\s*cfg\(test\)\s*\]\s*mod\s+bench\s*;', mask(sources.get(UI, ''))):
                yield f'{UI}:1: keep the counting allocator behind #[cfg(test)]'
            allocator = ALLOCATOR.search(code)
            if allocator:
                end = matching(code, allocator.end() - 1)
                code = code[:allocator.start()] + ' ' * (end - allocator.start()) + code[end:]
        for match in re.finditer(r'\bunsafe\b', code):
            yield f'{path}:{line(text, match.start())}: keep unsafe in youtfast-mpv or the test allocator'
