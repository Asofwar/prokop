#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_SITE="$ROOT_DIR/ops/pages/build-site.py"
PREPARE="$ROOT_DIR/ops/hosting/prepare-release.sh"
BASE_URL="https://asofwar.github.io/prokop"
REPOSITORY="Asofwar/prokop"
PYTHON_BIN="${PYTHON_BIN:-python3}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
# Nothing here may reach the network or leave byte code in the checkout.
export PYTHONDONTWRITEBYTECODE=1 PYTHONPYCACHEPREFIX="$WORK_DIR/pycache"
export PROKOP_RELEASE_CATALOG_OFFLINE=1
unset GITHUB_TOKEN PROKOP_RELEASE_BASE_URL PROKOP_RELEASE_REPO

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

"$PYTHON_BIN" -m py_compile "$BUILD_SITE" "$ROOT_DIR/ops/hosting/build-release-catalog.py"

# Fixture: GitHub's release list plus the asset files, laid out as
# assets/<tag>/<name>. Only 3.10.0 and 3.2.1 must be published with --limit 2:
# 3.10.0 sorts above 3.2.x numerically, and the draft, the prerelease and the
# tags that are not strict X.Y.Z are never published, however new they are.
mapfile -t targets < <(awk '{print $1}' "$ROOT_DIR/rust/targets.txt")
"$PYTHON_BIN" - "$WORK_DIR" "$REPOSITORY" "${targets[@]}" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

work, repository = Path(sys.argv[1]), sys.argv[2]
architectures = sys.argv[3:]


def release(tag, draft=False, prerelease=False, installer=True, digests=True):
    folder = work / "assets" / tag
    folder.mkdir(parents=True)
    names = [f"prokop-{tag}-{arch}-{ext}.tar.gz"
             for arch in architectures for ext in ("ipk", "apk")]
    names.extend(f"prokop-core-{tag}-{arch}" for arch in architectures)
    if installer:
        names.append("install.sh")
    assets = []
    for name in names:
        data = (f"#!/bin/sh\necho installer {tag}\n" if name == "install.sh"
                else f"package {name}\n").encode()
        (folder / name).write_bytes(data)
        assets.append({
            "name": name,
            "size": len(data),
            "digest": f"sha256:{hashlib.sha256(data).hexdigest()}" if digests else None,
            "browser_download_url":
                f"https://github.com/{repository}/releases/download/{tag}/{name}",
        })
    sums = "".join(f"{a['digest'][7:]}  {a['name']}\n" for a in assets).encode()
    (folder / "SHA256SUMS").write_bytes(sums)
    assets.append({"name": "SHA256SUMS", "size": len(sums),
                   "digest": "sha256:" + hashlib.sha256(sums).hexdigest(),
                   "browser_download_url":
                       f"https://github.com/{repository}/releases/download/{tag}/SHA256SUMS"})
    return {"tag_name": tag, "name": tag, "draft": draft,
            "prerelease": prerelease, "assets": assets}


releases = [
    release("3.2.0"),
    release("3.2.1"),
    release("3.10.0"),
    release("3.11.0", prerelease=True),
    release("3.12.0", draft=True),
    release("2.37.0"),
    release("v3.0.0"),
    release("3.0.0-rc1"),
    release("3.13.0-rc.1", prerelease=True),
]
(work / "releases.json").write_text(json.dumps(releases), encoding="utf-8")
PY

# The per-release matrix must not make the published Pages site too large.
"$PYTHON_BIN" - "$BUILD_SITE" "$WORK_DIR" <<'PY' >"$WORK_DIR/quota.log"
import importlib.util
import json
import sys
from pathlib import Path

script, work = sys.argv[1], Path(sys.argv[2])
spec = importlib.util.spec_from_file_location("pages", script)
pages = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pages)
site = work / "quota"
sys.argv = [script, "--output", str(site), "--releases-json", str(work / "releases.json"),
            "--assets-dir", str(work / "assets")]
