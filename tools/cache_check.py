"""Every in-memory or disk cache keeps a size bound and evicts to it.

CACHES lists each cache with the constants that bound it (and a ceiling, so a
bound is raised only on purpose) plus the code that enforces it. A new cache
candidate is any production struct named `*Cache`, `*cache*` field or type
alias, or mutable `static`, that holds a growable collection (`Vec`, maps,
sets, deques): it must be bounded and registered here before it ships.
"""

import ast
import re
from typing import NamedTuple

from rust_scan import item_boundary, line, matching, production_sources

MIB = 1024 * 1024
RECENT_MAX_LITERAL = 1_000
GROWABLE = re.compile(r'\b(?:Vec|VecDeque|HashMap|HashSet|BTreeMap|BTreeSet|IndexMap|IndexSet'
                      r'|LinkedList|BinaryHeap|DashMap|DashSet)\b')
MUTABLE = re.compile(r'\b(?:Mutex|RwLock|RefCell|UnsafeCell|DashMap|DashSet)\b')
CACHE_TYPE = re.compile(r'Caches?(?![a-z])')
CACHE_FIELD = re.compile(r'(?:^|_)caches?(?:_|$)')


class Cache(NamedTuple):
    path: str
    names: tuple  # declarations this entry covers
    why: str
    limits: dict = {}  # bound constant -> ceiling
    evidence: tuple = ()  # (regex, what the code must keep doing)
    forbid: tuple = ()  # (regex, what the code must not start doing)


