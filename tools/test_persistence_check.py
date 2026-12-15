import unittest
from pathlib import Path

import persistence_check

PATHS = '''
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    write_atomic_inner(path, contents, true)
}

pub fn write_atomic_cache(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    write_atomic_inner(path, contents, false)
}

fn write_atomic_inner(path: &Path, contents: &[u8], sync: bool) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) { Ok(m) if !m.is_file() => return Err(other()), _ => {} }
    let temporary = name(WRITES.fetch_add(1, Ordering::Relaxed));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        if sync { file.sync_all()?; }
        std::fs::rename(&temporary, path)?;
        if sync { sync_parent(path)?; }
        Ok(())
    })();
    if written.is_err() { let _ = std::fs::remove_file(&temporary); }
    written
}

fn sync_parent(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path.parent().unwrap())?.sync_all()
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

impl Dirs {
    pub fn export_path(&self, selected: &Path) -> Result<PathBuf, &'static str> {
        for managed in [self.library(), self.settings(), self.downloads()] {}
        Ok(selected.into())
    }
}

#[cfg(test)]
mod tests {
    fn fixture() { std::fs::write("x", b"raw writes are fine in tests").unwrap(); }
}
'''

INSTALL = '''
fn prepare_adjacent_file(source: &Path, destination: &Path) -> std::io::Result<PathBuf> {
    std::fs::symlink_metadata(destination)?;
    let written = (|| {
        options.write(true).create_new(true);
        file.sync_all()?;
        Ok(())
    })();
    if written.is_err() { let _ = std::fs::remove_file(&tmp); }
    written.map(|()| tmp)
}

fn replace_prepared_file(prepared: &Path, destination: &Path) -> std::io::Result<()> {
    if prepared.parent() != destination.parent() { return Err(other()); }
    std::fs::rename(prepared, destination)?;
    sync_parent(destination)
}
'''

BACKEND = '''

#[derive(Default)]
struct SaveGate(std::sync::Mutex<bool>);

impl SaveGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> { self.0.lock().unwrap() }

    fn write(&self, final_save: bool, save: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
        let mut closed = self.lock();
        if *closed {
            return Ok(());
        }
        *closed = final_save;
        save()
    }
}

impl Writers {
    fn subscribe(backend: &Backend) -> Self {
        Self {
            library_snapshots: backend.library_saves.subscribe(),
            settings_snapshots: backend.settings_saves.subscribe(),
            downloads_snapshots: backend.downloads_saves.subscribe(),
            library_gate: backend.library_gate.clone(),
            settings_gate: backend.settings_gate.clone(),
            downloads_gate: backend.downloads_gate.clone(),
        }
    }

    fn spawn(context: Context) {
        tokio::spawn(writer(context.clone(), "library", context.dirs.library(), library_snapshots,
                            writer_library_gate, Library::save));
        tokio::spawn(writer(context.clone(), "settings", context.dirs.settings(), settings_snapshots,
                            writer_settings_gate, Settings::save));
        tokio::spawn(writer(context.clone(), "downloads", context.dirs.downloads(), downloads_snapshots,
                            writer_downloads_gate, Downloads::save));
    }

}

impl Backend {
    pub fn save_final(&self, library: &Library, settings: &Settings, dirs: &Dirs) {
        let _ = self
            .library_gate
            .write(true, || library.save(&dirs.library()));
        let _ = self.settings_gate.write(true, || settings.save(&dirs.settings()));
    }

    pub fn save_account_reservation(&self, library: &Library, dirs: &Dirs) -> std::io::Result<()> {
        let closed = self.library_gate.lock();
        if *closed {
            return Err(std::io::Error::other("library is closed"));
        }
        library.save(&dirs.library())?;
        Ok(())
    }

    pub fn save_downloads_final(&self, downloads: &Downloads, dirs: &Dirs) {
        let _ = self.downloads_gate.write(true, || downloads.save(&dirs.downloads()));
    }

    fn load(dirs: &Dirs) -> Library {
        let _ = dirs.export_path(&dirs.library());
        Library::load(&dirs.library()).unwrap()
    }
}

async fn writer<T: Clone + Send + Sync + 'static>(
    context: Context,
    what: &'static str,
    path: PathBuf,
    mut snapshots: watch::Receiver<PendingWrite<T>>,
    gate: Arc<SaveGate>,
    save: fn(&T, &Path) -> std::io::Result<()>,
) {
    tokio::task::spawn_blocking(move || {
        gate.write(false, || {
            if latest.borrow().save_seq == seq {
                save(&value, &path)?;
            }
            Ok(())
        })
    });
}

async fn export(context: Context, path: PathBuf, json: String) {
    tokio::task::spawn_blocking(move || {
        let path = dirs.export_path(&path)?;
        paths::write_atomic(&path, json.as_bytes())
    });
}
'''

TEST_SUPPORT = 'fn reset(dirs: &Dirs) { library.save(&dirs.library()).unwrap(); std::fs::write("x", "y"); }'


