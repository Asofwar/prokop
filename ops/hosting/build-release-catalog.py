#!/usr/bin/env python3
"""Verify a stable release and build the format-3 update catalog for a static host."""

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

FORK_REPO = "Asofwar/prokop"
FORK_RELEASE_BASE = "https://asofwar.github.io/prokop"
CHANNEL_URL = re.compile(r"https://[^\s/?#@]+(/[^\s?#]*)?")
VERSION = re.compile(r"3\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})")
TARGETS = Path(__file__).resolve().parents[2] / "rust" / "targets.txt"
if not TARGETS.is_file():
    # Standalone installation of the catalog tool on a mirror.
    TARGETS = Path(__file__).with_name("targets.txt")
ARCHES = tuple(row.split()[0] for row in TARGETS.read_text(encoding="ascii").splitlines() if row.strip())
if (not ARCHES or len(set(ARCHES)) != len(ARCHES)
        or not all(re.fullmatch(r"[a-z0-9][a-z0-9_-]*", arch) for arch in ARCHES)):
    raise ValueError("invalid OpenWrt target list")
EXTENSIONS = ("ipk", "apk")
MAX_SIZE = 64 * 1024 * 1024
TIMEOUT = 20


def write_channel_installer(destination, base_url):
    """Only the root launcher follows LATEST. Never edit a signed release asset."""
    source = Path(__file__).resolve().parents[2] / "install.sh"
    template = source.read_text(encoding="utf-8")
    default = f"    channel={FORK_RELEASE_BASE}\n"
    if template.count(default) != 1 or "\nversion=\n" not in template:
        raise ValueError("expected the unversioned Prokop installer")
    script = template.replace(default, f"    channel={shlex.quote(base_url)}\n")
    destination.write_text(script, encoding="utf-8", newline="\n")


def package_names(version):
    return ([f"prokop-{version}-{arch}-{ext}.tar.gz"
             for arch in ARCHES for ext in EXTENSIONS]
            + [f"prokop-core-{version}-{arch}" for arch in ARCHES] + ["install.sh"])


def release_entry(version, base_url, files):
    assets = []
    for name in package_names(version):
        digest, size = files.get(name, ("", 0))
        if not re.fullmatch(r"[a-f0-9]{64}", digest) or not isinstance(size, int) or not 0 < size <= MAX_SIZE:
            raise ValueError(f"invalid checksum or size for {name}")
        assets.append({
            "name": name,
            "size": size,
            "digest": f"sha256:{digest}",
            "sha256": digest,
            "browser_download_url": f"{base_url}/releases/{version}/{name}",
        })
    return {
        "tag_name": version,
        "channel": "stable",
        "draft": False,
        "prerelease": False,
        "html_url": f"{base_url}/releases/{version}/",
        "assets": assets,
    }


def verify_files(directory, names):
    """Match exact names without asking sha256sum to open paths from a manifest."""
    files = {}
    for name in names:
        path = directory / name
        if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= MAX_SIZE:
            raise ValueError(f"missing or invalid asset {name}")
        with path.open("rb") as stream:
            files[name] = (hashlib.file_digest(stream, "sha256").hexdigest(), path.stat().st_size)
    expected = sorted(f"{digest}  {name}" for name, (digest, _) in files.items())
    sums = directory / "SHA256SUMS"
    if (sums.is_symlink() or not sums.is_file() or sums.stat().st_size > 256 * len(names)
            or sorted(sums.read_text(encoding="ascii").splitlines()) != expected):
        raise ValueError(f"invalid SHA256SUMS in {directory}")
    return files


def current_digests(directory, version):
    files = verify_files(directory, package_names(version))
    installer = (directory / "install.sh").read_bytes()
    if not installer.startswith(b"#!") or b"\0" in installer or b"_SHA256@" in installer:
        raise ValueError("release requires the generated installer")
    return files


def extract_feed(directory, version, output):
    """Build one feed per CPU, using only checked package files from each archive."""
    for arch in ARCHES:
        target = output / arch
        target.mkdir()
        for ext in EXTENSIONS:
            revision = f"{version}-r1" if ext == "apk" else f"{version}-1"
            names = [f"{pkg}_{version}.{ext}" for pkg in ("prokop", "luci-app-prokop", "luci-i18n-prokop-ru")]
            names.append(f"prokop-core_{revision}_{arch}.{ext}")
            remaining = {"SHA256SUMS", *names}
            archive = directory / f"prokop-{version}-{arch}-{ext}.tar.gz"
            with tarfile.open(archive, "r:gz") as stream:
                for item in stream:
                    if (not item.isfile() or item.name not in remaining or not 0 < item.size <= MAX_SIZE
                            or (item.name == "SHA256SUMS" and item.size > 4096)):
                        raise ValueError(f"invalid member in {archive.name}")
                    remaining.remove(item.name)
                    with stream.extractfile(item) as source, (target / item.name).open("xb") as out:
                        shutil.copyfileobj(source, out)
            if remaining:
                raise ValueError(f"incomplete {archive.name}")
            verify_files(target, names)
            (target / "SHA256SUMS").unlink()
            if ext == "apk":
                for name in names:
                    pkg = name.split("_", 1)[0]
                    (target / name).rename(target / f"{pkg}-{revision}.apk")