LEN = r'\.\s*len\s*\(\s*\)\s*'
CACHES = (
    Cache('crates/youtfast-app/src/dearrow.rs', ('DeArrowCache',),
          'DeArrow branding by video id, oldest evicted first',
          {'DEARROW_CACHE_LIMIT': 1_000},
          ((LEN + r'>\s*DEARROW_CACHE_LIMIT\b', 'compare its length with DEARROW_CACHE_LIMIT'),
           (r'\.\s*pop_front\s*\(\s*\)', 'evict the oldest entry'))),
    Cache('crates/youtfast-app/src/images.rs', ('Cache', 'CACHE'),
          'decoded thumbnails, dropped when unseen for KEEP seconds or over IMAGE_BUDGET bytes',
          {'IMAGE_BUDGET': 32 * MIB, 'MAX_PENDING': 48, 'KEEP': 60},
          ((r'\bpending\s*>=\s*MAX_PENDING\b', 'refuse new requests past MAX_PENDING'),
           (r'\btake_stale\s*\([^;]*\bKEEP\s*\)', 'forget images unseen for KEEP seconds'),
           (r'\bif\s+pressure\s*\{\s*0\s*\}\s*else\s*\{\s*IMAGE_BUDGET\s*\}', 'drop everything under memory pressure'),
           (r'\.\s*retained\s*>\s*budget\b', 'compare the retained bytes with the budget'),
           (r'\bover_budget\s*\(', 'evict images over the byte budget'))),
    Cache('crates/youtfast-core/src/util.rs', ('Recent',),
          'small keyed memo, oldest evicted past its capacity',
          evidence=((LEN + r'>\s*self\s*\.\s*capacity\b', 'compare its length with the capacity'),
                    (r'\.\s*pop_front\s*\(\s*\)', 'evict the oldest entry'))),
    Cache('crates/youtfast-app/src/lib.rs', ('details_cache',),
          'video details in a bounded Recent',
          evidence=((r'\bdetails_cache\s*:\s*(?:util::)?Recent\s*<', 'store details in Recent'),)),
    Cache('crates/youtfast-app/src/lifecycle.rs', ('DETAILS_KEPT', 'RATINGS_KEPT'),
          'fixed capacities for video details and ratings',
          {'DETAILS_KEPT': 50, 'RATINGS_KEPT': 200},
          ((r'\bdetails_cache\s*:\s*(?:util::)?Recent\s*::\s*new\s*\(\s*DETAILS_KEPT\s*\)',
            'bound details_cache by DETAILS_KEPT'),
           (r'\bratings\s*:\s*(?:util::)?Recent\s*::\s*new\s*\(\s*RATINGS_KEPT\s*\)',
            'bound ratings by RATINGS_KEPT'))),
    Cache('crates/youtfast-app/src/history_cache.rs', ('HistoryCache',),
          'History rows rebuilt whole when their key changes',
          evidence=((r'=\s*Some\s*\(\s*HistoryCache\s*\{', 'replace the History snapshot instead of growing it'),)),
    Cache('crates/youtfast-backend/src/recommendation_cache.rs', ('RecommendationCache', 'CandidatePages'),
          'recommendation candidate pages, oldest evicted, stale pages pruned',
          evidence=((r'\bconst\s+CANDIDATE_CAPACITY\s*:\s*usize\s*=\s*recommendations\s*::\s*MAX_PAGES\s*;',
                     'share the persisted MAX_PAGES bound'),
                    (LEN + r'(?:==|>=)\s*CANDIDATE_CAPACITY\b', 'compare its length with CANDIDATE_CAPACITY'),
                    (r'\.\s*pop_front\s*\(\s*\)', 'evict the oldest page'),
                    (r'\.\s*retain\s*\([^;]*\bSTALE_TTL\b', 'prune pages older than STALE_TTL'))),
    Cache('crates/youtfast-storage/src/recommendations.rs', ('RecommendationCacheSnapshot',),
          'persisted recommendation pages, bounded in pages and bytes on read and write',
          {'MAX_PAGES': 64, 'MAX_CACHE_BYTES': 4 * MIB},
          ((r'\.\s*take\s*\(\s*MAX_CACHE_BYTES\s*\+\s*1\s*\)', 'read at most MAX_CACHE_BYTES'),
           (LEN + r'>\s*MAX_PAGES\b', 'drop pages past MAX_PAGES on load'),
           (r'\bencode_bounded\s*\(\s*\w+\s*,\s*MAX_CACHE_BYTES\s*\)', 'write at most MAX_CACHE_BYTES'))),
    Cache('crates/youtfast-youtube/src/thumbs.rs', ('CacheIndex', 'DISK'),
          'thumbnail files on disk, one index per cache directory, oldest deleted past KEEP files or DISK_BYTES',
          {'KEEP': 2_000, 'DISK_BYTES': 128 * MIB, 'MAX_BYTES': 4 * MIB},
          ((LEN + r'>\s*\w+\s*\|\|\s*self\s*\.\s*total_bytes\s*>', 'evict past both the file count and the byte budget'),
           (r'\.\s*pop_first\s*\(\s*\)', 'evict the oldest file'),
           (r'\.\s*evict_to\s*\(\s*KEEP\s*,\s*DISK_BYTES\s*\)', 'evict after every stored thumbnail and at startup', 2),
           (r'\bbounded\s*\(\s*\w+\s*,\s*MAX_BYTES\s*\)', 'download at most MAX_BYTES per thumbnail'))),
    Cache('crates/youtfast-youtube/src/innertube.rs', ('RssCache',),
          'one RSS answer per subscribed channel id, refreshed after RSS_TTL',
          evidence=((r'\.\s*insert\s*\(\s*channel\s*\.\s*id\s*,', 'key answers by the subscribed channel id'),
                    (r'<\s*RSS_TTL\b', 'refresh answers older than RSS_TTL'))),
    Cache('crates/youtfast-appearance/src/desktop_font.rs', ('FILES',),
          'leaked font bytes, one per distinct installed font file read',
          {'LARGEST_FILE': 32 * MIB},
          ((r'>\s*LARGEST_FILE\b', 'skip font files larger than LARGEST_FILE'),
           (r'\.\s*iter\s*\(\s*\)\s*\.\s*find\s*\(', 'reuse a file already read instead of keeping it twice'))),
    Cache('crates/youtfast-ui/src/palette.rs', ('PaletteCache',),
          'command palette items rebuilt whole when their key changes',
          evidence=((r'\.\s*candidates\s*=', 'replace the candidates instead of growing them'),),
          forbid=((r'\.\s*candidates\s*\.\s*(?:push|extend|insert|append)\s*\(', 'grow the candidates in place'),)),
    Cache('crates/youtfast-ui/src/watch/heights.rs', ('CommentHeightsCache',),
          'measured comment heights, oldest evicted unless visited this pass',
          {'COMMENT_HEIGHT_LIMIT': 2_048},
          ((LEN + r'>=\s*COMMENT_HEIGHT_LIMIT\b', 'check the capacity before insertion'),
           (r'\.order\.pop_front\(\)', 'evict the oldest key'),
           (r'\.entries\.remove\(&oldest\)', 'drop the corresponding measurement'))),
)


