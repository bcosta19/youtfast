"""Durable state is written atomically, and the managed files only through their SaveGate.

The library, settings and downloads files live behind one `SaveGate` each in
youtfast-backend: the debounced writer task saves with `write(false, ..)`, the
exit path closes the gate with `write(true, ..)`, and nothing may land after
that final save. Every byte reaches disk through `youtfast_storage::paths`,
which writes a private temporary file, syncs it and renames it over the old one.
"""

import re

from rust_scan import item_boundary, line, mask, matching, production, production_sources

PATHS = 'crates/youtfast-storage/src/paths.rs'
BACKEND = 'crates/youtfast-backend/src/persistence.rs'
RUNTIME = 'crates/youtfast-backend/src/runtime.rs'
INSTALL = 'crates/youtfast-desktop/src/updater/install.rs'
STORAGE = 'crates/youtfast-storage/src/'
MANAGED = ('library', 'settings', 'downloads')
MODELS = {f'{STORAGE}{name}.rs': name.capitalize() for name in MANAGED}
# write_atomic_cache skips fsync: only disposable files under Dirs::cache may use it.
CACHE_WRITERS = {PATHS, f'{STORAGE}recommendations.rs', 'crates/youtfast-youtube/src/thumbs.rs'}
# The updater and diagnostics log own their file handling (verified binary swap, rotation).
RAW_EXEMPT = ('crates/youtfast-desktop/src/diagnostics.rs', 'crates/youtfast-desktop/src/updater/')

# (regex, what it keeps) inside each atomic writer, in the order they must run.
ATOMIC = {
    (PATHS, 'write_atomic_inner'): [
        (r'\bsymlink_metadata\s*\(', 'refuse to replace a symlink or other non-regular file'),
        (r'\bfetch_add\s*\(', 'give every write its own temporary file'),
        (r'\.\s*create_new\s*\(\s*true\s*\)', 'create the temporary file exclusively'),
        (r'\bOpenOptionsExt\s*::\s*mode\s*\(\s*&\s*mut\s+\w+\s*,\s*0o600\s*\)', 'create files readable only by their owner'),
        (r'\.\s*sync_all\s*\(\s*\)', 'sync the data before the rename'),
        (r'\bfs\s*::\s*rename\s*\(', 'rename the temporary file over the target'),
        (r'\bsync_parent\s*\(', 'sync the directory after the rename'),
        (r'\bremove_file\s*\(', 'remove the temporary file when the write fails'),
    ],
    (PATHS, 'write_atomic'): [(r'\bwrite_atomic_inner\s*\([^;]*,\s*true\s*\)', 'sync durable writes')],
    (PATHS, 'write_atomic_cache'): [(r'\bwrite_atomic_inner\s*\([^;]*,\s*false\s*\)', 'share the atomic writer')],
    (PATHS, 'save_json'): [(r'\bwrite_atomic\s*\(', 'write JSON state with the durable write_atomic')],
    (PATHS, 'sync_parent'): [(r'\bFile\s*::\s*open\s*\([^;]*\.\s*sync_all\s*\(', 'sync the parent directory')],
    (INSTALL, 'prepare_adjacent_file'): [
        (r'\bsymlink_metadata\s*\(', 'refuse to replace a non-regular file'),
        (r'\.\s*create_new\s*\(\s*true\s*\)', 'create the staged binary exclusively'),
        (r'\.\s*sync_all\s*\(\s*\)', 'sync the staged binary before it can be renamed'),
        (r'\bremove_file\s*\(', 'remove the staged binary when staging fails'),
    ],
    (INSTALL, 'replace_prepared_file'): [
        (r'\.\s*parent\s*\(\s*\)\s*!=\s*\w+\s*\.\s*parent\s*\(\s*\)', 'rename only within one directory'),
        (r'\bfs\s*::\s*rename\s*\(', 'rename the staged binary over the old one'),
        (r'\bsync_parent\s*\(', 'sync the directory after the rename'),
    ],
}

FN = re.compile(r'\bfn\s+(\w+)')
RAW_WRITE = re.compile(r'\b(?:fs\s*::\s*(?:write|rename|copy)|File\s*::\s*(?:create|create_new))\s*\('
                       r'|\.\s*(?:write|create|create_new|truncate|append)\s*\(\s*true\s*\)')
MANAGED_PATH = re.compile(r'\bdirs\s*\.\s*(library|settings|downloads)\s*\(\s*\)')
PATH_ARGUMENT = re.compile(r'&?\s*(?:\w+\s*\.\s*)*dirs\s*\.\s*(?:library|settings|downloads)\s*\(\s*\)'
                           r'(?:\s*\.\s*(?:as_path|clone)\s*\(\s*\))?')
