import tempfile
import unittest
from pathlib import Path

import youtube_format_check

API = "crates/youtfast-youtube/tests/youtube_api/main.rs"
PLAYER = "crates/youtfast-mpv/src/lib.rs"


def entry(number, tests="", fix="`parse` in `crates/youtfast-youtube/src/innertube/items.rs`.",
          old="- **Old format:** the old shape.", date="2026-10-19"):
    return f"""
### YT-{number}: something changed ({date})

- **Symptom:** an empty tab.
{old}
- **New format:** the new shape.
- **Fix:** {fix}
- **Tests:** {tests}
"""


def document(*entries):
    return ("# YouTube response formats\n\nIntro naming `src/client/x.rs` outside entries.\n\n"
            "## Known changes\n" + "".join(entries) +
            "\n## Adding an entry\n\n```markdown\n### YT-n: <what changed> (<date found>)\n```\n")


def test_fn(name, attribute="#[test]"):
    return f"\n{attribute}\nfn {name}() {{\n    assert!(true);\n}}\n"


class YoutubeFormatCheckTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        for path in ("crates/youtfast-youtube/src/innertube/items.rs", API, PLAYER):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text("")

    def tearDown(self):
        self.directory.cleanup()

    def check(self, doc, sources):
        (self.root / "docs").mkdir(exist_ok=True)
        (self.root / youtube_format_check.DOC).write_text(doc)
        return list(youtube_format_check.check(self.root, sources))

    def test_a_consistent_record_passes(self):
        doc = document(entry(1, "`yt1_reads_the_token`, `yt1_refuses_the_old_token`."),
                       entry(2, f"`yt2_retries_a_refused_stream` in `{PLAYER}`.",
                             old="- **Old format (refused):** the old shape."))
        sources = {
            API: "// YT-1: tokens\n" + test_fn("yt1_reads_the_token")
            + test_fn("yt1_refuses_the_old_token", "#[tokio::test]\n#[ignore]"),
            PLAYER: "#[cfg(test)]\nmod tests {" + test_fn("yt2_retries_a_refused_stream") + "}\n",
        }
        self.assertEqual(self.check(doc, sources), [])

    def test_a_missing_record_is_reported(self):
        self.assertEqual(len(list(youtube_format_check.check(self.root, {}))), 1)

    def test_numbers_must_follow_each_other_without_reuse(self):
        doc = document(entry(1, "`yt1_a`"), entry(3, "`yt3_a`"), entry(3, "`yt3_b`"))
        sources = {API: test_fn("yt1_a") + test_fn("yt3_a") + test_fn("yt3_b")}
        errors = self.check(doc, sources)
        self.assertTrue(any("YT-3 follows YT-1" in error for error in errors), errors)
        self.assertTrue(any("YT-3 is used twice" in error for error in errors), errors)

    def test_a_heading_without_number_or_date_is_reported(self):
        doc = document(entry(1, "`yt1_a`").replace(" (2026-10-19)", ""))
        errors = self.check(doc, {API: test_fn("yt1_a")})
        self.assertTrue(any("does not follow" in error for error in errors), errors)

    def test_a_missing_field_is_reported_at_its_entry(self):
        doc = document(entry(1, "`yt1_a`", old=""))
        errors = self.check(doc, {API: test_fn("yt1_a")})
        self.assertEqual(len(errors), 1)
        self.assertIn("'**Old format:**'", errors[0])
        self.assertTrue(errors[0].startswith(f"{youtube_format_check.DOC}:7:"), errors)

    def test_an_entry_needs_a_named_test(self):
        errors = self.check(document(entry(1, "none yet.")), {})
        self.assertTrue(any("names no `yt1_…`" in error for error in errors), errors)

    def test_a_listed_test_must_be_a_test_function(self):
        doc = document(entry(1, "`yt1_gone`, `yt1_helper`, `yt1_commented`"))
        sources = {API: "fn yt1_helper() {}\n// #[test]\n// fn yt1_commented() {}\n"
                   "const NAME: &str = \"fn yt1_gone\";\n"}
        errors = self.check(doc, sources)
        self.assertTrue(any("`yt1_gone` does not exist" in error for error in errors), errors)
        self.assertTrue(any("`yt1_helper` is not a #[test]" in error for error in errors), errors)
        self.assertTrue(any("`yt1_commented` does not exist" in error for error in errors), errors)

    def test_a_test_listed_under_another_number_is_reported(self):
        doc = document(entry(1, "`yt1_a`, `yt2_b`"), entry(2, "`yt2_b`"))
        errors = self.check(doc, {API: test_fn("yt1_a") + test_fn("yt2_b")})
        self.assertEqual(len(errors), 1)
        self.assertIn("`yt2_b` is listed under YT-1", errors[0])

    def test_an_unlisted_regression_test_is_reported_at_its_source(self):
        doc = document(entry(1, "`yt1_a`"))
        sources = {API: test_fn("yt1_a") + test_fn("yt1_unlisted") + test_fn("yt7_orphan")}
        errors = self.check(doc, sources)
        self.assertIn(f"{API}:8: `yt1_unlisted` is not listed under YT-1", "\n".join(errors))
        self.assertTrue(any("`yt7_orphan` has no YT-7 entry" in error for error in errors), errors)

    def test_a_test_outside_the_documented_files_is_reported(self):
        doc = document(entry(1, "`yt1_a`"), entry(2, "`yt2_b` in `crates/youtfast-youtube/src/innertube/`."))
        sources = {PLAYER: test_fn("yt1_a"), API: test_fn("yt2_b")}
        errors = self.check(doc, sources)
        self.assertEqual(len(errors), 2, errors)
        self.assertIn(f"`yt1_a` is in {PLAYER}", errors[0])
        self.assertIn(f"`yt2_b` is in {API}", errors[1])

    def test_a_unit_test_in_an_innertube_module_needs_no_path(self):
        doc = document(entry(1, "`yt1_a`"))
        sources = {"crates/youtfast-youtube/src/innertube/items.rs": test_fn("yt1_a")}
        self.assertEqual(self.check(doc, sources), [])

    def test_a_test_in_a_youtube_api_submodule_needs_no_path(self):
        doc = document(entry(1, "`yt1_a`"))
        sources = {"crates/youtfast-youtube/tests/youtube_api/lockups.rs": test_fn("yt1_a")}
        self.assertEqual(self.check(doc, sources), [])

    def test_a_named_crate_path_must_exist(self):
        doc = document(entry(1, "`yt1_a`", fix="`parse` in `crates/youtfast-youtube/src/innertube/gone.rs`."))
        errors = self.check(doc, {API: test_fn("yt1_a")})
        self.assertEqual(len(errors), 1)
        self.assertIn("gone.rs, which does not exist", errors[0])

    def test_a_path_outside_crates_is_accepted_only_as_the_forks(self):
        forked = document(entry(1, "`yt1_a`", fix="`order_ctoken` in the fork's `src/client/channel.rs`."))
        self.assertEqual(self.check(forked, {API: test_fn("yt1_a")}), [])
        bare = document(entry(1, "`yt1_a`", fix="`order_ctoken` in `src/innertube/channel.rs`."))
        errors = self.check(bare, {API: test_fn("yt1_a")})
        self.assertEqual(len(errors), 1)
        self.assertIn("outside crates/", errors[0])

    def test_a_mention_of_an_unrecorded_change_is_reported(self):
        doc = document(entry(1, "`yt1_a`"))
        sources = {API: test_fn("yt1_a"), PLAYER: "/// Retries a refused stream (YT-12).\nfn a() {}\n"}
        self.assertEqual(self.check(doc, sources),
                         [f"{PLAYER}:1: mentions YT-12, which {youtube_format_check.DOC} does not record; "
                          "add the entry or fix the number"])

    def test_an_outline_in_a_code_fence_is_not_an_entry(self):
        fence = "\n```markdown\n### YT-9: <what changed> (<date found>)\n- **Tests:** `yt9_x`\n```\n"
        doc = document(entry(1, "`yt1_a`") + fence)
        self.assertEqual(self.check(doc, {API: test_fn("yt1_a")}), [])

    def test_a_missing_known_changes_section_is_reported(self):
        errors = self.check("# YouTube response formats\n\n## Overview\n", {})
        self.assertEqual(len(errors), 1)
        self.assertIn("missing '## Known changes' section", errors[0])


if __name__ == "__main__":
    unittest.main()
