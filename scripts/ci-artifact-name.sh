#!/usr/bin/env bash
# Prints the CI artifact name for a platform:
#
#   scripts/ci-artifact-name.sh <platform>
#   → sound-babound-<version>-<sha7>-<platform>
#
# The platform is lowercase letters, digits and dashes (such as
# macos-universal, windows-x64 or linux-x64). The version comes from
# `cargo pkgid -p sound-babound`, the hash from `git rev-parse --short=7
# HEAD`, so nothing is taken from the event that started the run.
set -euo pipefail

repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"

die() {
    echo "$(basename "$0"): $*" >&2
    exit 1
}

(($# == 1)) || die "usage: $(basename "$0") <platform>"
platform="$1"
[[ "$platform" =~ ^[a-z0-9-]+$ ]] || die "the platform must match ^[a-z0-9-]+\$ (got '$platform')"

# `cargo pkgid` prints e.g. `path+file:///…/crates/app#sound-babound@0.1.0`.
pkgid="$(cargo pkgid -p sound-babound)" || die "cargo pkgid failed"
version="${pkgid##*[#@]}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]] ||
    die "cannot read the version from '$pkgid'"

sha="$(git rev-parse --short=7 HEAD)" || die "git rev-parse failed"
[[ "$sha" =~ ^[0-9a-f]{7,}$ ]] || die "not a commit hash: '$sha'"

echo "sound-babound-$version-$sha-$platform"
