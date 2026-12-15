import unittest
from pathlib import Path

import blocking_check

APP = "crates/youtfast-app/src/lib.rs"
VIEW = "crates/youtfast-ui/src/lib.rs"
STORAGE = "crates/youtfast-storage/src/paths.rs"


def run(**files):
    """Diagnostics for `files`, given as keyword `app`, `view`, `storage` or a path."""
    names = {"app": APP, "view": VIEW, "storage": STORAGE}
    sources = {names.get(key, key): text for key, text in files.items()}
    return list(blocking_check.check(Path("."), sources))


class DirectPrimitiveTests(unittest.TestCase):
    def test_a_child_process_on_the_interface_thread_is_reported_at_its_line(self):
        found = run(app="fn apply() {\n    let _ = std::process::Command::new(\"fc-match\").output();\n}\n")
        self.assertEqual(len(found), 1)
        self.assertTrue(found[0].startswith(f"{APP}:2: "), found[0])
        self.assertIn("child process", found[0])

    def test_network_files_sleeps_and_sync_dialogs_are_reported(self):
        found = run(app="""
fn a() { let _ = reqwest::blocking::get("https://example.com"); }
fn b() { let _ = std::fs::read_to_string("settings.json"); }
fn c() { std::thread::sleep(DELAY); }
fn d() { let _ = rfd::FileDialog::new().pick_file(); }
fn e(rx: Receiver<u8>) { let _ = rx.recv(); }
fn f() { let _ = runtime.block_on(task); }
""")
        self.assertEqual([d.split(":")[1] for d in found], ["2", "3", "4", "5", "6", "7"])

    def test_async_dialogs_try_recv_and_string_joins_pass(self):
        self.assertEqual(run(app="""
fn a() { let picked = rfd::AsyncFileDialog::new().pick_file(); send(Box::pin(picked)); }
fn b(rx: Receiver<u8>) { let _ = rx.try_recv(); }
fn c(parts: &[&str]) -> String { parts.join(", ") + &parts.join("") }
fn d(path: &Path) -> PathBuf { path.join("x") }
"""), [])

    def test_a_thread_join_is_reported_but_a_join_in_a_comment_or_string_is_not(self):
        found = run(app="// handle.join()\nfn a() { let s = \"h.join()\"; handle.join().unwrap(); }\n")
        self.assertEqual(len(found), 1)
        self.assertIn(f"{APP}:2:", found[0])

    def test_test_code_and_test_only_modules_are_skipped(self):
        self.assertEqual(run(
            view="#[cfg(test)]\nmod bench;\nmod watch;\n#[cfg(test)]\nmod tests {\n"
                 "    fn t() { std::fs::write(\"x\", \"\").unwrap(); }\n}\n",
            **{"crates/youtfast-ui/src/bench.rs": "fn b() { std::thread::sleep(D); }\n",
               "crates/youtfast-ui/src/bench/inner.rs": "fn b() { std::thread::sleep(D); }\n",
               "crates/youtfast-ui/src/watch.rs": "#[test]\nfn t() { std::thread::sleep(D); }\n"}), [])
        found = run(view="mod watch;\n",
                    **{"crates/youtfast-ui/src/watch.rs": "fn w() { std::thread::sleep(D); }\n"})
        self.assertEqual(len(found), 1)

    def test_file_queries_are_reported_in_the_views_only(self):
        source = "fn row(path: &Path) -> bool { path.exists() || path.is_file() }\n"
        self.assertEqual(len(run(view=source)), 2)
        self.assertEqual(run(app=source), [])

    def test_crates_off_the_interface_thread_are_not_scanned_directly(self):
        self.assertEqual(run(storage="pub fn save() { std::fs::write(\"x\", \"\").unwrap(); }\n",
                             **{"crates/youtfast-ui/tests/frame.rs": "fn t() { std::thread::sleep(D); }\n"}),
                         [])


class WorkerTests(unittest.TestCase):
    def test_work_handed_to_threads_runtimes_and_async_code_passes(self):
        self.assertEqual(run(app="""
fn report(ctx: Context) {
    std::thread::Builder::new().name("x".into()).spawn(move || {
        let _ = std::process::Command::new("fc-match").output();
        gather();
    });
    tokio::task::spawn_blocking(|| std::fs::read("x"));
    std::thread::spawn(worker);
    runtime.spawn(async move { tokio::time::sleep(D).await });
}
fn gather() { std::thread::sleep(D); }
fn worker() { let _ = rx.recv(); }
async fn later() { let _ = std::fs::read("x"); }
"""), [])

    def test_a_function_called_on_the_interface_thread_is_still_checked(self):
        found = run(app="""
fn spawn(program: &str) { let _ = std::process::Command::new(program).spawn(); }
fn apply() { spawn("xdg-open"); }
""")
        self.assertEqual(len(found), 1)
        self.assertIn(f"{APP}:2:", found[0])


