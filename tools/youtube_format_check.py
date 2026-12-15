"""Keeps docs/youtube-api-format.md and its `ytn_…` regression tests in step.

Each `### YT-n: <what changed> (<date>)` entry under "## Known changes" is
the record of one YouTube format change. The check holds that:

- entries are numbered 1, 2, 3… in document order, with no gap or reuse;
- each entry has the outline's fields (Symptom, Old format, New format, Fix,
  Test or Tests);
- the Tests field names at least one `ytn_…` test of its own number, and each
  named test exists as a `#[test]` function in the crates;
- a test lives in a file its Tests field names (`crates/….rs`) or, when the
  field names none, in the `tests/youtube_api/` or `src/innertube/` modules,
  as the file's introduction says;
- every `ytn_…` test in the crates is listed under its entry;
- every `crates/…` path an entry names exists, and a `YT-n` mentioned in Rust
  code has an entry.

Historical entries name the RustyPipe fork's files (`src/client/…`), which are
not in this repository: a path outside `crates/` is accepted only where the
field says it is the fork's.
"""

import re

from rust_scan import line, mask

DOC = "docs/youtube-api-format.md"
DEFAULT_HOMES = ("crates/youtfast-youtube/tests/youtube_api/",
                 "crates/youtfast-youtube/src/innertube/")
REQUIRED = ("Symptom", "Old format", "New format", "Fix")

HEADING = re.compile(r"^### (.*)$", re.M)
ENTRY = re.compile(r"YT-(\d+): \S.* \(\d{4}-\d{2}-\d{2}\)")
FIELD = re.compile(r"^- \*\*([^*]+?):\*\*", re.M)
TEST_NAME = re.compile(r"`(yt\d+_\w+)`")
NUMBERED = re.compile(r"yt(\d+)_")
CRATE_PATH = re.compile(r"(?<![\w/.-])crates/[\w./-]*[\w/]")
OTHER_PATH = re.compile(r"`(src/[\w./-]+)`")
FN = re.compile(r"\bfn\s+(yt(\d+)_\w*)")
TEST_ATTR = re.compile(r"#\s*\[\s*(?:\w+::)*test\b")
MENTION = re.compile(r"\bYT-(\d+)\b")
FENCE = re.compile(r"^```.*?^```[^\n]*$", re.M | re.S)


def _blank(match):
    return re.sub(r"[^\n]", " ", match[0])


def entries(doc):
    """Yields (offset, title, number or None, body, body offset) for each entry heading."""
    text = FENCE.sub(_blank, doc)
    start = text.find("\n## Known changes")
    if start < 0:
        return
    end = text.find("\n## ", start + 1)
    end = len(text) if end < 0 else end
    headings = list(HEADING.finditer(text, start, end))
    for index, heading in enumerate(headings):
        stop = headings[index + 1].start() if index + 1 < len(headings) else end
        match = ENTRY.fullmatch(heading[1].strip())
        number = int(match[1]) if match else None
        yield heading.start(), heading[1], number, text[heading.end():stop], heading.end()


def fields(body):
    """Maps each `- **Name:**` field to (offset in body, text up to the next field).

    A parenthesised qualifier is not part of the name: `Old format (refused)`.
    """
    found = list(FIELD.finditer(body))
    result = {}
    for index, field in enumerate(found):
        stop = found[index + 1].start() if index + 1 < len(found) else len(body)
        name = re.sub(r"\s*\(.*\)$", "", field[1])
        result.setdefault(name, (field.start(), body[field.end():stop]))
    return result


def tests(sources):
    """Maps each `ytn_…` function name to [(path, line, is_test)] across the crates."""
    found = {}
    for path, text in sources.items():
        code = mask(text)
        for match in FN.finditer(code):
            boundary = max(code.rfind(c, 0, match.start()) for c in ";{}")
            attributes = code[boundary + 1:match.start()]
            found.setdefault(match[1], []).append(
                (path, line(text, match.start()), bool(TEST_ATTR.search(attributes))))
    return found