pages.RELEASE_BUDGET = sum(p.stat().st_size for p in (work / "assets" / "3.10.0").iterdir())
pages.main()
assert sorted(p.name for p in (site / "releases").iterdir()) == ["3.10.0"]
assert [r["tag_name"] for r in json.loads((site / "updates/releases.json").read_text())["releases"]] == ["3.10.0"]
pages.RELEASE_BUDGET -= 1
sys.argv[2] = str(work / "overflow")
try:
    pages.main()
except pages.ReleaseRejected:
    assert not (work / "overflow").exists()
else:
    raise AssertionError("published an oversized site")
PY

build() {
  local output="$1"
  shift
  "$PYTHON_BIN" "$BUILD_SITE" --output "$output" \
    --releases-json "$WORK_DIR/releases.json" --assets-dir "$WORK_DIR/assets" \
    --limit 2 "$@"
}

build "$WORK_DIR/site" >"$WORK_DIR/build.log" 2>&1 || {
  cat "$WORK_DIR/build.log" >&2
  fail "the site was not built from complete releases"
}
SITE="$WORK_DIR/site"

# Exactly the channel layout, nothing else.
expected_files="$({
  printf '%s\n' LATEST index.html install.sh updates/latest.json updates/releases.json
  for v in 3.10.0 3.2.1; do
    printf '%s\n' releases/"$v"/{SHA256SUMS,install.sh}
    for arch in "${targets[@]}"; do
      printf '%s\n' "releases/$v/prokop-$v-$arch-"{ipk,apk}.tar.gz "releases/$v/prokop-core-$v-$arch"
    done
  done
} | sort)"
actual_files="$(cd "$SITE" && find . -type f | sed 's#^\./##' | sort)"
[[ "$actual_files" == "$expected_files" ]] || {
  diff <(printf '%s\n' "$expected_files") <(printf '%s\n' "$actual_files") >&2 || true
  fail "the site layout differs from the release channel layout"
}

[[ "$(cat "$SITE/LATEST")" == "3.10.0" ]] || fail "LATEST is not the newest X.Y.Z release"
cmp -s "$SITE/install.sh" "$ROOT_DIR/install.sh" ||
  fail "the stable channel must serve the rolling installer"
for version in 3.10.0 3.2.1; do
  (cd "$SITE/releases/$version" && sha256sum --quiet -c SHA256SUMS) ||
    fail "SHA256SUMS of $version does not match its packages"
  for file in "$SITE/releases/$version"/*; do
    cmp -s "$file" "$WORK_DIR/assets/$version/${file##*/}" ||
      fail "${file##*/} differs from its release asset"
  done
done

grep -Fq '<meta charset="utf-8">' "$SITE/index.html" || fail "index.html does not declare UTF-8"
"$PYTHON_BIN" - "$SITE/index.html" "$ROOT_DIR/README.md" <<'PY'
import html
import re
import sys
from pathlib import Path

page, readme = (Path(file).read_text(encoding="utf-8") for file in sys.argv[1:])
commands = [html.unescape(cmd) for cmd in re.findall(r"<pre><code>(.*?)</code></pre>", page, re.S)]
assert len(commands) == 1 and commands[0] in readme
assert "https://asofwar.github.io/prokop/install.sh" in commands[0]
PY
grep -Fq 'Установка' "$SITE/index.html" || fail "index.html is not the Russian page"

if build "$WORK_DIR/invalid-channel" --base-url 'https://example.org/path?ref=test' \
    >"$WORK_DIR/invalid-channel.log" 2>&1; then
  fail "the installer would append release paths to a query string"
fi
grep -Fq 'expected HTTPS release channel' "$WORK_DIR/invalid-channel.log" ||
  fail "the invalid base URL must be rejected before generating the installer"

