#!/usr/bin/env bash
# Bump the workspace version using Mankong's base-100 scheme.
#
#  0.0.1 -> 0.0.2 -> ... -> 0.0.99 -> 0.1.0 -> ... -> 0.99.99 -> 1.0.0
#
# Usage:
#   ./scripts/bump-version.sh                 # bump Cargo.toml and refresh Cargo.lock
#   ./scripts/bump-version.sh --dry-run       # print the next version only
#   ./scripts/bump-version.sh --manifest PATH --no-lock
set -euo pipefail

usage() {
    sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
}

manifest=""
update_lock=1
dry_run=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --manifest)
            manifest="${2:?--manifest needs a path}"
            shift 2
            ;;
        --no-lock)
            update_lock=0
            shift
            ;;
        --dry-run)
            dry_run=1
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -z "$manifest" ]]; then
    manifest="$root/Cargo.toml"
elif [[ "$manifest" != "$root/Cargo.toml" ]]; then
    # Fixtures must never touch the real lockfile.
    update_lock=0
fi

current="$(
    awk '
        /^\[workspace\.package\]/ { section = 1; next }
        /^\[/ { section = 0 }
        section && /^version = "/ {
            value = $0
            sub(/^version = "/, "", value)
            sub(/"$/, "", value)
            print value
            exit
        }
    ' "$manifest"
)"

if [[ ! "$current" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
    echo "unsupported workspace version: '${current}'" >&2
    exit 1
fi

major="${BASH_REMATCH[1]}"
minor="${BASH_REMATCH[2]}"
patch="${BASH_REMATCH[3]}"

for part in "$minor" "$patch"; do
    if ((part > 99)); then
        echo "version component ${part} exceeds 99; base-100 scheme violated" >&2
        exit 1
    fi
done

patch=$((patch + 1))
if ((patch > 99)); then
    patch=0
    minor=$((minor + 1))
fi
if ((minor > 99)); then
    minor=0
    major=$((major + 1))
fi

next="${major}.${minor}.${patch}"

if ((dry_run)); then
    echo "$next"
    exit 0
fi

tmp="$(mktemp "${manifest}.XXXXXX")"
awk -v new_version="$next" '
    /^\[workspace\.package\]/ { section = 1; print; next }
    /^\[/ { section = 0 }
    section && /^version = "/ && !done {
        sub(/^version = "[^"]*"/, "version = \"" new_version "\"")
        done = 1
    }
    { print }
' "$manifest" >"$tmp"
mv "$tmp" "$manifest"

if ((update_lock)); then
    (cd "$root" && cargo update --workspace >/dev/null)
fi

echo "${current} -> ${next}"
echo "tag: v${next}"