def model(name):
    return f'impl {name} {{\n    pub fn save(&self, path: &Path) -> std::io::Result<()> {{\n' \
           f'        crate::paths::save_json(path, self)\n    }}\n}}\n'


def tree():
    return {
        persistence_check.PATHS: PATHS,
        persistence_check.INSTALL: INSTALL,
        'crates/youtfast-backend/src/lib.rs': '#[cfg(test)]\npub(crate) mod test_support;',
        persistence_check.BACKEND: BACKEND,
        persistence_check.RUNTIME: '''
            let writers = Writers::subscribe(&backend);
            std::thread::Builder::new().spawn(move || { writers.spawn(&context); });
        ''',
        'crates/youtfast-backend/src/test_support.rs': TEST_SUPPORT,
        'crates/youtfast-storage/src/library.rs': model('Library'),
        'crates/youtfast-storage/src/settings.rs': model('Settings'),
        'crates/youtfast-storage/src/downloads.rs': model('Downloads'),
        'crates/youtfast-storage/src/recommendations.rs':
            'pub fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {\n'
            '    crate::paths::write_atomic_cache(path, bytes)\n}\n',
        'crates/youtfast-app/tests/flows.rs': 'fn x() { std::fs::write("a", "b").unwrap(); }',
    }


def edit(path, old, new):
    sources = tree()
    assert old in sources[path], old
    sources[path] = sources[path].replace(old, new, 1)
    return list(persistence_check.check(Path('.'), sources))


