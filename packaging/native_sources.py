"""Collect native sources matching the packages used by the candidate runners.

MSYS2 publishes full matching source packages. Homebrew fetches sources,
resources and patches through the exact installed formula recipes. Downloaded
upstream build scripts are archived, never executed by this collector.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tarfile
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path, PurePosixPath

from release import ROOT, check

MAX_SOURCE_BYTES = 1024 * 1024 * 1024
MACOS_SOURCE_NOTICES = {
    "glib": ("COPYING", "LICENSES/"),
    "libunibreak": ("LICENCE",),
}


def run(*args, env=None):
    result = subprocess.run([str(arg) for arg in args], env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode:
        stderr = result.stderr.decode("utf-8", "replace").strip()
        errors = [line for line in stderr.splitlines() if "error" in line.lower()]
        # Progress lines bury the cause; prefer the lines that state it.
        detail = "\n".join(errors)[-1000:] if errors else stderr[-500:]
        raise ValueError(f"Native source command failed: {Path(args[0]).name}: {detail}")
    return result.stdout.decode("utf-8")


def msys_source_metadata(archive, base):
    """Return the member count and `.SRCINFO` of a `.src.tar.zst` in one pass.

    Native Windows Python resolves a bare `tar` to System32's bsdtar before
    MSYS2's PATH, so the archive is read here rather than through a tool.
    """
    process = None
    try:
        opened = tarfile.open(archive, "r|zst")
    except tarfile.CompressionError:
        # Python before 3.14 has no zstd support; MSYS2 ships zstd with pacman.
        process = subprocess.Popen(["zstd", "-dc", str(archive)],
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        opened = tarfile.open(fileobj=process.stdout, mode="r|")
    count, srcinfo = 0, None
    try:
        with opened as members:
            for member in members:
                count += 1
                if member.name == f"{base}/.SRCINFO" and member.isfile():
                    if entry := members.extractfile(member):
                        with entry:
                            srcinfo = entry.read(1024 * 1024).decode("utf-8")
    finally:
        if process:
            if process.stdout:
                process.stdout.close()
            if process.wait():
                raise ValueError("Native source command failed: zstd")
    return count, srcinfo


def fields(text, separator=" = "):
    result = {}
    for line in text.splitlines():
        key, found, value = line.strip().partition(separator)
        if found:
            result.setdefault(key, []).append(value)
    return result


def msys_inventory(owners):
    database = Path(run("cygpath", "-m", "/var/lib/pacman/local").strip())
    result = []
    for owner in sorted(owners):
        name, version = run("pacman", "-Q", owner).split()
        text = (database / f"{name}-{version}" / "desc").read_text(encoding="utf-8")
        metadata = {}
        for block in text.split("\n\n"):
            lines = block.strip().splitlines()
            if lines and lines[0].startswith("%"):
                metadata[lines[0].strip("%")] = lines[1:]
        base = metadata.get("BASE", [None])[0]
        if not base or metadata.get("VERSION") != [version]:
            raise ValueError("MSYS2 installed source identity is incomplete")
        result.append({"name": name, "version": version, "base": base,
                       "license": metadata.get("LICENSE", []), "installed_metadata": text})
    return result


def download(url, destination, maximum=MAX_SOURCE_BYTES):
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "https" or parsed.username or parsed.password or parsed.hostname != "repo.msys2.org":
        raise ValueError("Native source download requires the official HTTPS MSYS2 server")
    digest = hashlib.sha256()
    total = 0
    with urllib.request.urlopen(url, timeout=60) as response, destination.open("xb") as output:
        while chunk := response.read(1024 * 1024):
            total += len(chunk)
            if total > maximum:
                raise ValueError("Native source package exceeds the download limit")
            output.write(chunk)
            digest.update(chunk)
    return digest.hexdigest()


def download_checked(url, destination, sha256, maximum=MAX_SOURCE_BYTES):
    """Download an upstream source over HTTPS and require its published digest."""
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "https" or parsed.username or parsed.password or not parsed.hostname:
        raise ValueError("Upstream source download requires HTTPS without credentials")
    digest = hashlib.sha256()
    total = 0
    with urllib.request.urlopen(url, timeout=120) as response, destination.open("xb") as output:
        while chunk := response.read(1024 * 1024):
            total += len(chunk)
            if total > maximum:
                raise ValueError("Upstream source exceeds the download limit")
            output.write(chunk)
            digest.update(chunk)
    if digest.hexdigest() != sha256:
        destination.unlink()
        raise ValueError(f"Upstream source digest mismatch: {destination.name}")


def recipe_is_plain(text):
    """True when a recipe builds only its main source: no patches, and no
    resources other than test data, so the stable tarball is the whole source.

    `test do` is a formula's last block; resources declared inside it (the
    older style) or tagged `:test` before it are test data, not build input.
    """
    build = re.split(rb"^\s*test do\b", text, maxsplit=1, flags=re.MULTILINE)[0]
    if re.search(rb"^\s*patch\b", build, re.MULTILINE):
        return False
    return all(b":test" in match.group(1)
               for match in re.finditer(rb'^\s*resource\s+"[^"]*"([^\n]*)', build, re.MULTILINE))


def plain_recipe_source(text):
    """Read the pinned stable tarball directly from the installed recipe."""
    if not recipe_is_plain(text):
        return None
    build = re.split(rb"^\s*test do\b", text, maxsplit=1, flags=re.MULTILINE)[0]
    url = re.search(rb'^  url "(https://[^"]+)"\s*$', build, re.MULTILINE)
    checksum = re.search(rb'^  sha256 "([0-9a-f]{64})"\s*$', build, re.MULTILINE)
    if url and checksum:
        return url[1].decode(), checksum[1].decode()
    return None


def validate_msys_source(text, base, installed_version):
    metadata = fields(text)
    epoch = metadata.get("epoch", [None])[0]
    version = metadata.get("pkgver", [""])[0] + "-" + metadata.get("pkgrel", [""])[0]
    if epoch and epoch != "0":
        version = epoch + ":" + version
    # MSYS2 writes the epoch separator as `~` because Windows file names
    # cannot contain `:`; `1~2.0-1` and `1:2.0-1` are the same version.
    if metadata.get("pkgbase") != [base] or version != re.sub(r"^(\d+)~", r"\1:", installed_version):
        found = ",".join(metadata.get("pkgbase", ["?"]))
        raise ValueError(f"{base} {installed_version} installed, source has {found} {version}")


def collect_windows(candidate, output):
    packages = json.loads((candidate / "native-dependencies.json").read_text())["packages"]
    sources = {}
    mismatches = []
    for package in packages:
        base, version = package["base"], package["version"]
        if not re.fullmatch(r"[A-Za-z0-9+_.-]+", base) or not re.fullmatch(r"[A-Za-z0-9:+_.~-]+", version):
            raise ValueError("Invalid MSYS2 source identity")
        key = (base, version)
        if key in sources:
            continue
        filename = f"{base}-{version.split(':', 1)[-1]}.src.tar.zst"
        url = f"https://repo.msys2.org/mingw/sources/{filename}"
        archive = output / filename
        digest = download(url, archive)
        count, srcinfo = msys_source_metadata(archive, base)
        if srcinfo is None or count < 4:
            raise ValueError("MSYS2 full source package or metadata is missing")
        try:
            validate_msys_source(srcinfo, base, version)
        except ValueError as error:
            # Report every mismatch at once instead of one per hosted run.
            mismatches.append(str(error))
            continue
        sources[key] = {"base": base, "version": version, "url": url,
                        "archive": filename, "sha256": digest}
    if mismatches:
        raise ValueError("MSYS2 source identity does not match the bundled binary package: "
                         + "; ".join(mismatches))
    if not sources:
        raise ValueError("No bundled Windows dependencies were identified")
    shutil.copy2(candidate / "native-dependencies.json", output / "native-dependencies.json")
    licenses = candidate / "native-licenses"
    shutil.copytree(licenses, output / "notices")
    return list(sources.values())


def matching_brew_version(formula):
    version = formula["versions"]["stable"]
    if formula.get("revision", 0):
        version += "_" + str(formula["revision"])
    if not any(item["version"] == version for item in formula["installed"]):
        raise ValueError("Homebrew formula changed since installation; rebuild before collecting sources")
    return version


def copy_macos_source_notices(archive, checksum, destination, required):
    """Copy upstream notices missing from the Homebrew keg, not the source tree."""
    with archive.open("rb") as handle:
        if hashlib.file_digest(handle, "sha256").hexdigest() != checksum:
            raise ValueError(f"Source digest mismatch for {destination.name} notices")
    missing = set(required)
    copied = set()
    aliases = {}
    with tarfile.open(archive, "r|*") as source:
        for member in source:
            path = PurePosixPath(member.name)
            if path.is_absolute() or ".." in path.parts:
                continue
            relative = PurePosixPath(*path.parts[1:]).as_posix()
            for name in required:
                if relative != name and not (name.endswith("/") and relative.startswith(name)):
                    continue
                if member.issym():
                    target = PurePosixPath(relative).parent / member.linkname
                    aliases[relative] = (target.as_posix(), name)
                    break
                if not member.isfile() or not member.size:
                    break
                output = destination / relative
                output.parent.mkdir(parents=True, exist_ok=True)
                with source.extractfile(member) as notice, output.open("wb") as release_notice:
                    shutil.copyfileobj(notice, release_notice)
                copied.add(relative)
                missing.discard(name)
                break
    # GLib's COPYING is a link to its LGPL text. Resolve only among notices
    # copied from this archive, never through the host's filesystem.
    for relative, (target, name) in aliases.items():
        if target in copied:
            shutil.copyfile(destination / target, destination / relative)
            missing.discard(name)
    if missing:
        raise ValueError(f"Missing upstream notices for {destination.name}: {', '.join(sorted(missing))}")


def collect_macos(candidate, output):
    inventory = json.loads((candidate / "native-dependencies.json").read_text())
    recipes = output / "recipes"
    recipes.mkdir()
    formula_paths = []
    sources = []
    plain = {}
    for formula in inventory["formulae"]:
        name = formula["name"]
        version = matching_brew_version(formula)
        prefix = Path(run("brew", "--prefix", name).strip()).resolve()
        if prefix.name != version:
            raise ValueError("Homebrew installed keg does not match candidate metadata")
        recipe = prefix / f".brew/{name}.rb"
        text = recipe.read_bytes()
        # The keg keeps the recipe its bottle was built from, and `brew fetch`
        # below collects exactly the sources that recipe declares. The current
        # homebrew-core entry may differ at the same version, so agreement is
        # recorded for review rather than required.
        stable = formula["urls"]["stable"]
        identity = stable.get("checksum") or stable.get("revision")
        copied = recipes / f"{name}.rb"
        shutil.copy2(recipe, copied)
        shutil.copy2(prefix / "INSTALL_RECEIPT.json", recipes / f"{name}-receipt.json")
        declared = bool(identity) and identity.encode() in text
        pinned = plain_recipe_source(text)
        if pinned:
            plain[name] = pinned
        if not declared and not pinned:
            raise ValueError(f"Homebrew source changed for {name}; cannot recover its installed build inputs")
        if declared:
            formula_paths.append(copied)
        sources.append({"formula": name, "version": version, "recipe_sha256": hashlib.sha256(text).hexdigest(),
                        "current_source_url": stable.get("url"), "current_source_identity": identity,
                        "installed_recipe_declares_current_source": declared})
    if not sources:
        raise ValueError("No bundled macOS dependencies were identified")
    # A dedicated cache includes all downloaded resources/patches without
    # accidentally archiving the maintainer's existing cache or credentials.
    environment = os.environ.copy()
    environment.update(HOMEBREW_CACHE=str((output / "downloads").resolve()),
                       HOMEBREW_NO_AUTO_UPDATE="1", HOMEBREW_NO_ANALYTICS="1")
    # Homebrew loads formulae only from official taps (homebrew-core DSL is
    # rejected elsewhere). matching_brew_version already required the current
    # entry to have the installed version and revision, and Homebrew bumps the
    # revision whenever patches change, so fetching by name collects the same
    # sources and patches. The current recipe is archived beside the keg's.
    names = [path.stem for path in formula_paths]
    for source in sources:
        name = source["formula"]
        try:
            (recipes / f"{name}.current.rb").write_text(run("brew", "cat", name, env=environment))
            source["current_recipe_archived"] = True
        except ValueError:
            # Only a reference copy; the keg recipe is archived regardless.
            source["current_recipe_archived"] = False
    try:
        if names:
            run("brew", "fetch", "--build-from-source", "--retry", *names, env=environment)
        failed = {}
    except ValueError:
        # One formula Homebrew cannot fetch fails the whole batch; retry each
        # (already cached downloads are reused) to name the failures.
        failed = {}
        for name in names:
            try:
                run("brew", "fetch", "--build-from-source", "--retry", name, env=environment)
            except ValueError as error:
                failed[name] = error
    fallback = output / "downloads/upstream"
    for source in sources:
        name = source["formula"]
        source["fetched_by"] = "homebrew"
        if source["installed_recipe_declares_current_source"] and name not in failed:
            continue
        if name not in plain:
            raise ValueError(f"Homebrew could not fetch {name}, whose recipe has patches or "
                             f"build resources: {failed[name]}")
        url, checksum = plain[name]
        fallback.mkdir(parents=True, exist_ok=True)
        filename = f"{name}--" + Path(urllib.parse.urlsplit(url).path).name
        download_checked(url, fallback / filename, checksum)
        source["installed_source_path"] = f"downloads/upstream/{filename}"
        source["installed_source_sha256"] = checksum
        source["fetched_by"] = "upstream-url"
    if not any(path.is_file() for path in (output / "downloads").rglob("*")):
        raise ValueError("Homebrew did not collect source downloads")
    licenses = candidate / "YouTFast.app/Contents/Resources/licenses"
    for source in sources:
        name = source["formula"]
        required = MACOS_SOURCE_NOTICES.get(name)
        if required is None:
            continue
        if source["fetched_by"] == "upstream-url":
            archive = output / source["installed_source_path"]
            checksum = source["installed_source_sha256"]
        else:
            archive = Path(run("brew", "--cache", "--build-from-source", name, env=environment).strip())
            checksum = source["current_source_identity"]
        archive = archive.resolve()
        if not archive.is_relative_to(output.resolve() / "downloads"):
            raise ValueError(f"Source for {name} notices is outside the isolated download cache")
        copy_macos_source_notices(archive, checksum, licenses / name, required)
    shutil.copy2(candidate / "native-dependencies.json", output / "native-dependencies.json")
    shutil.copytree(licenses, output / "notices")
    return sources


def archive_sources(directory, destination, identities):
    inventory = []
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() and not path.resolve().is_relative_to(directory.resolve()):
            raise ValueError("Native source cache contains an external symlink")
        if not path.is_file():
            continue
        if not path.resolve().is_relative_to(directory.resolve()):
            raise ValueError("Native source cache contains an external symlink")
        with path.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        inventory.append({"path": path.relative_to(directory).as_posix(), "sha256": digest})
    (directory / "source-manifest.json").write_text(json.dumps({
        "identities": identities, "files": inventory,
        "review": "Collected sources require license/build review before publication; inventories alone are not sources.",
    }, indent=2))

    def safe_link(info):
        if info.issym():
            path = directory.parent / info.name
            info.linkname = os.path.relpath(path.resolve(), path.parent.resolve())
        return info

    with tarfile.open(destination, "w:gz") as archive:
        archive.add(directory, arcname=directory.name, filter=safe_link)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Collect matching native sources for a Windows candidate.")
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    current = check()
    output = ROOT / f"dist/native-sources/youtfast-v{current}-windows-native-sources"
    output.mkdir(parents=True, exist_ok=False)
    identities = collect_windows(args.candidate, output)
    archive_sources(output, ROOT / f"dist/{output.name}.tar.gz", identities)
