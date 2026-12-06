#!/usr/bin/env bash
# Installs the Rust toolchain the workspace names as its `rust-version`
# ([workspace.package] in Cargo.toml), with rustup's minimal profile plus
# rustfmt and clippy, and the given targets:
#
#   scripts/ci-toolchain.sh [--print] [target…]
#
# --print prints the version and stops (nothing is installed).
#
# Only when GITHUB_ENV is set (a GitHub Actions step) does it append
# RUSTUP_TOOLCHAIN=<version> and RUSTC_VERSION=<rustc -V version> to that
# file, so later steps, and every process they start, use that toolchain.
# It never runs `rustup default`: run locally, it installs the toolchain and
# changes no default.
set -euo pipefail

repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

die() {
    echo "$(basename "$0"): $*" >&2
    exit 1
}

print_only=0
if [[ "${1:-}" == "--print" ]]; then
    print_only=1
    shift
fi
for target in "$@"; do
    [[ "$target" =~ ^[a-z0-9_]+(-[a-z0-9_.]+)+$ ]] || die "not a target triple: '$target'"
done

cargo_toml="$repo/Cargo.toml"
[[ -f "$cargo_toml" ]] || die "no $cargo_toml"
# The first `rust-version = "…"` of the [workspace.package] table.
version="$(awk '
    /^[[:space:]]*\[/ {
        in_table = ($0 ~ /^[[:space:]]*\[workspace\.package\][[:space:]]*(#.*)?$/)
        next
    }
    in_table && /^[[:space:]]*rust-version[[:space:]]*=/ {
        value = $0
        sub(/^[^=]*=[[:space:]]*"/, "", value)
        sub(/"[[:space:]]*(#.*)?$/, "", value)
        print value
        exit
    }
' "$cargo_toml")"
[[ "$version" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] ||
    die "no valid rust-version in [workspace.package] of $cargo_toml (read: '$version')"

if ((print_only)); then
    echo "$version"
    exit 0
fi

install=(rustup toolchain install "$version" --profile minimal --no-self-update -c rustfmt -c clippy)
for target in "$@"; do
    install+=(-t "$target")
done
"${install[@]}"

if [[ -n "${GITHUB_ENV:-}" ]]; then
    rustc_version="$(RUSTUP_TOOLCHAIN="$version" rustc -V)" || die "rustc $version does not run"
    read -r _ rustc_version _ <<<"$rustc_version"
    [[ "$rustc_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "cannot read the rustc version"
    {
        echo "RUSTUP_TOOLCHAIN=$version"
        echo "RUSTC_VERSION=$rustc_version"
    } >>"$GITHUB_ENV"
    echo "toolchain $version (rustc $rustc_version) set for the following steps"
fi