class PersistenceCheckTests(unittest.TestCase):
    def assertReports(self, diagnostics, *fragments):
        self.assertTrue(diagnostics, 'expected a diagnostic')
        for fragment in fragments:
            self.assertTrue(any(fragment in d for d in diagnostics), (fragment, diagnostics))

    def test_the_guarded_tree_passes_and_test_code_is_ignored(self):
        self.assertEqual(list(persistence_check.check(Path('.'), tree())), [])

    def test_atomic_writer_must_sync_before_renaming(self):
        self.assertReports(edit(persistence_check.PATHS, 'if sync { file.sync_all()?; }\n', ''),
                           'paths.rs:10: write_atomic_inner must sync the data before the rename')
        moved = edit(persistence_check.PATHS, '        if sync { file.sync_all()?; }\n        std::fs::rename(&temporary, path)?;',
                     '        std::fs::rename(&temporary, path)?;\n        if sync { file.sync_all()?; }')
        self.assertReports(moved, 'in this order')

    def test_atomic_writer_keeps_private_mode_and_cleanup(self):
        self.assertReports(edit(persistence_check.PATHS, '0o600', '0o644'), 'readable only by their owner')
        self.assertReports(edit(persistence_check.PATHS, 'let _ = std::fs::remove_file(&temporary);', ''),
                           'remove the temporary file')

    def test_durable_write_atomic_cannot_drop_fsync(self):
        diagnostics = edit(persistence_check.PATHS, 'contents, true)', 'contents, false)')
        self.assertReports(diagnostics, 'paths.rs:2: write_atomic must sync durable writes')

    def test_model_save_must_use_save_json(self):
        path = 'crates/youtfast-storage/src/settings.rs'
        diagnostics = edit(path, 'crate::paths::save_json(path, self)', 'crate::paths::write_atomic_cache(path, b"")')
        self.assertReports(diagnostics, 'Settings::save must write through paths::save_json',
                           'settings.rs:3: write_atomic_cache skips fsync')

    def test_raw_production_writes_are_reported_with_their_line(self):
        path = 'crates/youtfast-ui/src/lib.rs'
        sources = tree()
        sources[path] = 'fn a() {}\nfn b() { let f = std::fs::File::create(p); }\nfn c() { o.truncate(true); }\n'
        diagnostics = list(persistence_check.check(Path('.'), sources))
        self.assertReports(diagnostics, f'{path}:2: raw file write', f'{path}:3: raw file write')
        sources[path] = 'fn a() { let s = "std::fs::write(p, b)"; } // fs::write(p, b)\n'
        self.assertEqual(list(persistence_check.check(Path('.'), sources)), [])

    def test_managed_write_outside_any_gate_is_reported(self):
        diagnostics = edit(persistence_check.BACKEND, '''        let closed = self.library_gate.lock();
        if *closed {
            return Err(std::io::Error::other("library is closed"));
        }
''', '')
        self.assertReports(diagnostics, 'persistence.rs:51: a write to the library file bypasses its SaveGate')

    def test_lock_without_closed_check_does_not_count_as_gated(self):
        diagnostics = edit(persistence_check.BACKEND, '''        if *closed {
            return Err(std::io::Error::other("library is closed"));
        }
''', '')
        self.assertReports(diagnostics, 'bypasses its SaveGate')

    def test_managed_write_inside_another_files_gate_is_reported(self):
        diagnostics = edit(persistence_check.BACKEND, 'self.settings_gate.write(true, || settings',
                           'self.library_gate.write(true, || settings')
        self.assertReports(diagnostics, 'runs inside library_gate, not settings_gate',
                           'no final save closes settings_gate')

    def test_only_final_saves_close_a_gate(self):
        diagnostics = edit(persistence_check.BACKEND, 'gate.write(false, || {', 'gate.write(true, || {')
        self.assertReports(diagnostics, 'writer must call save() inside gate.write(false')
        early = edit(persistence_check.BACKEND, 'let _ = dirs.export_path(&dirs.library());',
                     'let _ = self.library_gate.write(true, || Ok(()));')
        self.assertReports(early, 'only a *final* save may close library_gate')

    def test_writers_must_subscribe_before_the_runtime_thread_starts(self):
        self.assertReports(edit(persistence_check.RUNTIME, 'writers.spawn(&context);', ''),
                           'subscribe writers before starting')
        self.assertReports(edit(persistence_check.BACKEND, 'backend.settings_gate.clone()',
                                'backend.library_gate.clone()'), 'connect settings_gate')
        self.assertReports(edit(persistence_check.BACKEND, 'backend.library_saves.subscribe()',
                                'backend.downloads_saves.subscribe()'), 'connect library_snapshots')

    def test_save_gate_must_skip_saves_after_closing(self):
        diagnostics = edit(persistence_check.BACKEND, '''        if *closed {
            return Ok(());
        }
        *closed''', '        *closed')
        self.assertReports(diagnostics, 'SaveGate::write must lock, skip saves once closed')

    def test_writer_must_save_inside_the_gate_and_recheck_the_sequence(self):
        self.assertReports(edit(persistence_check.BACKEND, 'if latest.borrow().save_seq == seq {', 'if true {'),
                           'recheck save_seq')
        outside = edit(persistence_check.BACKEND, '        gate.write(false, || {\n',
                       '        save(&value, &path);\n        gate.write(false, || {\n')
        self.assertReports(outside, 'writer must call save() inside gate.write(false')

    def test_writer_tasks_wire_each_file_to_its_own_gate_and_model(self):
        swapped = edit(persistence_check.BACKEND, 'writer_settings_gate, Settings::save', 'writer_library_gate, Settings::save')
        self.assertReports(swapped, 'the settings writer must share settings_gate')
        model = edit(persistence_check.BACKEND, 'writer_downloads_gate, Downloads::save', 'writer_downloads_gate, Library::save')
        self.assertReports(model, 'the downloads writer must save with Downloads::save')
        missing = edit(persistence_check.BACKEND, '''        tokio::spawn(writer(context.clone(), "downloads", context.dirs.downloads(), downloads_snapshots,
                            writer_downloads_gate, Downloads::save));
''', '')
        self.assertReports(missing, 'no writer task saves the downloads file')

    def test_exports_must_resolve_the_destination_first(self):
        diagnostics = edit(persistence_check.BACKEND, 'let path = dirs.export_path(&path)?;\n', '')
        self.assertReports(diagnostics, 'write_atomic outside youtfast-storage is for user-chosen exports')
        self.assertReports(edit(persistence_check.PATHS, 'self.downloads()', 'self.data()'),
                           'export_path must refuse the managed downloads file')

    def test_cache_writer_is_limited_to_disposable_files(self):
        sources = tree()
        sources['crates/youtfast-backend/src/sync.rs'] = 'fn f() { paths::write_atomic_cache(&p, b"") }'
        self.assertReports(list(persistence_check.check(Path('.'), sources)), 'sync.rs:1: write_atomic_cache skips fsync')

    def test_missing_guarded_function_is_reported(self):
        self.assertReports(edit(persistence_check.INSTALL, 'fn replace_prepared_file', 'fn replace_file'),
                           'atomic writer fn replace_prepared_file is missing')

    def test_create_new_write_true_desktop_scope_and_cross_file_gate_close_are_reported(self):
        sources = tree()
        sources['crates/youtfast-desktop/src/instance.rs'] = (
            'fn a() { let _ = std::fs::File::create_new(p); }\n'
            'fn b() { let _ = std::fs::OpenOptions::new().write(true).open(p); }\n'
        )
        sources['crates/youtfast-desktop/src/diagnostics.rs'] = (
            'fn rotate() { let _ = std::fs::OpenOptions::new().write(true).open(p); }\n'
        )
        sources['crates/youtfast-backend/src/extra.rs'] = (
            'fn oops(backend: &Backend) { let _ = backend.library_gate.write(true, || Ok(())); }\n'
        )
        diagnostics = list(persistence_check.check(Path('.'), sources))
        self.assertReports(diagnostics,
                           'instance.rs:1: raw file write',
                           'instance.rs:2: raw file write',
                           'extra.rs:1: only a *final* save may close library_gate')
        self.assertFalse(any('diagnostics.rs' in d for d in diagnostics), diagnostics)


if __name__ == '__main__':
    unittest.main()
