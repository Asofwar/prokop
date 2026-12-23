#!/usr/bin/env python3
"""Mirror the latest stable Prokop release and publish its signed APK feed."""

import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path

try:
    import fcntl
except ModuleNotFoundError:  # Static validation can run on Windows workstations.
    fcntl = None


REPOSITORY = os.environ.get("PROKOP_GITHUB_REPOSITORY", "Asofwar/prokop")
MIRROR_ROOT = Path(os.environ.get("MIRROR_ROOT", "/srv/mirror/public/forkop"))
BUILD_ROOT = Path(os.environ.get("PROKOP_BUILD_ROOT", "/srv/mirror/build/releases"))
LOCK_FILE = Path(os.environ.get("PROKOP_RELEASE_LOCK_FILE", "/run/lock/prokop-release-sync.lock"))
PUBLISH_COMMAND = os.environ.get("PROKOP_PUBLISH_COMMAND", "/usr/local/sbin/publish-prokop-feed")
CATALOG_PATH = Path(os.environ.get("PROKOP_CATALOG_TOOL",
                     Path(__file__).resolve().parents[1] / "hosting" / "build-release-catalog.py"))
if not CATALOG_PATH.is_file() and "PROKOP_CATALOG_TOOL" not in os.environ:
    CATALOG_PATH = Path("/usr/local/lib/prokop/build-release-catalog.py")
spec = importlib.util.spec_from_file_location("build_release_catalog", CATALOG_PATH)
catalog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)
STATIC_ONLY = os.getenv("PROKOP_STATIC_ONLY") == "1"
MAX_ASSET_SIZE = catalog.MAX_SIZE
ALLOWED_DOWNLOAD_HOSTS = {
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
}


def safe_url(url):
    parsed = urllib.parse.urlsplit(url)
    if (
        parsed.scheme != "https"
        or parsed.hostname not in ALLOWED_DOWNLOAD_HOSTS
        or parsed.port not in (None, 443)
        or parsed.username
        or parsed.password
    ):
        raise ValueError("Unapproved GitHub asset URL")
    return url


class Redirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, file_pointer, code, message, headers, new_url):
        return super().redirect_request(request, file_pointer, code, message, headers, safe_url(new_url))


def opener():
    return urllib.request.build_opener(Redirects())


def read_json(client, url):
    request = urllib.request.Request(
        safe_url(url),
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "Prokop-Own-Mirror/1.0",
        },
    )
    with client.open(request, timeout=30) as response:
        body = response.read(2 * 1024 * 1024)
    return json.loads(body)


def release_assets(release):
    tag = release.get("tag_name", "")
    version = tag
    if release.get("draft") or release.get("prerelease") or not catalog.VERSION.fullmatch(version):
        raise ValueError("Latest GitHub release is not a stable 3.x.y version")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", REPOSITORY):
        raise ValueError("Invalid GitHub repository")

    selected = {}
    for name in catalog.package_names(version) + ["SHA256SUMS"]:
        candidates = [a for a in release.get("assets", []) if a.get("name") == name]
        if len(candidates) != 1:
            raise ValueError(f"Missing or duplicate asset: {name}")
        asset = candidates[0]
        digest = asset.get("digest", "")
        if not isinstance(asset.get("size"), int) or not 0 < asset["size"] <= MAX_ASSET_SIZE:
            raise ValueError(f"Invalid release asset size: {name}")
        if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest or ""):
            raise ValueError(f"Missing SHA-256 release digest: {name}")
        url = safe_url(asset.get("browser_download_url", ""))
        parsed = urllib.parse.urlsplit(url)
        expected_path = f"/{REPOSITORY}/releases/download/{tag}/{name}"
        if parsed.netloc != "github.com" or parsed.path != expected_path or parsed.query or parsed.fragment:
            raise ValueError(f"Unexpected release asset URL: {name}")
        selected[name] = (url, asset["size"], digest.removeprefix("sha256:"))
    return version, selected


