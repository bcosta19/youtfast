"""Privacy guardrails for log lines in the workspace's production Rust.

AGENTS.md and docs/ARCHITECTURE.md keep the session (cookies, SAPISID,
authorization), pairing secrets, request URLs and raw dependency errors out
of logs: external errors become fixed `youtfast_core::privacy` messages and
every record also passes `diagnostics::redact_log`. The redactor is the last
line, not the policy, so this check flags log statements that hand it such
values in the first place, `dbg!` left in production, and `#[derive(Debug)]`
types whose fields hold credentials. Production code only: comments,
`#[cfg(test)]` items, `#[test]` functions, test-only module files, build
scripts and the tests/, benches/ and examples/ directories are ignored.
"""

import re

from rust_scan import line, production_files

LOG = re.compile(
    r"(?<![\w:])(?:(?:log|tracing|std)\s*::\s*)?"
    r"(trace|debug|info|warn|error|eprintln|println|eprint|print|panic|dbg)\s*!\s*\("
)
# Words that make a field a credential. Tokens are left out: the model's
# `*_token` fields are YouTube's pagination cursors.
CREDENTIAL = {"cookie", "cookies", "sapisid", "password", "passwd", "secret", "secrets",
              "credential", "credentials", "authorization", "bearer", "psk"}
# Words that make a logged value secret or identifying (Lounge and pairing
# tokens, request URLs, headers, InnerTube's visitor id).
LOGGED = CREDENTIAL | {"token", "tokens", "url", "urls", "uri", "href", "headers", "visitor"}
# Pagination tokens are YouTube's cursors, not credentials.
HARMLESS_SEGMENTS = {"continuation"}
# Methods that reduce a sensitive value to something safe to log.
REDUCED = re.compile(r"\s*\.\s*(len|is_some|is_none|is_empty|count|host_str|scheme)\s*\(")
SANITIZER = re.compile(r"\b(\w*redact\w*|safe_error)\s*\(")
IDENT = re.compile(r"(?<![\w'])[a-z_][a-z0-9_]*\b")
ERROR_NAME = re.compile(r"^(?:e|err|error|errors|cause|source|\w+_err|\w+_error|err_\w+|error_\w+)$")
ERROR_CHAIN = re.compile(r"\.\s*(source|chain|sources)\s*\(|\bError\s*::\s*source\b")
PLACEHOLDER = re.compile(r"\{([^{}:]*)(?::([^{}]*))?\}")
DERIVE = re.compile(r"#\s*\[\s*derive\s*\(([^\]]*)\)\s*\]")
TYPE_BODY = re.compile(r"\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?(struct|enum)\s+(\w+)[^;{(]*\{")
FIELD = re.compile(r"(?:^|[{,])\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:(?!:)")


def check(root, sources):
    for path, text, clean, code in production_files(sources):
        if path.endswith("/build.rs"):
            continue
        yield from _logs(path, text, clean, code)
        yield from _debug_types(path, text, code)


def _sensitive(name, words):
    segments = set(name.strip("_").split("_"))
    return not segments & HARMLESS_SEGMENTS and bool(segments & words)


def _close(code, opening):
    depth = 0
    for index in range(opening, len(code)):
        if code[index] in "([{":
            depth += 1
        elif code[index] in ")]}":
            depth -= 1
            if not depth:
                return index
    return len(code)


def _arguments(clean, code, start, end):
    """Splits code[start:end] at top-level commas into (start, end) spans."""
    spans, depth, begin = [], 0, start
    for index in range(start, end):
        char = code[index]
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        elif char == "," and not depth:
            spans.append((begin, index))
            begin = index + 1
    if clean[begin:end].strip():
        spans.append((begin, end))
    return spans


def _logs(path, text, clean, code):
    for match in LOG.finditer(code):
        macro = match[1]
        where = f"{path}:{line(text, match.start())}"
        if macro == "dbg":
            yield f"{where}: dbg! prints raw values to stderr; remove it or log a fixed message"
            continue
        close = _close(code, match.end() - 1)
        arguments = _arguments(clean, code, match.end(), close)
        reported = set()
        for start, end in arguments:
            for problem in _values(code, start, end):
                if problem not in reported:
                    reported.add(problem)
                    yield f"{where}: {macro}! logs {problem}"
        for problem in _formats(clean, code, arguments):
            if problem not in reported:
                reported.add(problem)
                yield f"{where}: {macro}! logs {problem}"


def _values(code, start, end):
    """Problems with the code of one argument (identifiers, error chains)."""
    expression = code[start:end]
    named = re.match(r"\s*[a-z_]\w*\s*=(?![=>])", expression)
    offset = start + (named.end() if named else 0)
    safe = [(m.start(), _close(code, m.end() - 1)) for m in SANITIZER.finditer(code, offset, end)]
    for ident in IDENT.finditer(code, offset, end):
        if any(low <= ident.start() <= high for low, high in safe):
            continue
        if _sensitive(ident[0], LOGGED) and not REDUCED.match(code, ident.end()):
            yield (f"`{ident[0]}`, which can carry the session, a secret or a URL; "
                   "log a fixed message or a non-identifying summary")
    if chain := ERROR_CHAIN.search(code, offset, end):
        yield (f"a raw error chain (`{chain[0].strip('.( ')}`); map external errors to a fixed "
               "youtfast_core::privacy message before logging")


def _formats(clean, code, arguments):
    """Problems with the format string's inline captures and `{:?}` / `{:#}` specs."""
    literal = next(((start, end) for start, end in arguments
                    if clean[start:end].lstrip().startswith(('"', 'r"', "r#"))), None)
    if literal is None:
        return
    values = [span for span in arguments if span[0] > literal[0]]
    names = {}
    for start, end in values:
        if named := re.match(r"\s*([a-z_]\w*)\s*=(?![=>])", code[start:end]):
            names[named[1]] = code[start + named.end():end].strip()
    template = clean[literal[0]:literal[1]].replace("{{", "  ").replace("}}", "  ")
    position = 0
    for placeholder in PLACEHOLDER.finditer(template):
        key, spec = placeholder[1].strip(), placeholder[2] or ""
        if not key:
            expression = code[values[position][0]:values[position][1]].strip() if position < len(values) else ""
            position += 1
        elif key.isdigit():
            index = int(key)
            expression = code[values[index][0]:values[index][1]].strip() if index < len(values) else ""
        elif key in names:
            expression = names[key]
        else:
            expression = key
            if _sensitive(key, LOGGED):
                yield (f"`{key}`, which can carry the session, a secret or a URL; "
                       "log a fixed message or a non-identifying summary")
        head = re.match(r"&*\s*([a-z_]\w*)\s*$", expression)
        if ("?" in spec or "#" in spec) and head and ERROR_NAME.match(head[1]):
            yield (f"`{head[1]}` with `{{:{spec}}}`, a raw external error's debug text (URLs, "
                   "causes, platform data); log its Display after mapping to a fixed "
                   "youtfast_core::privacy message")


def _debug_types(path, text, code):
    for derive in DERIVE.finditer(code):
        if not re.search(r"\bDebug\b", derive[1]):
            continue
        item = TYPE_BODY.match(code, derive.end())
        if not item:
            continue
        opening = item.end() - 1
        body = code[opening:_close(code, opening) + 1]
        for field in FIELD.finditer(body):
            if _sensitive(field[1], CREDENTIAL):
                yield (f"{path}:{line(text, opening + field.start(1))}: `{item[2]}` derives Debug "
                       f"with credential field `{field[1]}`; implement Debug by hand and redact it")
