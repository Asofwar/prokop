#!/usr/bin/env bash
# shellcheck disable=SC2016 # Match literal GitHub expressions and shell code.
set -eo pipefail

workflow="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.github/workflows/build.yml"

if grep -Fiq 'sourceforge' "$workflow"; then
  echo 'Build workflow must leave SourceForge publication to GitHub Integration' >&2
  exit 1
fi

grep -Eq '^        uses: softprops/action-gh-release@v[0-9]+\.[0-9]+\.[0-9]+$' "$workflow"
grep -Fq './ops/hosting/prepare-release.sh "$VERSION"' "$workflow"
grep -Fq 'name: timeweb-files-${{ needs.preparation.outputs.version }}' "$workflow"
grep -Fq './filtered-bin/release/*' "$workflow"
grep -Fq './filtered-bin/hosting/*.tar.gz' "$workflow"
grep -Fq 'elif [ -f "docs/releases/$VERSION.md" ]; then' "$workflow"
grep -Fq 'RAW_RELEASE_NOTES="$(cat "docs/releases/$VERSION.md")"' "$workflow"

# The bundle and its catalog describe the fork's channel and releases.
grep -Fq 'PROKOP_RELEASE_BASE_URL: https://asofwar.github.io/prokop' "$workflow"
grep -Fq 'PROKOP_RELEASE_REPO: ${{ github.repository }}' "$workflow"
grep -Fq 'GITHUB_TOKEN: ${{ github.token }}' "$workflow"
# Every release carries the installer of its own commit, which the GitHub
# Releases one-liner and the Pages channel serve.
grep -Fq 'target_commitish: ${{ needs.preparation.outputs.commitish }}' "$workflow"
grep -Fq 'mv filtered-bin/set/bundles filtered-bin/release' "$workflow"
grep -Fq 'name: prokop-core-linux-musl' "$workflow"
! grep -Fxq '            ./install.sh' "$workflow" || exit 1
grep -Fq 'fail_on_unmatched_files: true' "$workflow"
# Pages deploys only from the default branch; tag runs must not try.
if grep -Fq -e 'deploy-pages' -e 'github-pages' "$workflow"; then
  echo 'Build workflow must leave the Pages deployment to pages.yml' >&2
  exit 1
fi
if grep -Fq -e 'fold8.ru' -e 'slayer326' "$workflow"; then
  echo 'Build workflow still points at the upstream release channel' >&2
  exit 1
fi

# Rust previews are built independently. Never feed a dev tag to the
# stable release action, its installer, or the Pages bundle.
root="$(cd "$(dirname "$workflow")/../.." && pwd)"
preview="$root/.github/workflows/rust-core.yml"
# Only numeric tags may reach the stable release workflow.
[[ $(sed -n '/^    tags:$/,/^  workflow_dispatch:/{ /^      - /p; }' "$workflow") == "      - '[0-9]+.[0-9]+.[0-9]+'" ]]
grep -Fxq "      - '[0-9]+.[0-9]+.[0-9]+-dev.[0-9]+'" "$preview"
if grep -Fq 'contents: write' "$preview" ||
   grep -Fq 'prerelease: false' "$preview"; then
  echo "Rust preview must only stage artifacts" >&2
  exit 1
fi
grep -Fq 'bash rust/package.sh "$GITHUB_REF_NAME"' "$preview"
grep -Fq 'uses: ./.github/workflows/frontend-ci.yml' "$preview"
grep -Fq 'uses: ./.github/workflows/backend-ci.yml' "$preview"

# Reject mismatched tags before reading any binary or downloading an SDK.
rc=0
bash "$root/rust/package.sh" 0.0.0-dev.0 >/dev/null 2>&1 || rc=$?
[[ $rc == 2 ]] || { echo "wrong preview tag accepted or checked too late" >&2; exit 1; }
# build.sh supports both release channels. Only stable tags can publish.
grep -Fq '^3\.[0-9]+\.[0-9]+$' "$workflow"
grep -Fq '$(cat RELEASE_VERSION)' "$workflow"

printf 'release workflow checks passed\n'