class LowerCrateTests(unittest.TestCase):
    STORAGE = """
pub struct Dirs;
impl Dirs {
    pub fn new() -> Self { std::fs::create_dir_all("d").unwrap(); Dirs }
    pub fn save(&self) { std::fs::write("x", "").unwrap(); }
}
pub fn load_all() -> Vec<u8> { read_file() }
fn read_file() -> Vec<u8> { std::fs::read("x").unwrap() }
pub fn find() { std::thread::spawn(move || std::fs::read("x")); }
pub async fn load_session() { let _ = std::fs::read("x"); }
pub fn sanitize(x: u8) -> u8 { x }
"""

    def test_blocking_functions_of_lower_crates_are_followed_through_their_crate(self):
        found = run(storage=self.STORAGE, app="""
use youtfast_storage::paths;
fn apply() { let _ = paths::load_all(); }
fn other() { let _ = Dirs::new(); }
""")
        self.assertEqual([d.split(":")[1] for d in found], ["3", "4"])
        self.assertIn(f"`paths::load_all` ({STORAGE}) reads or writes files", found[0])
        self.assertIn("`Dirs::new`", found[1])

    def test_a_bare_call_counts_only_when_imported_from_the_blocking_module(self):
        self.assertEqual(len(run(storage=self.STORAGE, app="""
use youtfast_storage::paths::{load_all, sanitize};
fn apply() { load_all(); }
""")), 1)
        self.assertEqual(run(storage=self.STORAGE, app="""
fn load_all() {}
fn apply() { load_all(); }
"""), [])

    def test_non_blocking_worker_starting_async_and_method_functions_pass(self):
        self.assertEqual(run(storage=self.STORAGE, app="""
fn apply(dirs: &Dirs) {
    paths::find();
    let _ = paths::sanitize(1);
    let future = paths::load_session();
    Dirs::save(dirs);
    dirs.save();
}
"""), [])

    def test_app_startup_and_exit_may_block_but_other_app_functions_may_not(self):
        lifecycle = "crates/youtfast-app/src/lifecycle.rs"
        found = run(storage=self.STORAGE, **{
            lifecycle: """
impl App {
    pub fn new() -> Self { let dirs = Dirs::new(); App }
    fn reload(&mut self) { let dirs = Dirs::new(); }
}
""",
            "crates/youtfast-app/src/frame.rs": """
impl eframe::App for App {
    fn on_exit(&mut self) { paths::load_all(); }
}
"""})
        self.assertEqual(len(found), 1)
        self.assertIn(f"{lifecycle}:4:", found[0])

    def test_a_type_of_the_interface_crate_shadows_a_lower_namesake(self):
        self.assertEqual(run(storage=self.STORAGE, app="struct Dirs;\nimpl Dirs { fn new() -> Self { Dirs } }\n"
                                                       "fn apply() { let _ = Dirs::new(); }\n"), [])

    def test_array_signatures_and_return_impl_trait_are_parsed_correctly(self):
        found = run(
            storage="pub fn read_key(buf: [u8; 32]) { let _ = std::fs::read(\"k\"); }\n",
            app="use youtfast_storage::paths;\n"
                "impl App {\n"
                "    fn items(&self) -> impl Iterator<Item = usize> {\n"
                "        fn inner() { let _ = paths::read_key([0; 32]); }\n"
                "        std::iter::empty()\n"
                "    }\n"
                "}\n",
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("`paths::read_key`", found[0])
        fns = blocking_check.functions(
            "impl App { fn items(&self) -> impl Iterator<Item = usize> { fn inner() {} } }"
        )
        self.assertEqual([(f.name, f.owner) for f in fns], [("items", "App"), ("inner", "App")])

    def test_cross_crate_blocking_wrappers_are_propagated(self):
        found = run(
            storage="pub fn load() -> Vec<u8> { std::fs::read(\"x\").unwrap() }\n",
            **{
                "crates/youtfast-backend/src/cache.rs":
                    "use youtfast_storage::paths;\npub fn warm() -> Vec<u8> { paths::load() }\n",
                APP: "use youtfast_backend::cache;\nfn apply() { let _ = cache::warm(); }\n",
            },
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("`cache::warm`", found[0])

    def test_grouped_fs_imports_and_spaced_join_are_reported(self):
        found = run(app="use std::{fs::read_to_string, path::Path};\nfn f() { let _ = handle.join (); }\n")
        self.assertEqual([d.split(":")[1] for d in found], ["1", "2"])

    def test_missing_lifecycle_anchor_is_reported(self):
        lifecycle = "crates/youtfast-app/src/lifecycle.rs"
        found = run(**{lifecycle: "impl App { pub fn start() -> Self { App } }\n"})
        self.assertEqual(found, [f"{lifecycle}:1: lifecycle anchor `App::new` not found; update tools/blocking_check.py"])


if __name__ == "__main__":
    unittest.main()
