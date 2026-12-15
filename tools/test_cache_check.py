import unittest
from pathlib import Path
from unittest import mock

import cache_check
from cache_check import Cache

LRU = 'crates/youtfast-app/src/lru.rs'
SOURCE = '''
/// Bounded.
pub const LRU_LIMIT: usize = 4 * 1_024;

pub struct ThingCache {
    entries: HashMap<String, u8>,
    order: VecDeque<String>,
}

impl ThingCache {
    fn insert(&mut self, key: String) {
        self.order.push_back(key);
        while self.order.len() > LRU_LIMIT {
            self.order.pop_front();
        }
    }
}
'''
REGISTRY = (Cache(LRU, ('ThingCache',), 'things by key', {'LRU_LIMIT': 4096},
                  ((r'\.len\(\)\s*>\s*LRU_LIMIT', 'compare its length with LRU_LIMIT'),
                   (r'\.pop_front\(\)', 'evict the oldest entry')),
                  ((r'\.order\.clear\(\)', 'forget eviction order'),)),)


def run(sources):
    with mock.patch.object(cache_check, 'CACHES', REGISTRY):
        return list(cache_check.check(Path('.'), sources))


class CacheCheckTests(unittest.TestCase):
    def test_registered_bounded_cache_passes(self):
        self.assertEqual(run({LRU: SOURCE}), [])

    def test_bound_above_its_ceiling_is_reported(self):
        diagnostics = run({LRU: SOURCE.replace('4 * 1_024', '8 * 1_024')})
        self.assertEqual(diagnostics, [f'{LRU}:3: bound LRU_LIMIT = 8192 exceeds its ceiling 4096; '
                                       'justify the memory and raise it in tools/cache_check.py'])

    def test_bound_that_cannot_be_read_or_is_missing_is_reported(self):
        computed = run({LRU: SOURCE.replace('4 * 1_024', 'usize::MAX')})
        self.assertEqual(len(computed), 1)
        self.assertIn('must be a positive literal expression', computed[0])
        missing = run({LRU: SOURCE.replace('LRU_LIMIT: usize', 'OTHER: usize')})
        self.assertIn(f'{LRU}:5: things by key: bound LRU_LIMIT is missing', missing[0])

    def test_dropping_eviction_is_reported(self):
        diagnostics = run({LRU: SOURCE.replace('self.order.pop_front();', '')})
        self.assertEqual(diagnostics, [f'{LRU}:5: things by key: the code must evict the oldest entry'])

    def test_evidence_in_comments_strings_or_tests_does_not_count(self):
        hidden = SOURCE.replace('self.order.pop_front();', '// self.order.pop_front();\n'
                                '            let _ = "self.order.pop_front()";')
        hidden += '#[cfg(test)]\nmod tests {\n    fn t(c: &mut VecDeque<u8>) { c.pop_front(); }\n}\n'
        self.assertEqual(len(run({LRU: hidden})), 1)

    def test_forbidden_growth_is_reported_at_its_line(self):
        diagnostics = run({LRU: SOURCE + 'fn reset(c: &mut ThingCache) { c.order.clear(); }\n'})
        self.assertEqual(diagnostics, [f'{LRU}:18: things by key: must not forget eviction order'])

    def test_renamed_or_moved_cache_is_reported(self):
        renamed = run({LRU: SOURCE.replace('ThingCache', 'ItemCache')})
        self.assertTrue(any('registered cache ThingCache is not declared here' in d for d in renamed))
        self.assertTrue(any('ItemCache is a cache type holding a growable collection' in d for d in renamed))
        self.assertEqual(run({}), [f'{LRU}:1: the registered cache file is gone; '
                                   'move its CACHES entry in tools/cache_check.py'])

    def test_unregistered_cache_candidates_are_reported(self):
        path = 'crates/youtfast-ui/src/views.rs'
        source = '''pub struct RowCache(Mutex<HashMap<Id, f32>>);
struct View {
    pub(crate) height_cache: RefCell<BTreeMap<Id, f32>>,
    #[doc(hidden)]
    caches: Vec<u8>,
}
pub type FeedCache = Mutex<HashMap<String, Vec<Video>>>;
static SEEN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
thread_local! {
    static MEMO: RefCell<Vec<u8>> = RefCell::new(Vec::new());
}
'''
        diagnostics = run({LRU: SOURCE, path: source})
        self.assertEqual([d.split(' is ')[0] for d in diagnostics],
                         [f'{path}:1: RowCache', f'{path}:3: height_cache', f'{path}:5: caches',
                          f'{path}:7: FeedCache', f'{path}:8: SEEN', f'{path}:10: MEMO'])

    def test_non_growing_or_decoded_state_is_not_a_candidate(self):
        path = 'crates/youtfast-app/src/state.rs'
        source = '''struct CachedStreams { urls: Vec<String> }
struct ListingCaches { feed: Option<Indices> }
struct Player { cached_until: f64, theme_cache: Option<Theme>, cache_mode: Mode }
#[derive(Deserialize)]
struct Profile { info_cache: BTreeMap<String, Value> }
#[derive(Serialize, Deserialize)]
pub struct SnapshotCache { pages: Vec<Page> }
static FILES: OnceLock<Vec<String>> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());
fn local() { let cache: HashMap<u8, u8> = HashMap::new(); }
#[cfg(test)]
struct TestCache(Mutex<Vec<u8>>);
'''
        self.assertEqual(run({LRU: SOURCE, path: source}), [])

    def test_external_test_modules_are_skipped(self):
        sources = {LRU: SOURCE, 'crates/youtfast-backend/src/lib.rs': '#[cfg(test)]\npub(crate) mod test_support;\n',
                   'crates/youtfast-backend/src/test_support.rs': 'struct FakeCache(Vec<u8>);',
                   'crates/youtfast-backend/tests/api.rs': 'struct ApiCache(Vec<u8>);'}
        self.assertEqual(run(sources), [])

    def test_recent_needs_a_fixed_capacity(self):
        path = 'crates/youtfast-app/src/accounts.rs'
        source = (
            'fn a() { Recent::new(DETAILS_KEPT); Recent::new(super::DETAILS_KEPT); Recent::new(16); }\n'
            'fn b() { util::Recent::new(n * 2); }\n'
            'fn c() { Recent::new(0); Recent::new(50_000); }\n'
        )
        diagnostics = run({LRU: SOURCE, path: source})
        self.assertEqual(len(diagnostics), 3, diagnostics)
        self.assertTrue(diagnostics[0].startswith(f'{path}:2: util::Recent needs a fixed capacity'))
        self.assertIn('capacity 0 must be in', diagnostics[1])
        self.assertIn('capacity 50000 must be in', diagnostics[2])

    def test_cache_struct_with_fn_trait_where_clause_is_detected(self):
        path = 'crates/youtfast-ui/src/views.rs'
        source = 'struct HookCache<F> where F: Fn() -> usize {\n    entries: HashMap<String, F>,\n}\n'
        diagnostics = run({LRU: SOURCE, path: source})
        self.assertEqual(len(diagnostics), 1, diagnostics)
        self.assertTrue(diagnostics[0].startswith(f'{path}:1: HookCache is a cache type'))

    def test_evaluate_reads_only_literal_arithmetic(self):
        self.assertEqual(cache_check.evaluate('128 * 1024 * 1024'), 128 * 1024 * 1024)
        self.assertEqual(cache_check.evaluate('60.0'), 60.0)
        self.assertEqual(cache_check.evaluate('1 << 20'), 1 << 20)
        self.assertIsNone(cache_check.evaluate('Duration::from_secs(5)'))
        self.assertIsNone(cache_check.evaluate('__import__("os")'))
        self.assertIsNone(cache_check.evaluate('1 << 4096'))


if __name__ == '__main__':
    unittest.main()