# The metadata is exactly what the static hosting bundle writes for the same
# packages: compare with prepare-release.sh, file for file.
for version in 3.10.0 3.2.1; do
  PROKOP_RELEASE_BASE_URL="$BASE_URL" PROKOP_RELEASE_REPO="$REPOSITORY" \
    "$PREPARE" "$version" "$WORK_DIR/assets/$version" "$WORK_DIR/bundle-$version" >/dev/null
done
cmp -s "$SITE/install.sh" "$WORK_DIR/bundle-3.10.0/prokop/install.sh" ||
  fail "the static bundle and Pages publish different installers"
cmp -s "$SITE/updates/latest.json" "$WORK_DIR/bundle-3.10.0/prokop/updates/latest.json" ||
  fail "latest.json differs from the one prepare-release.sh writes"
"$PYTHON_BIN" - "$SITE/updates/releases.json" \
  "$WORK_DIR/bundle-3.10.0/prokop/updates/releases.json" \
  "$WORK_DIR/bundle-3.2.1/prokop/updates/releases.json" <<'PY' ||
import json
import sys

site, *bundles = (json.load(open(path, encoding="utf-8")) for path in sys.argv[1:])
assert site["format"] == 3 and list(site) == ["format", "releases"], site
assert [entry["tag_name"] for entry in site["releases"]] == ["3.10.0", "3.2.1"], site
for bundle in bundles:
    (entry,) = bundle["releases"]
    assert entry in site["releases"], entry["tag_name"]
PY
  fail "releases.json differs from the catalog build-release-catalog.py writes"

# Failures leave no site at all, never a partial one.
must_fail() {
  local label="$1" releases="$2" output="$WORK_DIR/failed-$1"
  shift 2
  if "$PYTHON_BIN" "$BUILD_SITE" --output "$output" --releases-json "$releases" \
      --assets-dir "$WORK_DIR/assets" "$@" \
      >"$WORK_DIR/$label.log" 2>&1; then
    fail "$label: the site was built"
  fi
  grep -Fq 'FAIL:' "$WORK_DIR/$label.log" || fail "$label: no failure reason was printed"
  [[ ! -e "$output" ]] || fail "$label: a partial site was left behind"
  if find "$WORK_DIR" -maxdepth 1 -name '.site-*' | grep -q .; then
    fail "$label: a temporary site directory was left behind"
  fi
}

edit_releases() {
  "$PYTHON_BIN" - "$WORK_DIR/releases.json" "$WORK_DIR/$1.json" "$2" <<'PY'
import json
import sys

releases = json.load(open(sys.argv[1], encoding="utf-8"))
exec(sys.argv[3])
json.dump(releases, open(sys.argv[2], "w"))
PY
}

# The newest release (3.10.0) must be complete and valid: it is latest.json.
edit_releases missing 'releases[2]["assets"] = [a for a in releases[2]["assets"] if not a["name"].endswith("-x86_64-apk.tar.gz")]'
must_fail missing "$WORK_DIR/missing.json" --limit 2

edit_releases digest 'releases[2]["assets"][0]["digest"] = "sha256:" + "0" * 64'
must_fail digest "$WORK_DIR/digest.json"

edit_releases size 'releases[2]["assets"][1]["size"] += 1'
must_fail size "$WORK_DIR/size.json"

