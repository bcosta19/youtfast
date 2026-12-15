"""Small lexical helpers, not a Rust parser. Keep offsets stable for diagnostics."""

import re
from functools import lru_cache
from pathlib import PurePosixPath

TOKEN = re.compile(r'''//[^\n]*|/\*|(?:br|cr|r)(?P<hash>\#*)"|"|'(?:\\(?:u\{[\da-fA-F_]+\}|x\w\w|.)|[^'\\\n])' ''', re.X)
BLOCK = re.compile(r'/\*|\*/')
STRING_END = re.compile(r'\\.|"', re.S)
TEST = re.compile(
    r'#\s*\[\s*(?:cfg\s*\(\s*(?:test|all\s*\([^)]*\btest\b[^)]*\))\s*\)'
    r'|(?:tokio::)?test(?:\([^\]]*\))?)\s*\]'
)
FILE_TEST = re.compile(r'#!\s*\[\s*cfg\s*\(\s*(?:test|all\s*\([^)]*\btest\b[^)]*\))\s*\)\s*\]')


def line(text, offset):
    return text.count('\n', 0, offset) + 1


def blank(text):
    return re.sub(r'[^\n]+', lambda m: ' ' * len(m[0]), text)


@lru_cache(maxsize=512)
def scan(text):
    comments, code = [], []
    start = 0
    while match := TOKEN.search(text, start):
        prefix = text[start:match.start()]
        comments.append(prefix)
        code.append(prefix)
        end = match.end()
        if match[0] == '/*':
            depth = 1
            for delim in BLOCK.finditer(text, end):
                depth += 1 if delim[0] == '/*' else -1
                if not depth:
                    end = delim.end()
                    break
            else:
                end = len(text)
        elif match['hash'] is not None:
            close = '"' + match['hash']
            pos = text.find(close, end)
            end = len(text) if pos < 0 else pos + len(close)
        elif match[0] == '"':
            end = next((m.end() for m in STRING_END.finditer(text, end) if m[0] == '"'), len(text))
        token = text[match.start():end]
        hidden = blank(token)
        comments.append(hidden if token.startswith('/') else token)
        code.append(hidden)
        start = end
    comments.append(text[start:])
    code.append(text[start:])
    return ''.join(comments), ''.join(code)


def mask(text):
    return scan(text)[1]


BRACKETS = {opening: re.compile(re.escape(opening) + '|' + re.escape(close))
            for opening, close in zip('({[', ')}]')}


def matching(code, opening):
    """Return the offset after a balanced group in masked Rust."""
    depth = 0
    for brace in BRACKETS[code[opening]].finditer(code, opening):
        depth += 1 if brace[0] == code[opening] else -1
        if not depth:
            return brace.end()
    return len(code)


def item_boundary(code, start):
    """Return the offset of the first `;` or `{` outside `()` / `[]` at or after `start`, or -1."""
    depth = 0
    for index in range(start, len(code)):
        char = code[index]
        if char in '([':
            depth += 1
        elif char in ')]':
            depth = max(0, depth - 1)
        elif not depth and char in ';{':
            return index
    return -1


def arguments(code, opening):
    """Return `(start, end)` spans of top-level comma-separated items inside a group at `opening`."""
    end = matching(code, opening)
    spans, depth, start = [], 0, opening + 1
    for index in range(opening + 1, max(opening + 1, end - 1)):
        char = code[index]
        if char in '([{':
            depth += 1
        elif char in ')]}':
            depth -= 1
        elif char == ',' and not depth:
            spans.append((start, index))
            start = index + 1
    if end > opening + 1:
        spans.append((start, end - 1))
    return spans


def _at_top_level(code, offset):
    depth = 0
    for char in code[:offset]:
        if char == '{':
            depth += 1
        elif char == '}':
            depth = max(0, depth - 1)
    return depth == 0


@lru_cache(maxsize=512)
def production(text):
    clean, code = scan(text)
    for attr in FILE_TEST.finditer(code):
        if _at_top_level(code, attr.start()):
            return blank(clean)
    parts = []
    start = 0
    for attr in TEST.finditer(code):
        if attr.start() < start:
            continue
        pos = item_boundary(code, attr.end())
        if pos < 0:
            break
        end = pos + 1 if code[pos] == ';' else matching(code, pos)
        parts.extend((clean[start:attr.start()], blank(clean[attr.start():end])))
        start = end
    parts.append(clean[start:])
    return ''.join(parts)


MOD_DECL = re.compile(r'\bmod\s+(\w+)\s*;')


def test_only_paths(sources):
    """Paths of files that belong only to tests, benches, examples or `#[cfg(test)] mod` trees."""
    test_modules = set()
    for path, text in sources.items():
        if 'mod' not in text:
            continue
        code = mask(text)
        live = mask(production(text))
        for decl in MOD_DECL.finditer(code):
            if live[decl.start():decl.end()] != decl[0]:
                file = PurePosixPath(path)
                base = file.parent if file.name in {"lib.rs", "main.rs", "mod.rs"} else file.with_suffix("")
                test_modules.add(base / decl[1])
    skipped = set()
    for path in sources:
        file = PurePosixPath(path)
        if {"tests", "benches", "examples"}.intersection(file.parts[2:-1]):
            skipped.add(path)
        elif file.with_suffix("") in test_modules or test_modules.intersection(file.parents):
            skipped.add(path)
    return skipped


def production_files(sources):
    """Skip standalone test modules as well as inline test code."""
    skipped = test_only_paths(sources)
    for path, text in sources.items():
        if path in skipped:
            continue
        clean = production(text)
        yield path, text, clean, mask(clean)


def production_sources(sources):
    for path, text, _, code in production_files(sources):
        if path.startswith('crates/') and path.split('/')[2:3] == ['src']:
            yield path, text, code
