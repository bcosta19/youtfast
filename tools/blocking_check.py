"""Keeps blocking work off the interface thread.

docs/ARCHITECTURE.md: the interface thread does no network, imports,
credential-store calls or notifications; slow or blocking work runs on the
backend or its blocking workers. The interface thread runs the production
code of `youtfast-app` and `youtfast-ui` (test-only modules excluded). In it
this check reports:

- direct blocking primitives: child processes, sockets and HTTP clients,
  file reads and writes, the credential store, desktop notifications,
  synchronous file dialogs, sleeping, joining threads, blocking channel
  receives, condition-variable waits and `block_on`;
- in the views (`youtfast-ui`), which run every frame, file-system queries
  (`exists`, `is_file`, `metadata`, …) as well;
- calls to free or associated functions of the lower crates that block,
  directly or through a function of their own crate (for example
  `font_report::Report::gather`, which runs `fc-match`).

Code that runs elsewhere is not the interface thread's: closures and
functions handed to `spawn`, `spawn_blocking` or `spawn_local`, `async` blocks
and functions (their executor polls them), and the functions such code calls
by name in the same file. `App::new` (before the first frame) and `on_exit`
(after the last) may call the lower crates' blocking functions: loading and
the final save happen there.

The scan is lexical (see rust_scan), so it has blind spots: methods called on
a value (`backend.save_account_reservation(…)`) are not followed, a lower
crate's function is followed into others of its crate only when called by bare
name in its file or through `Self`, its type or its module; macros are not
expanded; a primitive renamed through `use … as …` is not recognized; and a
function called both from a worker and from the interface thread counts as
the worker's. Cheap single file-system queries in `youtfast-app` (on an
action, not per frame) are allowed.
"""

import re
from pathlib import PurePosixPath

from rust_scan import item_boundary, line, mask, matching, production, test_only_paths

INTERFACE = ("crates/youtfast-app/src/", "crates/youtfast-ui/src/")
VIEWS = ("crates/youtfast-ui/src/",)
# Startup and shutdown of `App` may load and save synchronously.
LIFECYCLE = {("crates/youtfast-app/src/lifecycle.rs", "App", "new"),
             ("crates/youtfast-app/src/frame.rs", "App", "on_exit")}
OFF_THREAD = "move it to the backend (a `Command`) or a worker thread"

# (pattern, what it does, remediation when not OFF_THREAD)
PRIMITIVES = [
    (re.compile(r"\b(?:std|tokio)::process::(?:Command|Child)\b|\bCommand::new\s*\("),
     "starts a child process", None),
    (re.compile(r"\breqwest::|\b(?:std|tokio)::net::|\b(?:TcpStream|TcpListener|UdpSocket)::"
                r"|\bto_socket_addrs\s*\(|\blookup_host\s*\(|\bmdns_sd::|\bsocket2::|\bureq::"),
     "uses the network", None),
    (re.compile(r"\b(?:std|tokio)\s*::\s*(?:fs\b|\{[^}]*\bfs\b)|\bfs::(?:read\w*|write|copy|rename|remove_\w+|create_dir\w*"
                r"|metadata|File|OpenOptions|hard_link)\b|\bFile::(?:open|create|create_new|options)\s*\("
                r"|\bOpenOptions::new\s*\("),
     "reads or writes files", None),
    (re.compile(r"\bkeyring(?:_core)?::|\bEntry::new\s*\("), "calls the credential store", None),
    (re.compile(r"\bnotify_rust::"), "shows a desktop notification", None),
    (re.compile(r"\brfd::(?:FileDialog|MessageDialog)\b"), "opens a synchronous dialog",
     "use rfd's Async dialog and hand its future to the backend"),
    (re.compile(r"\bthread::sleep\s*\(|\btokio::time::sleep\b"), "sleeps", None),
    (re.compile(r"\bblock_on\s*\(|\bblocking_(?:recv|send|lock|read|write)\s*\("),
     "blocks on async work", None),
    (re.compile(r"\.join\s*\(\s*\)"), "joins a thread", None),
    (re.compile(r"\.recv(?:_timeout|_deadline)?\s*\("), "waits on a channel",
     "poll it with `try_recv` once a frame"),
    (re.compile(r"\.wait(?:_timeout\w*|_while)?\s*\("), "waits on a process or condition variable",
     None),
]
VIEW_ONLY = [
    (re.compile(r"\.(?:exists|try_exists|is_file|is_dir|is_symlink|metadata|symlink_metadata"
                r"|canonicalize|read_link)\s*\("),
     "queries the file system while drawing a frame",
     "answer it once, off the frame, and keep the result in the state"),
]