# An older release that is incomplete or fails verification must not block
# every later deploy: it is left out with a warning on stderr, never published,
# and the next older complete release takes its place within --limit.
must_skip() {
  local label="$1" releases="$2" skipped="$3" expected="$4" output="$WORK_DIR/skipped-$1"
  shift 4
  "$PYTHON_BIN" "$BUILD_SITE" --output "$output" --releases-json "$releases" \
      --assets-dir "$WORK_DIR/assets" "$@" \
      >"$WORK_DIR/$label.out" 2>"$WORK_DIR/$label.err" || {
    cat "$WORK_DIR/$label.out" "$WORK_DIR/$label.err" >&2
    fail "$label: a broken older release failed the whole site"
  }
  grep -Eq "^WARNING: skipping $skipped: " "$WORK_DIR/$label.err" ||
    fail "$label: no warning about skipping $skipped on stderr"
  [[ ! -e "$output/releases/$skipped" ]] || fail "$label: $skipped was published"
  [[ "$(cat "$output/LATEST")" == "3.10.0" ]] || fail "$label: LATEST is not 3.10.0"
  [[ "$(find "$output/releases" -mindepth 1 -maxdepth 1 -printf '%f\n' |
        sort -V -r | paste -sd, -)" == "$expected" ]] ||
    fail "$label: releases/ is not $expected"
  local version
  for version in ${expected//,/ }; do
    (cd "$output/releases/$version" && sha256sum --quiet -c SHA256SUMS) ||
      fail "$label: SHA256SUMS of $version does not match its packages"
  done
  "$PYTHON_BIN" - "$output/updates/releases.json" "$expected" <<'PY' ||
import json
import sys

site = json.load(open(sys.argv[1], encoding="utf-8"))
assert [entry["tag_name"] for entry in site["releases"]] == sys.argv[2].split(","), site
PY
    fail "$label: releases.json does not list exactly $expected"
}

edit_releases older-missing 'releases[1]["assets"] = [a for a in releases[1]["assets"] if not a["name"].endswith("-x86_64-apk.tar.gz")]'
must_skip older-missing "$WORK_DIR/older-missing.json" 3.2.1 3.10.0,3.2.0 --limit 2

# The mismatch is on the last package fetched, so the others were already
# copied into releases/3.2.0 and must be removed again.
edit_releases older-digest '[a for a in releases[0]["assets"] if a["name"] == "prokop-3.2.0-aarch64_cortex-a53-apk.tar.gz"][0]["digest"] = "sha256:" + "0" * 64'
must_skip older-digest "$WORK_DIR/older-digest.json" 3.2.0 3.10.0,3.2.1

edit_releases older-size '[a for a in releases[1]["assets"] if a["name"] == "prokop-core-3.2.1-x86_64"][0]["size"] += 1'
must_skip older-size "$WORK_DIR/older-size.json" 3.2.1 3.10.0,3.2.0 --limit 3

edit_releases none 'releases = [r for r in releases if r["draft"] or r["prerelease"] or r["tag_name"] in ("v3.0.0", "3.0.0-rc1")]'
must_fail none "$WORK_DIR/none.json"

edit_releases nodigest 'releases[2]["assets"][0]["digest"] = None'
must_fail nodigest "$WORK_DIR/nodigest.json"
edit_releases duplicate 'releases[2]["assets"].append(releases[2]["assets"][0])'
must_fail duplicate "$WORK_DIR/duplicate.json"
edit_releases noinstaller 'releases[2]["assets"] = [a for a in releases[2]["assets"] if a["name"] != "install.sh"]'
must_fail noinstaller "$WORK_DIR/noinstaller.json"

# A missing asset file is a failure too, not a skipped release.
mv "$WORK_DIR/assets/3.2.0/prokop-3.2.0-x86_64-ipk.tar.gz" "$WORK_DIR/prokop-3.2.0-x86_64-ipk.tar.gz"
must_fail absent "$WORK_DIR/releases.json" --limit 3
mv "$WORK_DIR/prokop-3.2.0-x86_64-ipk.tar.gz" "$WORK_DIR/assets/3.2.0/prokop-3.2.0-x86_64-ipk.tar.gz"

# An existing site is never overwritten or removed.
mkdir -p "$WORK_DIR/occupied"
printf 'keep\n' >"$WORK_DIR/occupied/file"
if build "$WORK_DIR/occupied" >/dev/null 2>&1; then
  fail "a non-empty output directory was overwritten"
fi
[[ "$(cat "$WORK_DIR/occupied/file")" == "keep" ]] || fail "the existing output was modified"

printf 'fork pages site checks passed\n'
