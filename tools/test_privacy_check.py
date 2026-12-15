import unittest
from pathlib import Path

import privacy_check

FEATURE = "crates/youtfast-backend/src/feature.rs"


def check(code, path=FEATURE, **files):
    return list(privacy_check.check(Path("."), {path: code, **files}))


def body(statement):
    return check(f"fn f() {{\n    {statement}\n}}\n")


class SensitiveValueTests(unittest.TestCase):
    def test_sensitive_values_are_reported(self):
        for statement in ('log::warn!("signing in with {cookie}");',
                          'log::debug!("fetching {}", request_url);',
                          'log::info!("lounge {0}", self.token);',
                          'warn!("redirected to {}", error.url().unwrap());',
                          'eprintln!("{:?}", response.headers());',
                          'log::debug!("{v}", v = visitor_data);',
                          'log::info!(\n        "pairing {}",\n        pairing_secret\n    );'):
            with self.subTest(statement=statement):
                diagnostics = body(statement)
                self.assertEqual(len(diagnostics), 1)
                self.assertTrue(diagnostics[0].startswith(f"{FEATURE}:2: "))
                self.assertIn("session, a secret or a URL", diagnostics[0])

    def test_safe_summaries_and_neighbours_are_allowed(self):
        for statement in ('log::warn!("reading browser cookies failed");',
                          'log::info!("{} cookies imported", cookies.len());',
                          'log::debug!("host {}", url.host_str().unwrap_or_default());',
                          'log::debug!("next page {continuation_token}");',
                          'log::debug!("{}", redact_log(&url));',
                          'log::warn!("{}", privacy::safe_error(&error.url_text()));',
                          'log::info!("by {author}, {ctoken_count} pages, {authenticated}");',
                          'log::warn!("{{cookie}} placeholder text");',
                          'let urls = vec![url]; log::info!("{} videos", videos.len());'):
            with self.subTest(statement=statement):
                self.assertEqual(body(statement), [])

    def test_one_value_is_reported_once_per_statement(self):
        self.assertEqual(len(body('log::warn!("{cookie} {cookie:?}", cookie = cookie);')), 1)

    def test_bracket_delimiters_leading_colons_and_named_sensitive_keys_are_reported(self):
        for statement in ('log::error!["{cookie}"];',
                          'eprintln!{"{token}"};',
                          '::log::warn!("{cookie}");',
                          'log::info!("auth {cookie}", cookie = value);'):
            with self.subTest(statement=statement):
                self.assertEqual(len(body(statement)), 1)
        self.assertEqual(body('log::info!("auth {cookie}", cookie = redact_log(&value));'), [])
        self.assertEqual(body('log::info!("auth {cookie}", cookie = value.len());'), [])
        self.assertEqual(len(body('dbg![secret];')), 1)


class RawErrorTests(unittest.TestCase):
    def test_debug_or_alternate_errors_are_reported(self):
        for statement in ('log::warn!("request failed: {error:?}");',
                          'log::warn!("request failed: {:?}", err);',
                          'log::warn!("{} failed: {:#?}", what, &e);',
                          'log::error!("{1:?} {0}", what, io_error);',
                          'log::warn!("{error:#}");',
                          'log::error!("failed: {:?}", self.error);',
                          'log::warn!("failed: {:#}", err.as_ref());'):
            with self.subTest(statement=statement):
                diagnostics = body(statement)
                self.assertEqual(len(diagnostics), 1)
                self.assertIn("raw external error", diagnostics[0])

    def test_error_chains_are_reported(self):
        diagnostics = body('log::warn!("cause: {}", error.source().unwrap());')
        self.assertEqual(len(diagnostics), 1)
        self.assertIn("raw error chain", diagnostics[0])

    def test_display_and_debug_of_non_errors_are_allowed(self):
        for statement in ('log::warn!("loading {slot:?} failed: {error}");',
                          'log::warn!("mpv: {}", error);',
                          'log::info!("quality set to {quality:?}");',
                          'log::warn!(target: "youtfast::sync", "{:?} done", state);'):
            with self.subTest(statement=statement):
                self.assertEqual(body(statement), [])


class ScopeTests(unittest.TestCase):
    def test_dbg_is_reported_in_production(self):
        diagnostics = body("let x = dbg!(value);")
        self.assertEqual(len(diagnostics), 1)
        self.assertIn("dbg!", diagnostics[0])

    def test_tests_comments_build_scripts_and_test_modules_are_ignored(self):
        diagnostics = check("""
// log::warn!("{cookie}");
fn f() {
    #[cfg(test)]
    eprintln!("debug {error:?}");
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { dbg!(cookie); }
}
#[cfg(test)]
mod fake;
""", path="crates/youtfast-cast/src/lib.rs", **{
            "crates/youtfast-cast/src/fake.rs": 'fn f() { log::warn!("{cookie}"); }\n',
            "crates/youtfast-cast/tests/lounge.rs": 'fn f() { println!("{token}"); }\n',
            "crates/youtfast/build.rs": 'fn main() { println!("cargo:rerun-if-changed={path_url}"); }\n',
        })
        self.assertEqual(diagnostics, [])


class DebugTypeTests(unittest.TestCase):
    def test_debug_types_with_credentials_are_reported(self):
        diagnostics = check("""
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    #[serde(skip)]
    pub(crate) cookie: String,
}
""")
        self.assertEqual(diagnostics, [
            f"{FEATURE}:6: `Session` derives Debug with credential field `cookie`; "
            "implement Debug by hand and redact it"])

    def test_enum_struct_variants_are_checked(self):
        diagnostics = check("#[derive(Debug)]\nenum Command { Pair { pairing_psk: String }, Stop }\n")
        self.assertEqual(len(diagnostics), 1)
        self.assertIn("`pairing_psk`", diagnostics[0])

    def test_non_debug_types_cursors_and_tuples_are_allowed(self):
        self.assertEqual(check("""
#[derive(Clone)]
pub struct Client { cookie: Arc<RwLock<Option<String>>> }
#[derive(Debug)]
pub struct Details { pub comments_token: Option<String>, pub author: String }
#[derive(Debug)]
pub struct Wrapper(String);
#[derive(Debug, PartialEq)]
pub enum Error { Auth(AuthError), Http(String) }
"""), [])


if __name__ == "__main__":
    unittest.main()