WRITE_CALLS = {'save', 'save_json', 'write_atomic', 'write_atomic_cache', 'write', 'rename',
               'copy', 'create', 'remove_file', 'set_len'}
CHAIN = re.compile(r'((?:[A-Za-z_]\w*\s*(?:::|\.)\s*)*[A-Za-z_]\w*)\s*$')
GATE_WRITE = re.compile(r'\b(\w+)_gate\s*\.\s*write\s*\(\s*(true|false)\b')


def functions(code):
    """(name, signature start, body start, body end) of every fn with a body."""
    found = []
    for match in FN.finditer(code):
        pos = item_boundary(code, match.end())
        if pos >= 0 and code[pos] == '{':
            found.append((match[1], match.start(), pos, matching(code, pos)))
    return found


def enclosing_fn(fns, offset):
    inside = [fn for fn in fns if fn[2] < offset < fn[3]]
    return max(inside, key=lambda fn: fn[2]) if inside else None


def calls_around(code, offset, stop=0):
    """(callee chain, open, close) of each call whose arguments hold `offset`, innermost first."""
    depth = 0
    for index in range(offset - 1, stop - 1, -1):
        char = code[index]
        if char == ')':
            depth += 1
        elif char == '(':
            if depth:
                depth -= 1
                continue
            chain = CHAIN.search(code, max(stop, index - 200), index)
            yield (re.sub(r'\s+', '', chain[1]) if chain else ''), index, matching(code, index)


def arguments(code, opening, closing):
    """Top-level argument texts of the call whose parentheses span opening..closing."""
    args, depth, start = [], 0, opening + 1
    for index in range(opening + 1, closing - 1):
        char = code[index]
        if char in '([{':
            depth += 1
        elif char in ')]}':
            depth -= 1
        elif char == ',' and depth == 0:
            args.append(code[start:index].strip())
            start = index + 1
    args.append(code[start:closing - 1].strip())
    return [arg for arg in args if arg]


def atomic_writers(sources):
    for (path, name), rules in ATOMIC.items():
        text = sources.get(path, '')
        code = mask(production(text))
        fn = next((fn for fn in functions(code) if fn[0] == name), None)
        if not fn:
            yield f'{path}:1: atomic writer fn {name} is missing; restore it or update tools/persistence_check.py'
            continue
        body = code[fn[2]:fn[3]]
        position = -1
        for pattern, keeps in rules:
            found = re.search(pattern, body)
            if not found:
                yield f'{path}:{line(text, fn[1])}: {name} must {keeps}'
            elif found.start() < position:
                yield f'{path}:{line(text, fn[2] + found.start())}: {name} must {keeps} in this order: {pattern}'
            else:
                position = found.start()


def model_saves(sources):
    for path, model in MODELS.items():
        text = sources.get(path, '')
        code = mask(production(text))
        spans = [(impl.end() - 1, matching(code, impl.end() - 1))
                 for impl in re.finditer(rf'\bimpl\s+{model}\s*\{{', code)]
        save = next((fn for fn in functions(code)
                     if fn[0] == 'save' and any(start < fn[1] < end for start, end in spans)), None)
        if not save:
            yield f'{path}:1: {model}::save is missing; durable state must keep a save through paths::save_json'
        elif not re.search(r'\bsave_json\s*\(', code[save[2]:save[3]]):
            yield f'{path}:{line(text, save[1])}: {model}::save must write through paths::save_json (atomic, synced)'


def raw_writes(path, text, code):
    if path == PATHS or path.startswith(RAW_EXEMPT):
        return
    for match in RAW_WRITE.finditer(code):
        yield (f'{path}:{line(text, match.start())}: raw file write {match[0].strip()!r} can leave a torn file; '
               'use youtfast_storage::paths::write_atomic (durable) or write_atomic_cache (disposable cache)')
    for match in re.finditer(r'\bwrite_atomic_cache\s*\(', code):
        if path not in CACHE_WRITERS:
            yield (f'{path}:{line(text, match.start())}: write_atomic_cache skips fsync; use it only for '
                   'disposable files under Dirs::cache and list the file in CACHE_WRITERS')


def gated(code, fns, offset, name):
    """None when the managed write at `offset` runs inside its own SaveGate, else the reason."""
    fn = enclosing_fn(fns, offset)
    stop = fn[2] if fn else 0
    for chain, _, _ in calls_around(code, offset, stop):
        if chain.endswith('.write') and 'gate' in chain.rsplit('.', 2)[-2]:
            receiver = chain.rsplit('.', 2)[-2]
            if receiver != f'{name}_gate':
                return f'runs inside {receiver}, not {name}_gate'
            return None
    if fn:
        before = code[fn[2]:offset]
        lock = list(re.finditer(rf'\b(\w+)\s*=\s*self\s*\.\s*{name}_gate\s*\.\s*lock\s*\(\s*\)', before))
        if lock and re.search(rf'\bif\s+\*\s*{lock[-1][1]}\b', before[lock[-1].end():]):
            return None
    return 'bypasses its SaveGate'