def split_top(code, start, end):
    """(offset, text) of each comma-separated item between start and end."""
    items, depth, begin = [], 0, start
    for index in range(start, end):
        char = code[index]
        if char in '([{<':
            depth += 1
        elif char in ')]}' or (char == '>' and code[index - 1] != '-'):
            depth -= 1
        elif char == ',' and depth == 0:
            items.append((begin, code[begin:index]))
            begin = index + 1
    items.append((begin, code[begin:end]))
    return [(offset + len(item) - len(item.lstrip()), item.strip()) for offset, item in items if item.strip()]


def deserialized(code, start):
    """Whether the item at `start` derives Deserialize: a decoded document, not a cache."""
    head = max(code.rfind(';', 0, start), code.rfind('}', 0, start), code.rfind('{', 0, start))
    return re.search(r'\bDeserialize\b', code[head + 1:start]) is not None


def _struct_body(code, start):
    """Offset of the `{` or `(` starting a struct body after its name, skipping generics/where."""
    pos = start
    while pos < len(code) and code[pos].isspace():
        pos += 1
    if pos < len(code) and code[pos] == '<':
        depth = 0
        for index in range(pos, len(code)):
            if code[index] == '<':
                depth += 1
            elif code[index] == '>' and code[index - 1] != '-':
                depth -= 1
                if not depth:
                    pos = index + 1
                    break
        while pos < len(code) and code[pos].isspace():
            pos += 1
    if pos < len(code) and code[pos] == '(':
        return pos
    boundary = item_boundary(code, pos)
    return boundary if boundary >= 0 and code[boundary] == '{' else -1


def candidates(code):
    """(offset, name, why) of every declaration that looks like an unbounded cache."""
    for match in re.finditer(r'\bstruct\s+(\w+)', code):
        body = _struct_body(code, match.end())
        if body < 0:
            continue
        end = matching(code, body)
        if deserialized(code, match.start()):
            continue
        inner = code[body + 1:end - 1]
        if CACHE_TYPE.search(match[1]) and GROWABLE.search(inner):
            yield match.start(1), match[1], 'a cache type holding a growable collection'
        if code[body] != '{':
            continue
        for offset, field in split_top(code, body + 1, end - 1):
            prefix = re.match(r'(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?', field).end()
            declared = re.match(r'(\w+)\s*:(.*)', field[prefix:], re.S)
            if declared and CACHE_FIELD.search(declared[1]) and GROWABLE.search(declared[2]):
                yield offset + prefix, declared[1], 'a cache field holding a growable collection'
    for match in re.finditer(r'\btype\s+(\w+)[^=;]*=([^;]*);', code):
        if CACHE_TYPE.search(match[1]) and GROWABLE.search(match[2]):
            yield match.start(1), match[1], 'a cache type holding a growable collection'
    for match in re.finditer(r'\bstatic\s+(?:mut\s+)?(\w+)\s*:([^=;]*)', code):
        if MUTABLE.search(match[2]) and GROWABLE.search(match[2]):
            yield match.start(1), match[1], 'process-wide mutable state holding a growable collection'