FN = re.compile(r"\b(async\s+)?(?:unsafe\s+)?(?:extern\s+)?fn\s+(\w+)")
IMPL = re.compile(r"\bimpl\b(?:\s*<[^{;]*?>)?\s+(?:[^{;]*?\bfor\s+)?(?:[\w:]+::)?(\w+)\s*(?:<[^{;]*>)?\s*(?:where\b[^{;]*)?\{")
SPAWN = re.compile(r"\bspawn(?:_blocking|_local)?\s*(\()\s*(?:(?=move\b|\||async\b)|(?:\w+::)*(\w+)\s*\))")
ASYNC_BLOCK = re.compile(r"\basync\s+(?:move\s+)?\{")
CALL = re.compile(r"(?<![.\w])(?:(\w+)::)?(\w+)\s*\(")
USE = re.compile(r"\buse\s+[^;]*;")
TYPE_DECL = re.compile(r"\b(?:struct|enum|union|trait|type)\s+(\w+)")


test_only = test_only_paths


def _is_impl_item(code, start):
    """Distinguish an `impl Type {` item from return/parameter `-> impl Trait {`."""
    before = code[:start].rstrip()
    return not before or before[-1] in ";{}]" or before.endswith("unsafe")


class Function:
    __slots__ = ("name", "owner", "method", "is_async", "start", "body", "end")

    def __init__(self, name, owner, method, is_async, start, body, end):
        self.name, self.owner, self.method, self.is_async = name, owner, method, is_async
        self.start, self.body, self.end = start, body, end


def functions(code):
    """Every `fn` with a body, with the type of the `impl` block holding it."""
    impls = [(m[1], m.end() - 1, matching(code, m.end() - 1))
             for m in IMPL.finditer(code) if _is_impl_item(code, m.start())]
    found = []
    for match in FN.finditer(code):
        body = item_boundary(code, match.end())
        if body < 0 or code[body] == ";":
            continue
        signature = code[match.end():body]
        owner = next((name for name, start, end in reversed(impls)
                      if start < match.start() < end), None)
        method = owner is not None and re.match(r"\s*(?:<[^>]*>)?\s*\(\s*(?:&\s*(?:'\w+\s*)?)?(?:mut\s+)?self\b",
                                                signature) is not None
        found.append(Function(match[2], owner, method, bool(match[1]), match.start(), body,
                              matching(code, body)))
    return found


def off_thread(code, fns):
    """Spans of code the interface thread does not run itself."""
    by_name = {}
    for f in fns:
        by_name.setdefault(f.name, []).append(f)
    spawns = list(SPAWN.finditer(code))
    spans = [(m.start(1), matching(code, m.start(1))) for m in spawns]
    spans += [(m.end() - 1, matching(code, m.end() - 1)) for m in ASYNC_BLOCK.finditer(code)]
    spans += [(f.body, f.end) for f in fns if f.is_async]
    # `spawn(worker)`: the function handed over runs on the new thread.
    seen = {f.start for m in spawns if m[2] for f in by_name.get(m[2], ())}
    spans += [(f.body, f.end) for f in fns if f.start in seen]
    pending = list(spans)
    while pending:
        start, end = pending.pop()
        for call in CALL.finditer(code, start, end):
            if call[1] not in (None, "Self"):
                continue
            for f in by_name.get(call[2], ()):
                if f.start not in seen:
                    seen.add(f.start)
                    spans.append((f.body, f.end))
                    pending.append((f.body, f.end))
    return spans


def inside(spans, offset):
    return any(start <= offset < end for start, end in spans)


def hits(pattern, prod, code, start=0, end=None):
    """Matches in code that span no string literal (`.join(", ")` is no thread join)."""
    for match in pattern.finditer(code, start, len(code) if end is None else end):
        if prod[match.start():match.end()] == match[0]:
            yield match


def scanned(text):
    prod = production(text)
    return prod, mask(prod)


def crate_of(path):
    parts = path.split("/")
    return parts[1] if len(parts) > 2 and parts[0] == "crates" else None


def module_name(path):
    path = PurePosixPath(path)
    if path.name in ("lib.rs", "main.rs"):
        return path.parent.parent.name.replace("-", "_")
    return path.parent.name if path.name == "mod.rs" else path.stem