def managed_writes(path, text, code, fns):
    if path.startswith(STORAGE):
        return
    for match in MANAGED_PATH.finditer(code):
        name = match[1]
        fn = enclosing_fn(fns, match.start())
        call = next(calls_around(code, match.start(), fn[2] if fn else 0), None)
        if not call or re.split(r'\.|::', call[0])[-1] not in WRITE_CALLS:
            continue
        if not any(PATH_ARGUMENT.fullmatch(arg) and MANAGED_PATH.search(arg)[1] == name
                   for arg in arguments(code, call[1], call[2])):
            continue
        reason = gated(code, fns, match.start(), name)
        if reason:
            yield (f'{path}:{line(text, match.start())}: a write to the {name} file {reason}; send it to the '
                   f'writer task or wrap it in {name}_gate.write(..) so nothing lands after the final save')


def save_gate(sources):
    text = sources.get(BACKEND, '')
    code = mask(production(text))
    if not re.search(r'\bstruct\s+SaveGate\b', code):
        yield f'{BACKEND}:1: struct SaveGate is missing; the managed files need a gate closed by the final save'
        return
    fns = functions(code)
    impl = re.search(r'\bimpl\s+SaveGate\s*\{', code)
    span = (impl.end() - 1, matching(code, impl.end() - 1)) if impl else (0, 0)
    write = next((fn for fn in fns if fn[0] == 'write' and span[0] < fn[1] < span[1]), None)
    signature = write and re.search(r'\(\s*&\s*self\s*,\s*(\w+)\s*:\s*bool\s*,\s*(\w+)\s*:', code[write[1]:write[2]])
    if not signature:
        yield f'{BACKEND}:1: SaveGate::write(&self, final_save: bool, save) is missing'
    else:
        final, save = signature.groups()
        closing = re.compile(rf'let\s+mut\s+(\w+)\s*=\s*self\s*\.\s*lock\s*\(\s*\)\s*;\s*'
                             rf'if\s+\*\s*\1\s*\{{\s*return\s+Ok\s*\(\s*\(\s*\)\s*\)\s*;?\s*\}}\s*'
                             rf'\*\s*\1\s*=\s*{final}\s*;\s*{save}\s*\(\s*\)')
        if not closing.search(code[write[2]:write[3]]):
            yield (f'{BACKEND}:{line(text, write[1])}: SaveGate::write must lock, skip saves once closed, '
                   f'record {final}, then call {save}() while still holding the lock')
    yield from writers(text, code, fns)
    runtime = mask(production(sources.get(RUNTIME, '')))
    if not re.search(r'let\s+writers\s*=\s*Writers::subscribe\(&backend\)\s*;.*?'
                     r'std::thread::Builder.*?writers\.spawn\(&context\)', runtime, re.S):
        yield f'{RUNTIME}:1: subscribe writers before starting the runtime thread and spawn them there'
    for name in MANAGED:
        for field, source, method in (('snapshots', 'saves', 'subscribe'), ('gate', 'gate', 'clone')):
            if not re.search(rf'\b{name}_{field}\s*:\s*backend\.{name}_{source}\.{method}\(\)', code):
                yield f'{BACKEND}:1: connect {name}_{field} to backend.{name}_{source}'
    finals = set()
    for match in GATE_WRITE.finditer(code):
        fn = enclosing_fn(fns, match.start())
        is_final = bool(fn) and 'final' in fn[0]
        if match[2] == 'true' and not is_final:
            yield (f'{BACKEND}:{line(text, match.start())}: only a *final* save may close {match[1]}_gate; '
                   'closing it early drops every later save')
        elif match[2] == 'false' and is_final:
            yield f'{BACKEND}:{line(text, match.start())}: the final save must close {match[1]}_gate with write(true, ..)'
        elif match[2] == 'true':
            finals.add(match[1])
    for name in MANAGED:
        if name not in finals:
            yield f'{BACKEND}:1: no final save closes {name}_gate with write(true, ..); exit could lose or reorder the {name}'