OPERATORS = {ast.Add: lambda a, b: a + b, ast.Sub: lambda a, b: a - b,
             ast.Mult: lambda a, b: a * b, ast.LShift: lambda a, b: a << b}


def evaluate(expression):
    """Value of a constant arithmetic expression (`32 * 1024 * 1024`), or None."""
    def value(node):
        if isinstance(node, ast.Constant) and type(node.value) in (int, float):
            return node.value
        if isinstance(node, ast.BinOp) and type(node.op) in OPERATORS:
            left, right = value(node.left), value(node.right)
            if left is not None and right is not None and not (isinstance(node.op, ast.LShift) and right > 64):
                return OPERATORS[type(node.op)](left, right)
        return None
    try:
        return value(ast.parse(expression.replace('_', '').strip(), mode='eval').body)
    except (SyntaxError, TypeError):
        return None


def registered(sources, files):
    for cache in CACHES:
        text = sources.get(cache.path)
        code = files.get(cache.path)
        if code is None:
            yield f'{cache.path}:1: the registered cache file is gone; move its CACHES entry in tools/cache_check.py'
            continue
        for name in cache.names:
            if not re.search(rf'\b(?:struct|static|type|const|enum)\s+{name}\b|\b{name}\s*:(?!:)', code):
                yield (f'{cache.path}:1: registered cache {name} is not declared here; '
                       'update its CACHES entry in tools/cache_check.py')
        anchor = re.search(rf'\b(?:struct|static|type)\s+{cache.names[0]}\b|\b{cache.names[0]}\s*:(?!:)', code)
        where = f'{cache.path}:{line(text, anchor.start()) if anchor else 1}'
        for name, ceiling in cache.limits.items():
            const = re.search(rf'\bconst\s+{name}\s*:\s*\w+\s*=\s*([^;]+);', code)
            value = const and evaluate(const[1])
            if not const:
                yield f'{where}: {cache.why}: bound {name} is missing; keep a named constant that limits it'
            elif value is None or value <= 0:
                yield (f'{cache.path}:{line(text, const.start())}: bound {name} must be a positive '
                       'literal expression the check can read')
            elif value > ceiling:
                yield (f'{cache.path}:{line(text, const.start())}: bound {name} = {value:g} exceeds its ceiling '
                       f'{ceiling:g}; justify the memory and raise it in tools/cache_check.py')
        for rule in cache.evidence:
            pattern, keeps, count = (*rule, 1)[:3]
            if len(re.findall(pattern, code)) < count:
                yield f'{where}: {cache.why}: the code must {keeps}'
        for pattern, grows in cache.forbid:
            for match in re.finditer(pattern, code):
                yield f'{cache.path}:{line(text, match.start())}: {cache.why}: must not {grows}'


def check(root, sources):
    files = {path: code for path, _, code in production_sources(sources)}
    yield from registered(sources, files)
    known = {(cache.path, name) for cache in CACHES for name in cache.names}
    for path, code in files.items():
        text = sources[path]
        for offset, name, why in candidates(code):
            if (path, name) not in known:
                yield (f'{path}:{line(text, offset)}: {name} is {why} with no registered bound; give it a size '
                       'limit and eviction, then add it to CACHES in tools/cache_check.py')
        for match in re.finditer(r'\bRecent\s*::\s*new\s*\(\s*([^)]*?)\s*\)', code):
            arg = match[1]
            if re.fullmatch(r'(?:\w+\s*::\s*)*[A-Z][A-Z0-9_]*', arg):
                continue
            if re.fullmatch(r'[\d_]+', arg):
                cap = int(arg.replace('_', ''))
                if 0 < cap <= RECENT_MAX_LITERAL:
                    continue
                yield (f'{path}:{line(text, match.start())}: util::Recent capacity {cap} must be in '
                       f'1..={RECENT_MAX_LITERAL} or a named constant registered in CACHES')
                continue
            yield (f'{path}:{line(text, match.start())}: util::Recent needs a fixed capacity; pass a named '
                   'constant or literal, not a computed one')