def github_releases(repository, limit):
    url = f"https://api.github.com/repos/{repository}/releases?per_page={limit}"
    request = urllib.request.Request(url, headers={
        "Accept": "application/vnd.github+json",
        "User-Agent": "prokop-release-catalog",
    })
    token = os.environ.get("GITHUB_TOKEN", "")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
        return json.load(response)


def published_digests(release):
    files = {}
    for asset in release.get("assets", []):
        name = str(asset.get("name", ""))
        digest = str(asset.get("digest", ""))
        if name in files:
            raise ValueError(f"duplicate {name}")
        if digest.startswith("sha256:"):
            files[name] = (digest[7:], asset.get("size"))
    return files


def previous_releases(repository, base_url, current, limit):
    try:
        published = github_releases(repository, limit)
    except (urllib.error.URLError, OSError, ValueError) as error:
        print(f"Listing previous releases failed, shipping only {current}: {error}", file=sys.stderr)
        return []

    entries = []
    for release in published:
        version = str(release.get("tag_name", ""))
        if version == current or not VERSION.fullmatch(version):
            continue
        if release.get("draft") or release.get("prerelease"):
            continue
        try:
            entry = release_entry(version, base_url, published_digests(release))
            for asset in entry["assets"]:
                request = urllib.request.Request(asset["browser_download_url"], method="HEAD",
                                                 headers={"User-Agent": "prokop-release-catalog"})
                with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
                    if response.status != 200:
                        raise ValueError("asset not yet published")
        except (urllib.error.URLError, OSError, ValueError) as error:
            print(f"Skipping {version}: {error}", file=sys.stderr)
            continue
        entries.append(entry)
    return entries


def version_key(entry):
    return tuple(int(part) for part in entry["tag_name"].split("."))


def write_json(output, document):
    handle, temporary = tempfile.mkstemp(prefix=".release-", dir=output.parent)
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as stream:
            json.dump(document, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
        os.chmod(temporary, 0o644)
        os.replace(temporary, output)
    finally:
        Path(temporary).unlink(missing_ok=True)


def write_catalog(output, releases):
    releases = sorted(releases, key=version_key, reverse=True)
    write_json(output, {"format": 3, "releases": releases})
    return len(releases)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("release_dir", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--base-url", default="")
    parser.add_argument("--repository", default=os.environ.get("PROKOP_RELEASE_REPO", FORK_REPO))
    parser.add_argument("--limit", type=int, default=10)
    parser.add_argument("--offline", action="store_true",
                        default=os.environ.get("PROKOP_RELEASE_CATALOG_OFFLINE") == "1")
    parser.add_argument("--copy-to", type=Path)
    parser.add_argument("--channel-installer", type=Path)
    parser.add_argument("--unpack", type=Path)
    parser.add_argument("--local-releases", type=Path)
    args = parser.parse_args()
    version = args.version
    base = args.base_url.rstrip("/")
    if not VERSION.fullmatch(version) or max(map(int, version.split("."))) > 4294967295:
        parser.error("expected stable 3.x.y version")
    if base and not CHANNEL_URL.fullmatch(base):
        parser.error("expected HTTPS release channel")
    if args.channel_installer and not base:
        parser.error("the channel installer requires --base-url")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", args.repository):
        parser.error("invalid release repository")
    source = args.release_dir
    latest = release_entry(version, base, current_digests(source, version))
    entries = [latest]
    if args.copy_to:
        args.copy_to.mkdir(parents=True, exist_ok=True)
        for name in package_names(version) + ["SHA256SUMS"]:
            shutil.copyfile(source / name, args.copy_to / name)
        source = args.copy_to
    if args.unpack:
        extract_feed(source, version, args.unpack)
    if args.local_releases:
        for path in args.local_releases.iterdir():
            if not path.is_dir() or path.is_symlink() or not VERSION.fullmatch(path.name) or path.name == version:
                continue
            try:
                entries.append(release_entry(path.name, base, current_digests(path, path.name)))
            except (OSError, ValueError) as error:
                print(f"Skipping {path.name}: {error}", file=sys.stderr)
    elif base and not args.offline:
        entries.extend(previous_releases(args.repository, base, version, args.limit))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    write_json(args.output.with_name("latest.json"), latest)
    count = write_catalog(args.output, entries)
    if args.channel_installer:
        write_channel_installer(args.channel_installer, base)
    print(f"Release catalog: {count} version(s)")


if __name__ == "__main__":
    main()