def blocking_functions(sources, skip):
    """Free and associated functions of lower crates that block, keyed by name."""
    files = {}
    crate_types = {}
    for path, text in sources.items():
        crate = crate_of(path)
        if (path in skip or crate is None or crate == "youtfast" or path.startswith(INTERFACE)
                or not path.startswith(f"crates/{crate}/src/")):
            continue
        prod, code = scanned(text)
        fns = functions(code)
        imports = [m[0] for m in USE.finditer(code)]
        files[path] = (crate, prod, code, fns, off_thread(code, fns), imports)
        crate_types.setdefault(crate, set()).update(TYPE_DECL.findall(code))
    blocking = {}  # (path, owner, name) -> reason
    methods = {(path, f.owner, f.name) for path, entry in files.items() for f in entry[3] if f.method}
    for path, (crate, prod, code, fns, spans, _) in files.items():
        for f in fns:
            if f.is_async:
                continue
            for pattern, reason, _ in PRIMITIVES:
                hit = next((m for m in hits(pattern, prod, code, f.body, f.end)
                            if not inside(spans, m.start())), None)
                if hit:
                    blocking[(path, f.owner, f.name)] = reason
                    break
    by_name = {}
    for key in blocking:
        by_name.setdefault(key[2], []).append(key)
    changed = True
    while changed:
        changed = False
        for path, (crate, _, code, fns, spans, imports) in files.items():
            for f in fns:
                key = (path, f.owner, f.name)
                if f.is_async or key in blocking:
                    continue
                for call in CALL.finditer(code, f.body, f.end):
                    if call[2] not in by_name or inside(spans, call.start()):
                        continue
                    callee = resolve(call, path, f.owner, crate, by_name[call[2]])
                    if not callee and call[1] not in crate_types.get(crate, ()):
                        cross = [(cand, blocking[cand]) for cand in by_name[call[2]]
                                 if crate_of(cand[0]) != crate and cand not in methods]
                        found = lower_callee(call, imports, cross)
                        callee = found[0] if found else None
                    if callee:
                        blocking[key] = blocking[callee]
                        by_name.setdefault(f.name, []).append(key)
                        changed = True
                        break
    return {key: reason for key, reason in blocking.items() if key not in methods}


def resolve(call, path, owner, crate, candidates):
    """The blocking function of the same crate a call names, if any."""
    qualifier = call[1]
    for key in candidates:
        other, other_owner, _ = key
        if crate_of(other) != crate:
            continue
        if qualifier is None and other == path and other_owner is None:
            return key
        if qualifier == "Self" and other == path and other_owner == owner:
            return key
        if qualifier is not None and qualifier in (other_owner, module_name(other)):
            return key
    return None


def check(root, sources):
    skip = test_only_paths(sources)
    by_name = {}
    for key, reason in blocking_functions(sources, skip).items():
        by_name.setdefault(key[2], []).append((key, reason))
    # A type of the interface crates' own shadows a lower crate's namesake.
    local_types = {path.split("/")[1]: set() for path in sources if path.startswith(INTERFACE)}
    for path, text in sources.items():
        if path.startswith(INTERFACE) and path not in skip:
            local_types[crate_of(path)].update(TYPE_DECL.findall(mask(text)))
    seen_lifecycle = set()
    for path in sorted(sources):
        if path in skip or not path.startswith(INTERFACE):
            continue
        text = sources[path]
        for offset, message, fix in sorted(interface_file(path, text, by_name, local_types, seen_lifecycle)):
            yield f"{path}:{line(text, offset)}: {message} on the interface thread; {fix or OFF_THREAD}"
    for path, owner, name in sorted(LIFECYCLE - seen_lifecycle):
        if path in sources:
            yield f"{path}:1: lifecycle anchor `{owner}::{name}` not found; update tools/blocking_check.py"


def interface_file(path, text, by_name, local_types, seen_lifecycle=None):
    """(offset, finding, remediation or "") of one file the interface thread runs."""
    prod, code = scanned(text)
    fns = functions(code)
    spans = off_thread(code, fns)
    rules = PRIMITIVES + (VIEW_ONLY if path.startswith(VIEWS) else [])
    for pattern, reason, fix in rules:
        for match in hits(pattern, prod, code):
            if not inside(spans, match.start()):
                yield match.start(), f"`{match[0].strip()}` {reason}", fix or ""
    imports = [m[0] for m in USE.finditer(code)]
    lifecycle = []
    for f in fns:
        key = (path, f.owner, f.name)
        if key in LIFECYCLE:
            lifecycle.append((f.body, f.end))
            if seen_lifecycle is not None:
                seen_lifecycle.add(key)
    for call in CALL.finditer(code):
        if (call[2] not in by_name or call[1] in local_types[crate_of(path)]
                or inside(spans, call.start()) or inside(lifecycle, call.start())):
            continue
        found = lower_callee(call, imports, by_name[call[2]])
        if found:
            (other, owner, name), reason = found
            shown = f"{owner}::{name}" if owner else f"{module_name(other)}::{name}"
            yield call.start(), f"`{shown}` ({other}) {reason}", ""


def lower_callee(call, imports, candidates):
    """The lower crate's blocking function a call names: `Type::f`, `module::f`, or an imported `f`."""
    qualifier, name = call[1], call[2]
    for found in candidates:
        other, owner, _ = found[0]
        module = module_name(other)
        if owner is not None:
            if qualifier == owner:
                return found
        elif qualifier == module:
            return found
        elif qualifier is None and any(re.search(rf"\b{name}\b", use) and re.search(rf"\b{module}\b", use)
                                       for use in imports):
            return found
    return None
