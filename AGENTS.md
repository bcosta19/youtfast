# YouTFast agent guide

YouTFast is a small native YouTube client: Rust, egui, and libmpv for
playback. Follow `CONTRIBUTING.md` for contributor policy and `RELEASING.md`
for release gates. This repository can be built without sibling checkouts.
`../spotifast` and `../zapfast`, when available, are convention references;
this guide and the repository's own contribution policy take precedence.

Anything that talks to YouTube can break when YouTube changes its responses:
read [docs/youtube-api-format.md](docs/youtube-api-format.md) before working
on it, and follow [YouTube response formats](#youtube-response-formats).

## Product boundaries

- Keep it a small native client. No browser engine, no telemetry, no hosted
  backend, no YouTFast-operated account system.
- Video goes through libmpv. Do not decode video in-process the way ZapFast's
  `src/video.rs` does: that path is CPU-only and tops out far below what
  YouTube serves (VP9/AV1, 4K, 60 fps, HDR).
- YouTube data/search goes through the in-tree InnerTube client
  (`crates/youtfast-youtube/src/innertube/`); playback extraction uses yt-dlp.
  Do not scrape YouTube's HTML or reimplement signature or n-parameter
  deobfuscation here; that belongs to an extractor library.
- The signed-in session (YouTube cookies) is the user's Google session.
  It lives only in the platform credential store (`crates/youtfast-storage/src/account.rs`)
  and in the InnerTube client's memory: never in a file, settings, the
  library, a cache, a log line or an error message. Credential-store
  errors are mapped to fixed messages, because their text can carry
  platform data.
- Do not read the user's browser cookies, library or history to debug.
  Hand the user the command and let them report back.
- Do not broaden a task into adjacent features or a general refactor.

## Architecture

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) is the map: how a frame runs,
what each crate holds and the invariants that hold across them. Read it, and
the section of each crate you change, before changing code, and keep it
current in the same PR.

The repository is a Cargo workspace: the root `Cargo.toml` holds the shared
package fields, dependency versions, profiles and patches, and each crate in
`crates/` inherits them (`.workspace = true`). From the bottom up:

| Crate | Holds |
|---|---|
| `youtfast-i18n` | the interface languages, their catalogs compiled from `assets/i18n` by its build script |
| `youtfast-mpv` | the player (libmpv), the only crate with FFI |
| `youtfast-appearance` | palette, icons, fonts, the desktop's theme and font settings |
| `youtfast-core` | the shared types (`model`), formatting helpers (`util`), YouTube link parsing (`links`) and the fixed messages external errors become (`privacy`); no IO |
| `youtfast-http` | public downloads without the session (thumbnails, DeArrow, SponsorBlock, the updater): pooled clients with Mozilla roots and bounded reads |
| `youtfast-storage` | what stays on this computer: library, settings, sessions (`account`), Takeout, file paths |
| `youtfast-desktop` | single instance, local logs and their redactor, release updater |
| `youtfast-logic` | pure decisions over video lists: new-upload alerts, history, local recommendations, video tabs, warm pool |
| `youtfast-youtube` | the network: InnerTube (`innertube`), yt-dlp (`ytdlp`), SponsorBlock, captions and storyboards (`extras`), the thumbnails' cache; the response-format tests (`tests/youtube_api/`) |
| `youtfast-cast` | casting to TVs: Google Cast, DIAL (`dial`) and YouTube's Lounge API (`lounge`) |
| `youtfast-backend` | the runtime thread; `protocol` is its `Command`s and `Event`s |
| `youtfast-app` | the state, the actions the views push (`Action`), the remote images (`images`), the desktop's media controls (`now_playing`) |
| `youtfast-ui` | the views; `frame` draws one frame |
| `youtfast` | the binary: the command line, the window's startup, the offline demo |

- A crate depends only on crates below it in ARCHITECTURE.md's rows. A new
  module goes in the crate that matches its job; if it needs a crate above
  it, it belongs higher up. The application never calls the views
  (`App::new` is handed `youtfast_ui::frame`).
