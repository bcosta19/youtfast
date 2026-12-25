"""Guards the per-frame paths against costly allocations and rebuilds.

Not a ban on allocating: egui views allocate labels and layouts every frame,
and the frame-cost benchmark (`youtfast-ui`'s `bench`) measures that. This
check reports the patterns that turn a frame into a rebuild or a copy of the
user's data, in the code that runs every frame:

- the views (`youtfast-ui` production code) and `App::logic` / `App::ui`
  (`youtfast-app/src/frame.rs`, eframe's frame loop) must not upload textures,
  decode images or rebuild the font atlas: textures are cached by
  `youtfast_app::images`, fonts installed through `youtfast_appearance`;
  nor build widget `Id`s from formatted or owned strings (`Id`s hash any
  value: pass `("row", index)` or a `&str`);
- the views must not clone the state's growing data (listings, the library,
  downloads, settings, maps and sets, vectors of videos, channels, playlists,
  history, comments or strings, read from `pub struct State` in
  `youtfast-app/src/state.rs`): borrow it, or keep derived data in the state's
  caches (`listing_caches`, `history_cache`) keyed by what they depend on;
- the views must not call `request_repaint()` unconditionally at the top of a
  function: that redraws forever; repaint when something changed, or use
  `request_repaint_after`;
- the video surface's render passes (`Inner::draw` in
  `youtfast-mpv/src/render/gl_surface.rs` and `MetalInner::prepare_draw` in
  `youtfast-mpv/src/render/metal.rs`, called on every painted frame) do not
  allocate at all; error logging is exempt.

The scan is lexical (see rust_scan): a clone through a local alias
(`let feed = &state.feed; feed.clone()`) or of a field reached through
another struct is not seen, and conditions are not evaluated: a repaint in
any `if`, `match`, loop or closure counts as conditional.
"""

import re

from blocking_check import functions, hits, scanned
from rust_scan import arguments, line, matching, test_only_paths

VIEWS = "crates/youtfast-ui/src/"
APP = "crates/youtfast-app/src/state.rs"
FRAME = "crates/youtfast-app/src/frame.rs"
# Functions that run every frame, outside the views: (path, impl type, name).
FRAME_LOOP = {(FRAME, "App", "logic"), (FRAME, "App", "ui")}
RENDER_PASS = {
    ("crates/youtfast-mpv/src/render/gl_surface.rs", "Inner", "draw"),
    ("crates/youtfast-mpv/src/render/metal.rs", "MetalInner", "prepare_draw"),
}

UPLOADS = [
    (re.compile(r"\bload_texture\s*\("), "uploads a texture"),
    (re.compile(r"\bColorImage::"), "builds an image"),
    (re.compile(r"\bimage::(?:load\w*|open|ImageReader)\b"), "decodes an image"),
    (re.compile(r"\b(?:set_fonts|add_font)\s*\(|\bFontDefinitions\b"), "rebuilds the font atlas"),
]
ID = re.compile(r"(?:\bId::new|\.(?:id_salt|push_id|id_source|make_persistent_id|with))\s*\(")
OWNED = re.compile(r"\bformat!|\.to_(?:string|owned)\s*\(\s*\)|\bString::from\b")
REPAINT = re.compile(r"\.request_repaint(?:_of\s*\([^)]*\)|\s*\(\s*\))")
ALLOCATIONS = re.compile(
    r"\bvec!\s*\[|\b(?:Vec|String|VecDeque|HashMap|HashSet|BTreeMap|BTreeSet)::(?:with_capacity|from)\s*\("
    r"|\bformat!|\.to_(?:string|owned|vec)\s*\(\s*\)|\b(?:Box|Arc|Rc|CString)::new\s*\("
    r"|\.collect\b")
LOG = re.compile(r"\b(?:log::)?(?:error|warn|info|debug|trace)!\s*\(")
BULK = re.compile(
    r"\b(?:Listing|HashMap|HashSet|BTreeMap|BTreeSet|VecDeque|VideoTabs)\s*<|\b(?:Library|Downloads|Settings)\b"
    r"|\bVec\s*<[^>]*(?:Video|Channel|Playlist|History|Comment|String)")
STATE = re.compile(r"\bpub\s+struct\s+State\s*\{")
FIELD = re.compile(r"(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?(\w+)\s*:(.*)", re.S)


def _split_fields(body):
    items, depth, begin = [], 0, 0
    for index, char in enumerate(body):
        if char in "([{<":
            depth += 1
        elif char in ")]}" or (char == ">" and index > 0 and body[index - 1] != "-"):
            depth -= 1
        elif char == "," and depth == 0:
            items.append(body[begin:index].strip())
            begin = index + 1
    if tail := body[begin:].strip():
        items.append(tail)
    return items


def bulk_fields(sources):
    """Fields of `youtfast_app::State` holding data that grows with the user's."""
    if APP not in sources:
        return None
    _, code = scanned(sources[APP])
    found = STATE.search(code)
    if not found:
        return None
    body = code[found.end():matching(code, found.end() - 1) - 1]
    fields = set()
    for item in _split_fields(body):
        declared = FIELD.match(item)
        if declared and BULK.search(declared[2].strip()):
            fields.add(declared[1])
    return fields