def _home(path, homes):
    return any(path == home or (home.endswith("/") and path.startswith(home))
               for home in homes)


def check(root, sources):
    document = root / DOC
    if not document.is_file():
        yield f"{DOC}:1: missing; restore the record of YouTube format changes"
        return
    doc = document.read_text(encoding="utf-8")
    if "\n## Known changes" not in FENCE.sub(_blank, doc):
        yield f"{DOC}:1: missing '## Known changes' section; restore the record of YouTube format changes"
        return
    known = tests(sources)
    listed = {}
    expected = 1
    for offset, title, number, body, body_start in entries(doc):
        at = line(doc, offset)
        if number is None:
            yield (f"{DOC}:{at}: heading '{title}' does not follow "
                   "'YT-n: <what changed> (YYYY-MM-DD)'; use the outline of 'Adding an entry'")
            continue
        if number in listed:
            yield f"{DOC}:{at}: YT-{number} is used twice; numbers are never reused, take YT-{expected}"
        elif number != expected:
            yield f"{DOC}:{at}: YT-{number} follows YT-{expected - 1}; number entries in order (YT-{expected})"
        expected = max(expected, number + 1)
        entry_fields = fields(body)
        for name in REQUIRED:
            if name not in entry_fields:
                yield f"{DOC}:{at}: YT-{number} has no '**{name}:**' field; add it as in the outline"
        tests_field = entry_fields.get("Tests") or entry_fields.get("Test")
        names = TEST_NAME.findall(tests_field[1]) if tests_field else []
        listed.setdefault(number, set()).update(names)
        if not names:
            yield (f"{DOC}:{at}: YT-{number} names no `yt{number}_…` regression test; "
                   "add one that fails on the old format and list it under '**Tests:**'")
        test_line = line(doc, body_start + tests_field[0]) if tests_field else at
        homes = CRATE_PATH.findall(tests_field[1]) if tests_field else []
        homes = tuple(homes) or DEFAULT_HOMES
        for name in dict.fromkeys(names):
            if int(NUMBERED.match(name)[1]) != number:
                yield f"{DOC}:{test_line}: `{name}` is listed under YT-{number}; rename it to `yt{number}_…` or move it to its entry"
            places = [place for place in known.get(name, []) if place[2]]
            if not places:
                what = "is not a #[test] function" if name in known else "does not exist"
                yield f"{DOC}:{test_line}: `{name}` {what} in crates/; add the test or fix the name"
            elif not any(_home(path, homes) for path, _, _ in places):
                yield (f"{DOC}:{test_line}: `{name}` is in {places[0][0]}, not in "
                       f"{' or '.join(homes)}; name its file in the Tests field or move the test")
        for name, (field_offset, text) in entry_fields.items():
            field_line = line(doc, body_start + field_offset)
            for path in CRATE_PATH.findall(text):
                if not (root / path).exists():
                    yield f"{DOC}:{field_line}: YT-{number} names {path}, which does not exist; update the path"
            # Historical entries name the RustyPipe fork's files, outside this repository.
            if OTHER_PATH.search(text) and "fork" not in text:
                yield (f"{DOC}:{field_line}: YT-{number} names a path outside crates/; "
                       "write the in-tree crates/… path, or say it is the fork's")
    for name, places in known.items():
        number = int(NUMBERED.match(name)[1])
        for path, at, is_test in places:
            if not is_test or name in listed.get(number, ()):
                continue
            if number in listed:
                yield f"{path}:{at}: `{name}` is not listed under YT-{number} in {DOC}; add it to the entry's Tests field"
            else:
                yield f"{path}:{at}: `{name}` has no YT-{number} entry in {DOC}; add the entry or rename the test"
    for path, text in sources.items():
        for match in MENTION.finditer(text):
            if int(match[1]) not in listed:
                yield f"{path}:{line(text, match.start())}: mentions YT-{match[1]}, which {DOC} does not record; add the entry or fix the number"
