# Project website

The site is static HTML/CSS/JavaScript, in English and Brazilian
Portuguese: the landing page (`index.html`), the install guide
(`install.html`, the steps of `docs/install.md`), and the verified
one-command installer scripts (`install.sh` for Linux, `install.ps1` for
Windows). It has no package installation, external fonts, analytics, embeds
or API calls. Download buttons and commands link directly to the current release assets on GitHub; the build reads the version from `Cargo.toml` and fills the `{{VERSION}}` placeholder in each page.

## Preview

From the repository root:

```sh
python3 tools/build_site.py
python3 -m http.server 8765 --bind 127.0.0.1 --directory dist/site
```

Open `http://127.0.0.1:8765/`, or open `/pt/` for Portuguese; the install
guide is `/install.html` and `/pt/install.html`. The language
switch works without storing anything; all content and links remain usable
in both languages without JavaScript. The theme toggle cycles between System, Light and Dark. System follows
`prefers-color-scheme`; a manual choice is stored only in this browser's local
storage. The screenshots below the introduction load lazily, and the gallery
and download platform tabs degrade cleanly to full stacked sections without
JavaScript. Noto Sans is bundled locally as Latin and Latin-Extended WOFF2 subsets (made with `pyftsubset` from fonttools in a throwaway virtual environment), with its SIL Open Font License in
`assets/fonts/OFL.txt`; the page makes no font requests to external services.
Language navigation uses native cross-document View Transitions where supported.
Section navigation, FAQ answers and buttons have brief motion feedback. All
animations respect `prefers-reduced-motion`; links also work without animations.

The build copies an explicit allowlist of public assets into `dist/site/`.
It checks local references, section anchors, image alternatives, paired
translations and relative asset URLs. Relative URLs support both local
preview and static hosting. The build also renders the Portuguese pages,
`robots.txt`, a bilingual sitemap and a 404 page. Cloudflare Pages serves
`install.html` at `/install`, which is the URL the canonical links and the
sitemap use. Keep `install.html` and `docs/install.md` saying the same steps.

## Publication

The production address is https://youtfast.pages.dev/ (English) and
https://youtfast.pages.dev/pt/ (Brazilian Portuguese). Publish only `dist/site`,
which contains the explicit public allowlist; previews in `dist/designs` are
never uploaded.

The download links point at the release named by `Cargo.toml`'s version. Deploy
only after that release is published, so the links never point at a release
that does not exist yet.

Publishing a GitHub release deploys the site: the Publish workflow's `website`
job (`.github/workflows/publish.yml`) checks that the release is not a draft,
builds `dist/site` from the tag, uploads it and waits until `/install` and
`/pt/install` link to the new version. To redeploy site changes merged after a
release, run **Publish** manually from `main` with target `website`; it refuses
while `main`'s version is not a published release.

The same deployment by hand, after authenticating with Wrangler:

```sh
python3 tools/build_site.py
npm exec --yes --package=wrangler@4.152.0 -- wrangler pages deploy dist/site --project-name youtfast --branch main
```

The Cloudflare project uses Direct Upload; there is no Git-based deployment.
The Website workflow (`pages.yml`) validates PRs, merge queues and site changes
on `main`; it never deploys. The former GitHub Pages deployment has been removed.

## Search visibility

Both language pages contain visible product descriptions, canonical and
reciprocal hreflang links, Open Graph/Twitter metadata, and WebSite, WebPage
and SoftwareApplication JSON-LD. No ratings or reviews are invented.
`robots.txt` allows crawling and references the bilingual sitemap.
Search Console ownership verification and sitemap submission require the
site owner's Google account; they are not performed by the site build.
Google decides whether to index the pages and which snippets or AI summaries
to show. Metadata and structured data do not control that text verbatim.

The screenshots in `assets/screenshots/` (the README's and this page's) show the
application signed out, with settings and data of their own (never a user's
desktop or account), at 1600×900. They carry no version number, so they stay
valid until the interface they show changes; retake them then. The hero image
is the watch screenshot, scaled down:

```sh
magick assets/screenshots/watch.webp -resize 1440x810 -quality 86 website/assets/player.webp
```

The screenshots show *Spring* and *Sprite Fright* by Blender Studio
(CC BY 4.0); their credits and links appear beneath them. Performance figures
are the documented 0.7.0 search and playback benchmarks (`docs/benchmarks.md`).
Keep package claims aligned with `docs/distribution.md` and the actual releases.