- Only `youtfast-mpv` has `unsafe` code: the workspace denies `unsafe_code`
  everywhere else (the frame-cost benchmark's test-only allocator excepted).
- A dependency is declared once, in the root `[workspace.dependencies]` with
  the comment saying why; a crate lists it as `name.workspace = true`.
- Every crate's name starts with `youtfast`: the log redactor and the log
  filters recognise the application by that prefix of its log targets.

## Roadmap

See `ROADMAP.md` for pending work and `CHANGELOG.md` for implemented features.
InnerTube search, i18n, persistence and the offline demo are in the tree.
0.x releases target Linux x86_64, Windows x86_64 and macOS Apple
Silicon; candidate packaging is not completed interactive platform qualification.

## YouTube response formats

YouTube changes InnerTube's parameters and responses without notice. A change
either gets requests refused, or makes the parsers in
`crates/youtfast-youtube/src/innertube/` skip items silently, so a tab comes
back empty or a field takes another's value without any error. Unrecognised
item renderers in most listings are logged (`items::…`) to make that visible;
Home, playlist contents and comments are not covered.

- Before changing anything that builds requests to YouTube or reads its
  responses (`crates/youtfast-youtube/src/innertube*`, `crates/youtfast-backend/src/loading.rs`,
  `recommendations.rs` and `commands/`), and whenever a listing comes back empty, wrong or refused, read
  [docs/youtube-api-format.md](docs/youtube-api-format.md). Check the known
  changes (`YT-n`) first: a new symptom is often an old one in another place.
- Whenever a bug turns out to come from a YouTube format change, in the same
  PR as the fix:
  1. add a `YT-n` entry to `docs/youtube-api-format.md` (symptom, old
     format, new format, fix, tests);
  2. add regression tests named `ytn_…` under `crates/youtfast-youtube/tests/youtube_api/` (or in the
     module next to the reader when that target cannot reach it) that pass
     on the new format and fail on the old one. Prove the second part: put
     the old behaviour back for a moment and watch the test fail.
- The `youtube_api` integration target calls the in-tree parsers
  and token builders directly; unit tests next to a module cover what the
  integration test cannot reach. Keep the JSON trimmed and synthetic: no raw
  responses, real tokens of accounts, or personal data.
- Confirm a fix live, with a request to YouTube outside the app, before
  calling it done: recorded fixtures keep passing after YouTube changes.
  `cargo test -p youtfast-youtube -- --ignored` runs the live public checks
  (search, RSS, channel tabs, watch page, comments). Signed-in flows have no
  live test: they need a session, so verify them in the app and say so.

## Definition of done

- Add focused tests for changed behaviour (see `crates/youtfast-youtube/src/ytdlp.rs` and
  `crates/youtfast-core/src/util.rs`).
- A bug caused by a YouTube format change also gets its `YT-n` entry and
  regression tests ([YouTube response formats](#youtube-response-formats)).
- A change to a user-facing behaviour, option, requirement or install step
  updates the English docs, and any change to `README.md`,
  `docs/user-guide.md` or `docs/install.md` updates their translations
  ([Translated documentation](#translated-documentation)); changes to
  `docs/install.md` also update `website/install.html` (and `website/index.html`
  where applicable) and pass `python3 -m unittest discover -s tools -p 'test_site.py'`.
- Run the checks before finishing:

  ```sh
  python3 tools/guardrails.py
  python3 tools/guardrails.py --resolved-only
  cargo fmt --all --check
  cargo clippy --locked --all-targets --all-features -- -D warnings
  cargo test --locked --all-targets --all-features
  ```

- Report platform coverage honestly: say what was run and what was only
  compiled. Windows/macOS candidates bundle libmpv but still need interactive
  QA and matching native-source review. Windows' Credential Manager caps a
  secret at 2560 bytes, which a YouTube session can exceed.

## Translated documentation

`README.md`, `docs/user-guide.md` and `docs/install.md` are written in
English and translated by the agent, never by hand, into
`docs/i18n/<language>/` for the interface's languages: `pt-BR`, `es`, `fr`,
`de` and `it`. English is the source; the translations follow it.

- Every edit to one of those English files is made, in the same change, to
  its five translations: the same sections in the same order, the same
  tables, commands, code blocks and version numbers. Translate the prose
  only; never commands, code, file names, setting keys or product names.
- The interface's own words (menu entries, buttons, settings) are written as
  the app shows them in that language: take them from `assets/i18n/<language>.po`.
  A label with no translation there shows in English, so the document keeps
  it in English with a translated gloss in parentheses the first time.
- Relative links point from `docs/i18n/<language>/` (`../../../CHANGELOG.md`,
  `../../distribution.md`), links between translated documents stay in the
  same language (`user-guide.md#…`) and anchors use the translated headings.
- Each document carries the language switcher under its title; a new
  translated document or language goes into it in every file, and into
  `DOCS`/`LANGUAGES` in `packaging/test_docs_i18n.py`.
- `python3 -m unittest discover -s packaging -p 'test_*.py'` fails when a
  translation is missing, its sections differ from English, a link, anchor or
  language-switcher entry is broken, or the README badges drift from
  `Cargo.toml` / English. It cannot see a sentence left stale, so compare the
  changed English text with each translation.

## Disk use

Builds go through [mbx](https://mr-boxington.jdx.dev) for mise users, as in
the sibling apps (`mise trust` once per checkout). Never put build output or
large scratch files in `/tmp`.

## Reliability regression rules

- A backend session owns a fresh InnerTube `Client`. Authentication changes and
  account writes are ordered; events carry a session epoch. Authentication
  failure invalidates private events from the entire pending batch, including
  events preceding the failure. Device-local imports and thumbnails remain
  independent of the account. Account changes also dismiss open menus.
- `Backend::send` publishes library/settings snapshots directly to their watch
  channels. Writers and `save_final` share a `SaveGate`; the final write waits
  for earlier writes and seals the gate against later old snapshots. Never
  bypass that gate for exit saves.
- `load_json` returns a result: read errors or failed backups stop startup.
  Invalid JSON and UTF-8 are preserved before defaults become writable.
  Atomic writes reject non-regular targets and synchronize the parent
  directory on Unix. Regression fixtures belong under unique paths inside
  `target/`, never at `target` itself: mbx manages that symbolic link.
- Takeout parsing and merging run off the interface thread. Limits are 64 MiB,
  20,000 unique subscriptions and the latest 1,000 unique history entries.
  A merge must match `App::library_revision` or be rejected without replacing
  local changes or restoring cleared history.
- Thumbnail display and disk persistence share one download. Responses are
  limited to 4 MiB, 4096 pixels per side and four million pixels; the disk cache
  is limited to 2,000 files and 128 MiB. Requests retry with backoff, and late
  failures must not recreate retry entries for images already forgotten.
  A kept file answers without a download turn (`thumbs::cached`); only
  downloads wait, `thumbs::DOWNLOADS` at a time, through one keep-alive
  client.
- Logs and external errors use controlled messages, also under `--verbose`
  and `RUST_LOG`. The InnerTube client keeps the session in memory and writes
  no cache, so no file can restore credentials. Never weaken these guards to
  expose raw dependency or credential-store data.

## Contributor CI and releases

- Run `python3 -m unittest discover -s packaging -p 'test_*.py'` and
  `python3 packaging/release.py check` alongside the Rust checks. Validate
  workflows with actionlint when available. Version tags must match Cargo,
  Cargo.lock, AppStream metadata and committed written release notes:
  `python3 packaging/release.py prepare X.Y.Z --summary '…'` writes all of
  them from `Unreleased`, and `release.py freeze` re-dates them.
- CI also runs `cargo deny check advisories licenses` (`deny.toml`). Fix an
  advisory with a lockfile update; ignore one only with its reason in
  `deny.toml`, and allow a licence only if it is GPL-3.0-compatible.
- CI builds Linux, macOS and Windows on hosted GitHub runners. Do not perform
  heavy local release builds when the maintainer asks to use those runners.
  The release workflow creates a draft only after reusable CI and all required
  artifact jobs pass. Final publication requires privacy/source/platform review.
  Native platform tests are not interactive QA.
- Publishing a release triggers `.github/workflows/publish.yml`, the only
  workflow with deployment secrets (the `publish` environment): it pushes the
  release's verified cask to `bcosta19/homebrew-tap` and deploys
  `https://youtfast.pages.dev/` (Cloudflare Pages Direct Upload) from the tag,
  then verifies the live pages serve the new version.
  Never deploy before the GitHub release for `Cargo.toml`'s version is published
  (not a draft): the workflow refuses to. `.github/workflows/pages.yml` only
  validates. A manual run of Publish redeploys the site from its branch or
  re-pushes one channel; do not hand-edit the tap.
- Keep Actions pinned to reviewed SHAs and contributor permissions read-only.
  Never execute contributor code through `pull_request_target` with secrets.
- Never commit raw API reports, cookies, logs or personal data. The
  repository holds documents about the application only: diagnoses, reviews
  and notes of local work stay out of it.
- `main` is protected: `release-gate` required, linear history, no force
  pushes or deletion; the maintainer may push directly. Actions are limited to
  GitHub-owned, `msys2/setup-msys2` and `Swatinem/rust-cache`, SHA-pinned.
- GPL-3.0-only is the release license, with original dependency notices retained.
  Ship corresponding source, including locked Rust dependencies and native
  Flatpak sources, alongside binary assets. A Flatpak bundle is not a Flathub
  listing; public store submission and native installers remain separate work.