def writers(text, code, fns):
    writer = next((fn for fn in fns if fn[0] == 'writer'), None)
    if not writer:
        yield f'{BACKEND}:1: the writer task fn writer is missing'
        return
    signature = code[writer[1]:writer[2]]
    gate = re.search(r'(\w+)\s*:\s*Arc\s*<\s*SaveGate\s*>', signature)
    save = re.search(r'(\w+)\s*:\s*fn\s*\(', signature)
    if not gate or not save:
        yield f'{BACKEND}:{line(text, writer[1])}: writer must take its Arc<SaveGate> and a save fn'
    else:
        body = code[writer[2]:writer[3]]
        spans = [(m.start(1), matching(body, m.start(1)))
                 for m in re.finditer(rf'\b{gate[1]}\s*\.\s*write\s*(\()\s*false\s*,', body)]
        saves = list(re.finditer(rf'(?<![\w.]){save[1]}\s*\(', body))
        if not saves:
            yield f'{BACKEND}:{line(text, writer[1])}: writer never calls {save[1]}()'
        for call in saves:
            span = next((span for span in spans if span[0] < call.start() < span[1]), None)
            if not span:
                yield (f'{BACKEND}:{line(text, writer[2] + call.start())}: writer must call {save[1]}() inside '
                       f'{gate[1]}.write(false, ..) so it cannot land after the final save')
            elif not re.search(r'\bsave_seq\s*==', body[span[0]:call.start()]):
                yield (f'{BACKEND}:{line(text, writer[2] + call.start())}: writer must recheck save_seq inside the '
                       'gate so an older snapshot never overwrites a newer synchronous save')
    wired = set()
    for match in re.finditer(r'(?<![\w.:])writer\s*\(', code):
        if enclosing_fn(fns, match.start()) is writer:
            continue
        args = arguments(code, match.end() - 1, matching(code, match.end() - 1))
        names = {m[1] for arg in args for m in MANAGED_PATH.finditer(arg)}
        gates = [arg for arg in args if 'gate' in arg]
        models = [m[1] for arg in args for m in re.finditer(r'\b([A-Z]\w*)\s*::\s*save\b', arg)]
        where = f'{BACKEND}:{line(text, match.start())}'
        if len(names) != 1:
            yield f'{where}: each writer task must save exactly one managed Dirs path'
            continue
        name = names.pop()
        wired.add(name)
        if len(gates) != 1 or not re.search(rf'\b\w*{name}_gate\b', gates[0]):
            yield f'{where}: the {name} writer must share {name}_gate, the gate its final save closes'
        if models != [name.capitalize()]:
            yield f'{where}: the {name} writer must save with {name.capitalize()}::save'
    for name in MANAGED:
        if name not in wired:
            yield f'{BACKEND}:{line(text, writer[1])}: no writer task saves the {name} file through {name}_gate'


def exports(path, text, code, fns):
    if path.startswith(STORAGE):
        return
    for match in re.finditer(r'\bwrite_atomic\s*\(', code):
        fn = enclosing_fn(fns, match.start())
        if not fn or not re.search(r'\bexport_path\s*\(', code[fn[2]:match.start()]):
            yield (f'{path}:{line(text, match.start())}: write_atomic outside youtfast-storage is for '
                   'user-chosen exports; resolve the destination with Dirs::export_path first so it cannot '
                   'replace a managed file, and save state through the storage models')


def export_guard(sources):
    text = sources.get(PATHS, '')
    code = mask(production(text))
    fn = next((fn for fn in functions(code) if fn[0] == 'export_path'), None)
    body = code[fn[2]:fn[3]] if fn else ''
    for name in MANAGED:
        if not re.search(rf'\bself\s*\.\s*{name}\s*\(\s*\)', body):
            yield f'{PATHS}:{line(text, fn[1]) if fn else 1}: Dirs::export_path must refuse the managed {name} file'


def gate_closes(path, text, code, fns):
    if path == BACKEND:
        return
    for match in GATE_WRITE.finditer(code):
        fn = enclosing_fn(fns, match.start())
        is_final = bool(fn) and 'final' in fn[0]
        if match[2] == 'true' and not is_final:
            yield (f'{path}:{line(text, match.start())}: only a *final* save may close {match[1]}_gate; '
                   'closing it early drops every later save')
        elif match[2] == 'false' and is_final:
            yield f'{path}:{line(text, match.start())}: the final save must close {match[1]}_gate with write(true, ..)'


def check(root, sources):
    yield from atomic_writers(sources)
    yield from model_saves(sources)
    yield from save_gate(sources)
    yield from export_guard(sources)
    for path, text, code in production_sources(sources):
        fns = functions(code)
        yield from raw_writes(path, text, code)
        yield from managed_writes(path, text, code, fns)
        yield from exports(path, text, code, fns)
        yield from gate_closes(path, text, code, fns)
