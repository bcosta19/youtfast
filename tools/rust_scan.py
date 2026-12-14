"""Small lexical helpers, not a Rust parser. Keep offsets stable for diagnostics."""

import re
from functools import lru_cache
from pathlib import PurePosixPath

TOKEN = re.compile(r'''//[^\n]*|/\*|(?:br|cr|r)(?P<hash>\#*)"|"|'(?:\\(?:u\{[\da-fA-F_]+\}|x\w\w|.)|[^'\\\n])' ''', re.X)
BLOCK = re.compile(r'/\*|\*/')
STRING_END = re.compile(r'\\.|"', re.S)
TEST = re.compile(r'#\s*\[\s*(?:cfg\s*\(\s*test\s*\)|(?:tokio::)?test(?:\([^\]]*\))?)\s*\]')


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
BOUNDARY = re.compile(r'[;{]')


def matching(code, opening):
    """Return the offset after a balanced group in masked Rust."""
    depth = 0
    for brace in BRACKETS[code[opening]].finditer(code, opening):
        depth += 1 if brace[0] == code[opening] else -1
        if not depth:
            return brace.end()
    return len(code)


@lru_cache(maxsize=512)
def production(text):
    clean, code = scan(text)
    parts = []
    start = 0
    for attr in TEST.finditer(code):
        if attr.start() < start:
            continue
        boundary = BOUNDARY.search(code, attr.end())
        if not boundary:
            break
        pos = boundary.start()
        end = pos + 1 if code[pos] == ';' else matching(code, pos)
        parts.extend((clean[start:attr.start()], blank(clean[attr.start():end])))
        start = end
    parts.append(clean[start:])
    return ''.join(parts)


TEST_MODULE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(\w+)\s*;")


def production_files(sources):
    """Skip standalone test modules as well as inline test code."""
    test_modules = set()
    for path, text in sources.items():
        for name in TEST_MODULE.findall(mask(text)):
            file = PurePosixPath(path)
            base = file.parent if file.name in {"lib.rs", "main.rs", "mod.rs"} else file.with_suffix("")
            test_modules.add(base / name)
    for path, text in sources.items():
        file = PurePosixPath(path)
        if {"tests", "benches", "examples"}.intersection(file.parts[2:-1]):
            continue
        if file.with_suffix("") in test_modules or test_modules.intersection(file.parents):
            continue
        clean = production(text)
        yield path, text, clean, mask(clean)


def production_sources(sources):
    for path, text, _, code in production_files(sources):
        if path.startswith('crates/') and path.split('/')[2:3] == ['src']:
            yield path, text, code