def block_start(code, offset):
    """Offset of the `{` of the innermost block holding `offset`."""
    depth = 0
    for pos in range(offset - 1, -1, -1):
        char = code[pos]
        if char == "}":
            depth += 1
        elif char == "{":
            if not depth:
                return pos
            depth -= 1
    return -1


def _is_id_receiver(code, dot):
    """Whether the receiver expression before `.with(` looks like an egui `Id`."""
    pos = dot
    while pos > 0:
        while pos > 0 and code[pos - 1].isspace():
            pos -= 1
        if pos > 0 and code[pos - 1] == ")":
            depth = 0
            for index in range(pos - 1, -1, -1):
                if code[index] == ")":
                    depth += 1
                elif code[index] == "(":
                    depth -= 1
                    if not depth:
                        pos = index
                        break
            else:
                return False
        ident = re.search(r"(?:(\w+)\s*::\s*)?(\w+)\s*$", code[:pos])
        if not ident:
            return False
        qualifier, name = ident[1], ident[2]
        if (qualifier == "Id" and name == "new") or name == "id" or name.endswith("_id"):
            return True
        if name == "with":
            before = code[:ident.start()].rstrip()
            if before.endswith("."):
                pos = len(before) - 1
                continue
        return False
    return False


def owned_id(code, match):
    if match[0].lstrip().startswith(".with") and not _is_id_receiver(code, match.start()):
        return None
    spans = arguments(code, match.end() - 1)
    if not spans:
        return None
    start, end = spans[0]
    return OWNED.search(code[start:end])


def check(root, sources):
    skip = test_only_paths(sources)
    fields = bulk_fields(sources)
    if fields is None and any(p.startswith(VIEWS) for p in sources):
        yield f"{APP}:1: `pub struct State` not found; update tools/allocation_check.py"
        fields = set()
    clone = (re.compile(rf"\bstate\s*\.\s*({'|'.join(map(re.escape, sorted(fields)))})\s*\.\s*"
                        rf"(?:clone|to_vec|to_owned)\s*\(\s*\)") if fields else None)
    seen = set()
    for path in sorted(sources):
        view = path.startswith(VIEWS)
        if path in skip or not (view or any(key[0] == path for key in FRAME_LOOP | RENDER_PASS)):
            continue
        text = sources[path]
        for offset, message in sorted(scan_file(path, text, view, clone, seen)):
            yield f"{path}:{line(text, offset)}: {message}"
    for path, owner, name in sorted((FRAME_LOOP | RENDER_PASS) - seen):
        if path in sources or (path == FRAME and APP in sources):
            yield f"{path}:1: `{owner}::{name}` not found; update tools/allocation_check.py"


def scan_file(path, text, view, clone, seen):
    """(offset, finding) of one file; adds the per-frame functions it holds to `seen`."""
    prod, code = scanned(text)
    fns = functions(code)
    frame_spans = []
    frame_bodies = set()
    for f in fns:
        key = (path, f.owner, f.name)
        if key in FRAME_LOOP:
            frame_spans.append((f.body, f.end))
            frame_bodies.add(f.body)
            seen.add(key)
        if key in RENDER_PASS:
            seen.add(key)
            logs = [(m.end(), matching(code, m.end() - 1)) for m in LOG.finditer(code, f.body, f.end)]
            for match in hits(ALLOCATIONS, prod, code, f.body, f.end):
                if not any(start <= match.start() < end for start, end in logs):
                    yield match.start(), (f"`{match[0].strip()}` allocates in the video render pass, "
                                          "which runs on every painted frame; keep the buffer in the "
                                          "renderer and reuse it")
    spans = [(0, len(code))] if view else frame_spans
    bodies = {f.body for f in fns} if view else frame_bodies
    for start, end in spans:
        for pattern, reason in UPLOADS:
            for match in hits(pattern, prod, code, start, end):
                yield match.start(), (f"`{match[0].strip()}` {reason} while drawing a frame; cache it "
                                      "outside the frame (youtfast_app::images, youtfast_appearance)")
        for match in hits(ID, prod, code, start, end):
            owned = owned_id(code, match)
            if owned:
                yield match.start(), (f"widget id built with `{owned[0].strip()}` allocates every frame; "
                                      "hash a tuple such as `(\"row\", index)` or a `&str` instead")
        if clone:
            for match in hits(clone, prod, code, start, end):
                yield match.start(), (f"`state.{match[1]}` is cloned while drawing a frame; borrow it, "
                                      "or cache what is derived from it in the state's caches")
        for match in hits(REPAINT, prod, code, start, end):
            if block_start(code, match.start()) in bodies:
                yield match.start(), ("unconditional `request_repaint()` redraws every frame; repaint only "
                                      "when something changed, or use `request_repaint_after`")
