#!/usr/bin/env bash
# Build only the committed Contacts tree. Both images resolve their own pinned dependencies.
set -euo pipefail
cd "$(dirname "$0")/.."
revision=$(git rev-parse --verify --end-of-options "${1:-HEAD}^{commit}")
tag=${2:-qualification-${revision:0:12}}
root=$(mktemp -d "${TMPDIR:-/tmp}/fp-contacts-scaffold.XXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
git archive "$revision" | tar -xf - -C "$root"
docker build -t "fp-contacts:$tag" "$root"
docker build -t "fp-contacts-web:$tag" -f "$root/Web.Dockerfile" "$root"
printf 'Built Contacts from %s as %s\n' "$revision" "$tag"