def download(client, url, destination, expected_size, expected_digest):
    if destination.is_file() and destination.stat().st_size == expected_size:
        with destination.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if digest == expected_digest:
            return

    temporary = destination.with_suffix(destination.suffix + ".part")
    temporary.unlink(missing_ok=True)
    request = urllib.request.Request(url, headers={"User-Agent": "Prokop-Own-Mirror/1.0"})
    digest = hashlib.sha256()
    total = 0
    with client.open(request, timeout=30) as response, temporary.open("wb") as output:
        content_length = response.headers.get("Content-Length")
        if content_length is not None and int(content_length) != expected_size:
            raise ValueError(f"Unexpected content length: {destination.name}")
        while chunk := response.read(64 * 1024):
            total += len(chunk)
            if total > expected_size or total > MAX_ASSET_SIZE:
                raise ValueError(f"Release asset exceeds its declared size: {destination.name}")
            output.write(chunk)
            digest.update(chunk)
        output.flush()
        os.fsync(output.fileno())
    if total != expected_size or digest.hexdigest() != expected_digest:
        raise ValueError(f"Release asset verification failed: {destination.name}")
    temporary.chmod(0o644)
    os.replace(temporary, destination)


def published(version, assets):
    root = MIRROR_ROOT / "releases" / version
    try:
        if (MIRROR_ROOT / "LATEST").read_text().strip() != version:
            return False
        files = catalog.current_digests(root, version)
        if any(files[name] != (assets[name][2], assets[name][1]) for name in files):
            return False
        latest = catalog.release_entry(version, "", files)
        if json.loads((MIRROR_ROOT / "updates/latest.json").read_text()) != latest:
            return False
        index = json.loads((MIRROR_ROOT / "updates/releases.json").read_text())
        if (not isinstance(index, dict) or index.get("format") != 3
                or latest not in index.get("releases", [])):
            return False
        if (root / "install.sh").read_bytes() != (MIRROR_ROOT / "install.sh").read_bytes():
            return False
        if STATIC_ONLY:
            return True
        feed = MIRROR_ROOT / "mirror" / "releases" / version
        return ((MIRROR_ROOT / "MIRROR_LATEST").read_text().strip() == version
                and (MIRROR_ROOT / "mirror/current").resolve() == feed.resolve()
                and all((feed / arch / "packages.adb").is_file()
                        and len(list((feed / arch).glob("*.apk"))) == 4
                        and len(list((feed / arch).glob("*.ipk"))) == 4
                        for arch in catalog.ARCHES))
    except (OSError, ValueError):
        return False


def main():
    if fcntl is None:
        raise RuntimeError("Prokop release sync requires POSIX file locking")
    LOCK_FILE.parent.mkdir(parents=True, exist_ok=True)
    with LOCK_FILE.open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("Prokop release sync is already running", flush=True)
            return
        client = opener()
        release = read_json(client, f"https://api.github.com/repos/{REPOSITORY}/releases/latest")
        version, assets = release_assets(release)
        if published(version, assets):
            print(f"Prokop mirror is already current at {version}", flush=True)
            return

        BUILD_ROOT.mkdir(parents=True, exist_ok=True)
        temporary_root = Path(tempfile.mkdtemp(prefix=f"release-{version}.", dir=BUILD_ROOT))
        try:
            for name, (url, size, digest) in assets.items():
                destination = temporary_root / name
                print(f"Downloading {name}", flush=True)
                download(client, url, destination, size, digest)
            environment = os.environ.copy()
            environment["PROKOP_CATALOG_TOOL"] = str(CATALOG_PATH)
            environment["MIRROR_ROOT"] = str(MIRROR_ROOT)
            subprocess.run([PUBLISH_COMMAND, str(temporary_root), version], check=True, env=environment)
        finally:
            shutil.rmtree(temporary_root, ignore_errors=True)


if __name__ == "__main__":
    main()
