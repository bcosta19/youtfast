import tempfile
import unittest
from pathlib import Path

import boundaries_check
import dependency_check
import file_size_check
import manifest_check
import unsafe_check
from rust_scan import mask, production, test_only_paths

ROOT = Path(__file__).resolve().parents[1]


class WorkspaceChecks(unittest.TestCase):
    def test_target_specific_dependency_and_unsafe_lint_overrides(self):
        (ROOT / 'target').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=ROOT / 'target') as directory:
            root = Path(directory)
            (root / 'Cargo.toml').write_text('''
[workspace.package]
version = "1.0.0"
[workspace.dependencies]
foo = "1"
[workspace.lints.rust]
unsafe_code = "warn"
''')
            path = root / 'member/Cargo.toml'
            path.parent.mkdir()
            path.write_text('''
[package]
version.workspace = true
[target.'cfg(windows)'.build-dependencies]
foo = "2"
''')
            messages = list(manifest_check.check(root, [{'manifest_path': path, 'name': 'youtfast-demo'}]))
            self.assertTrue(any('unsafe_code' in m for m in messages))
            self.assertTrue(any('inherit [lints]' in m for m in messages))
            self.assertTrue(any('declare foo' in m for m in messages))

    def test_aliases_cannot_bypass_capability_rules(self):
        package = {'manifest_path': ROOT / 'crates/youtfast-ui/Cargo.toml', 'name': 'youtfast-ui',
                   'dependencies': [{'name': 'reqwest', 'rename': 'client', 'kind': None, 'req': '^1'}]}
        self.assertIn('reqwest', next(boundaries_check.check(ROOT, [package], {})))
        sources = {'crates/youtfast-ui/src/lib.rs': 'use client::Client;'}
        self.assertEqual(list(dependency_check.check(ROOT, [package], sources)), [])
        package['dependencies'].append({'name': 'reqwest', 'kind': None, 'req': '^2'})
        errors = list(dependency_check.check(ROOT, [package], sources))
        self.assertTrue(any('multiple aliases' in msg for msg in errors))
        self.assertTrue(any('unify' in msg for msg in errors))
        self.assertTrue(any(msg.startswith('warning:') for msg in errors))

    def test_serde_paths_count_as_uses_but_labels_and_comments_do_not(self):
        package = {'manifest_path': ROOT / 'crates/youtfast-storage/Cargo.toml',
                   'dependencies': [{'name': 'theme-reader', 'req': '^1'}]}
        path = 'crates/youtfast-storage/src/settings.rs'
        attr = '#[serde(default, deserialize_with = "theme_reader::read")]'
        self.assertEqual(list(dependency_check.check(ROOT, [package], {path: attr})), [])
        label = '// ' + attr + '\n#[serde(rename = "theme_reader::read")]'
        self.assertIn('no Rust reference', next(dependency_check.check(ROOT, [package], {path: label})))

    def test_mask_preserves_offsets_and_does_not_eat_lifetimes(self):
        text = '''/* ignore /* nested */ more */ fn f<'a>(s: &'a str) {
    let x = r##" } // unsafe "##; let ch = '}'; // ignored
    println!("https://example.org");
}
#[cfg(test)] mod tests { fn t() { let s = "}"; } }
#[test] fn example() { unsafe {} }
fn live() { unsafe {} }'''
        visible = production(text)
        self.assertIn('https://example.org', visible)
        self.assertNotIn('fn t()', visible)
        code = mask(visible)
        self.assertEqual(code.index('unsafe'), text.rindex('unsafe'))
        self.assertIn("&'a str", code)
        self.assertNotIn('nested', code)
        self.assertEqual(len(code), len(text))

    def test_unsafe_in_tests_or_after_allocator_is_not_exempt(self):
        sources = {unsafe_check.UI: '#[cfg(test)] mod bench;',
                   unsafe_check.BENCH: 'unsafe impl GlobalAlloc for Counting { unsafe fn alloc() {} }',
                   'crates/youtfast-core/src/lib.rs': '// unsafe\nconst MSG: &str = "unsafe";'}
        self.assertEqual(list(unsafe_check.check(ROOT, sources)), [])
        sources[unsafe_check.BENCH] += '\nunsafe fn misplaced() {}'
        sources[unsafe_check.UI] = 'mod bench; #[test] #[expect(unsafe_code)] fn bad() { unsafe {} }'
        messages = list(unsafe_check.check(ROOT, sources))
        self.assertTrue(any('bench.rs:2:' in m for m in messages))
        self.assertTrue(any('cfg(test)' in m for m in messages))
        self.assertTrue(any('weaken' in m for m in messages))

    def test_size_ratchet_thresholds_and_last_unterminated_line(self):
        def check(size, ceilings=None):
            return list(file_size_check.check(ROOT, {'mod.rs': 'x\n' * (size - 1) + 'x'}, ceilings or {}))
        self.assertEqual(check(800), [])
        self.assertTrue(check(801)[0].startswith('warning:'))
        self.assertTrue(check(1500)[0].startswith('warning:'))
        self.assertIn('exceed', check(1501)[0])
        limits = {'mod.rs': 1600}
        self.assertEqual(check(1600, limits), [])
        self.assertIn('exceed', check(1601, limits)[0])
        self.assertIn('lower ceiling', check(1599, limits)[0])
        self.assertIn('remove exception', check(1500, limits)[0])
        self.assertIn('obsolete', next(file_size_check.check(ROOT, {}, limits)))

    def test_production_handles_array_semicolons_combined_cfgs_and_stacked_test_mods(self):
        text = '''#[cfg(test)]
fn helper(buf: [u8; 4]) -> [u8; 2] { unsafe { [buf[0], buf[1]] } }
#[cfg(all(test, unix))]
const TEST_ONLY: [u8; 2] = [1, 2];
#[cfg(any(target_os = "linux", test))]
fn live_on_linux() { unsafe {} }
'''
        visible = production(text)
        self.assertNotIn('buf[0]', visible)
        self.assertNotIn('TEST_ONLY', visible)
        self.assertIn('live_on_linux', visible)
        self.assertEqual(production('#![cfg(test)]\nfn only_tests() { unsafe {} }\n').strip(), '')
        sources = {
            'crates/youtfast-app/src/lib.rs': '#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod helpers;\n',
            'crates/youtfast-app/src/helpers.rs': 'fn h() {}\n',
            'crates/youtfast-app/src/helpers/sub.rs': 'fn s() {}\n',
        }
        skipped = test_only_paths(sources)
        self.assertEqual(skipped, {'crates/youtfast-app/src/helpers.rs',
                                   'crates/youtfast-app/src/helpers/sub.rs'})

    def test_boundaries_cover_app_credentials_and_grouped_std_io(self):
        packages = [
            {'manifest_path': ROOT / 'crates/youtfast-app/Cargo.toml', 'name': 'youtfast-app',
             'dependencies': [{'name': 'tokio', 'kind': None, 'req': '^1'},
                              {'name': 'notify-rust', 'kind': None, 'req': '^4'}]},
            {'manifest_path': ROOT / 'crates/youtfast-desktop/Cargo.toml', 'name': 'youtfast-desktop',
             'dependencies': [{'name': 'keyring-core', 'kind': None, 'req': '^1'}]},
        ]
        sources = {'crates/youtfast-core/src/lib.rs': 'use std::{collections::HashMap, fs};\n'}
        errors = list(boundaries_check.check(ROOT, packages, sources))
        self.assertTrue(any('youtfast-app must not depend directly on tokio' in e for e in errors), errors)
        self.assertTrue(any('youtfast-app must not depend directly on notify-rust' in e for e in errors), errors)
        self.assertTrue(any('youtfast-desktop must not depend directly on keyring-core' in e for e in errors), errors)
        self.assertTrue(any('crates/youtfast-core/src/lib.rs:1:' in e for e in errors), errors)

    def test_standalone_test_module_reports_zero_production_lines(self):
        sources = {
            'crates/youtfast-ui/src/player.rs': '#[cfg(test)]\nmod tests;\n',
            'crates/youtfast-ui/src/player/tests.rs': 'fn t() {}\n' * 805,
        }
        warnings = list(file_size_check.check(ROOT, sources, {}))
        self.assertEqual(len(warnings), 1)
        self.assertIn('~0 nonblank production lines', warnings[0])
