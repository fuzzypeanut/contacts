#!/usr/bin/env bash
# Platform compatibility (pinned suite manifest plus a scheduled run against the latest platform).
#   bash tests/compat.sh [pinned|latest] [service|browser]
#     pinned   against the platform commit pinned in compat/suite.json (default)
#     latest   against the newest platform: its latest v* release tag, else main
#     service  Rust unit tests, the signed manifest against the platform schema, the service suite and the
#              retained-data upgrade from this repository's main
#     browser  signed module in Shell with local session and catalog fixtures
# Everything runs in pinned containers; the host needs only Docker (with Compose), bash, git and tar.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
mode=${1:-pinned}
suites=${2:-service}
rust=$(sed -n 's/^FROM \(rust@sha256:[0-9a-f]*\) AS build$/\1/p' Dockerfile)
contacts_repository=https://github.com/fuzzypeanut/contacts
suite() { sed -n "s/.*\"$1\": \"\([^\"]*\)\".*/\1/p" compat/suite.json | head -1; }
repository=$(suite repository)
pinned=$(suite commit)
sdk_pin=$(sed -n 's/^fuzzypeanut-sdk = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)
design_pin=$(sed -n 's/^ARG FP_PLATFORM_COMMIT=\([0-9a-f]*\)$/\1/p' Web.Dockerfile)
work=$(mktemp -d "${TMPDIR:-/tmp}/fp-contacts-compat.XXXXXXXX")
tag="fp-contacts-compat-$(basename "$work" | cut -d . -f 2 | tr '[:upper:]' '[:lower:]')"
built=()
cleanup() {
    if ((${#built[@]})); then docker image rm --no-prune "${built[@]}" >/dev/null 2>&1 || true; fi
    rm -rf -- "$work" 2>/dev/null || docker run --rm --network none -v "$work:/work" --entrypoint sh "$rust" -c 'rm -rf /work/* /work/.[!.]*' || true
    rm -rf -- "$work" 2>/dev/null || true
}
trap cleanup EXIT
step() { printf '\n== %s\n' "$*"; }
# Runs one image build without its output. A build that fails shows the last 60 lines.
build() {
    docker build "$@" >"$work/build.log" 2>&1 && return
    echo "FAIL docker build $*. Its last lines:"
    tail -n 60 "$work/build.log"
    return 1
}
usage() { echo "usage: bash tests/compat.sh [pinned|latest] [service|browser]" >&2; exit 2; }
case "$suites" in all|service|browser) ;; *) usage ;; esac
[[ -n "$rust" ]] || { echo "FAIL could not read the Rust build image from Dockerfile"; exit 1; }

case "$mode" in
    pinned)
        commit=$pinned
        [[ "$sdk_pin" == "$pinned" && "$design_pin" == "$pinned" ]] || {
            echo "FAIL Cargo.toml pins the SDK at $sdk_pin and Web.Dockerfile the design system at $design_pin,"
            echo "     but compat/suite.json pins the platform at $pinned"; exit 1; }
        echo "PASS the SDK and design-system pins match the suite manifest ($pinned)" ;;
    latest)
        latest=$(git ls-remote --tags --refs "$repository" 'v*' | sed 's|.*refs/tags/||' | sort -V | tail -1)
        if [[ -n "$latest" ]]; then
            # An annotated tag's peeled entry (^{}) names its commit; a lightweight tag names it directly.
            commit=$(git ls-remote "$repository" "refs/tags/$latest" "refs/tags/$latest^{}" | sort -k2 | tail -1 | cut -f1)
        else
            latest=main
            commit=$(git ls-remote "$repository" refs/heads/main | cut -f1)
        fi
        echo "Latest platform: $latest at $commit (pinned: $pinned)" ;;
    *) usage ;;
esac
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "FAIL could not resolve the platform commit"; exit 1; }

step "Dependency boundary"
# PRD 0052 acceptance 3: no path, submodule or relative-copy dependency on the platform repository.
if grep -nE '(^|[{ ,])path *=' Cargo.toml || grep -nE '"(file|link):' package.json || [[ -e .gitmodules ]] \
    || [[ -e components ]] || [[ -e design-system ]]; then
    echo "FAIL Contacts must not depend on platform source by path, copy or submodule"; exit 1
fi
echo "PASS no path, file or submodule dependencies and no copied platform source"

step "Platform $commit"
git init -q "$work/platform"
git -C "$work/platform" fetch -q --depth 1 "$repository" "$commit"
git -C "$work/platform" -c advice.detachedHead=false checkout -q FETCH_HEAD
echo "PASS fetched the platform at $commit"

step "Build Contacts against the platform's SDK and design system at $commit"
mkdir "$work/src" "$work/cargo-home" "$work/dist"
tar --exclude=./.git --exclude=./target --exclude=./node_modules --exclude=./dist -cf - . | tar -x -C "$work/src"
if [[ "$commit" != "$sdk_pin" ]]; then
    sed -i "s|^\(fuzzypeanut-sdk = .*rev = \"\)[0-9a-f]*\"|\1$commit\"|" "$work/src/Cargo.toml"
    docker run --rm --user "$(id -u):$(id -g)" -e CARGO_HOME=/cargo -v "$work/cargo-home:/cargo" -v "$work/src:/src" -w /src \
        "$rust" cargo update -q -p fuzzypeanut-sdk
fi
build -t "$tag-contacts" "$work/src"
built+=("$tag-contacts")
build --build-arg "FP_PLATFORM_COMMIT=$commit" -f "$work/src/Web.Dockerfile" -t "$tag-web" "$work/src"
built+=("$tag-web")
cid=$(docker create "$tag-web" none)
docker cp "$cid:/dist/." "$work/dist/"
docker rm "$cid" >/dev/null
# A disposable Dockerfile copy bounds the platform build's parallelism without changing its release build.
awk '{print} /^FROM .* AS .*$/ {print "ENV CARGO_BUILD_JOBS=4"}' "$work/platform/components/authorization/Dockerfile" >"$work/authorization.Dockerfile"
build -f "$work/authorization.Dockerfile" -t "$tag-authorization" "$work/platform/components/authorization"
built+=("$tag-authorization")
echo "PASS built the Contacts service and module and the platform's Authorization at $commit"

if [[ "$suites" == browser ]]; then
    step "Signed Contacts module in the Shell frontend"
    build --target web --build-arg FP_GATEWAY_IMAGE=scratch -f "$work/platform/components/shell/Dockerfile" \
        -t "$tag-shell" "$work/platform"
    built+=("$tag-shell")
    build -f "$work/platform/components/shell/tests/Dockerfile" -t "$tag-browser" "$work/platform/components/shell"
    built+=("$tag-browser")
    FP_CONTACTS_SIGNED_BROWSER=1 FP_TEST_SHELL_WEB_IMAGE="$tag-shell" FP_TEST_BROWSER_IMAGE="$tag-browser" \
        FP_PLATFORM_DIR="$work/platform" FP_TEST_CONTACTS_IMAGE="$tag-contacts" \
        FP_TEST_AUTHORIZATION_IMAGE="$tag-authorization" FP_TEST_DIST="$work/dist" bash tests/run.sh
    exit 0
fi

step "Previous Contacts release for the retained-data upgrade"
# The previous release is this repository's main until the change under test merges.
git init -q "$work/base-repo"
git -C "$work/base-repo" fetch -q --depth 1 "$contacts_repository" main
base=$(git -C "$work/base-repo" rev-parse FETCH_HEAD)
mkdir "$work/base"
if git -C "$work/base-repo" cat-file -e FETCH_HEAD:compat/suite.json 2>/dev/null; then
    git -C "$work/base-repo" archive FETCH_HEAD | tar -x -C "$work/base"
    build -t "$tag-base" "$work/base"
else
    # main still has the platform layout it was split with: build it next to the platform's Rust SDK.
    mkdir -p "$work/base/components/contacts-starter"
    git -C "$work/base-repo" archive FETCH_HEAD | tar -x -C "$work/base/components/contacts-starter"
    cp -a "$work/platform/components/sdk-rust" "$work/base/components/sdk-rust"
    build -f "$work/base/components/contacts-starter/Dockerfile" -t "$tag-base" "$work/base"
fi
built+=("$tag-base")
echo "PASS built the previous Contacts release from main at $base"
export FP_PLATFORM_DIR="$work/platform" FP_TEST_CONTACTS_IMAGE="$tag-contacts" FP_TEST_AUTHORIZATION_IMAGE="$tag-authorization" \
    FP_TEST_DIST="$work/dist"

step "Rust unit tests"
build --target test "$work/src"
echo "PASS Contacts unit tests with the SDK at $commit"

step "Signed manifest against the platform's schema"
bash tests/manifest.sh

step "Service suite and retained-data upgrade against Authorization and the PostgreSQL deployment at $commit"
FP_TEST_CONTACTS_UPGRADE_IMAGE="$tag-base" bash tests/run.sh

step "Regression tests (tests/compat)"
count=0
for test in tests/compat/*.sh; do
    [[ -e "$test" ]] || continue
    FP_PLATFORM_COMMIT="$commit" FP_COMPAT_MODE="$mode" bash "$test"
    echo "PASS $test"
    count=$((count + 1))
done
echo "PASS $count compatibility regression tests"

echo
echo "NOT RUN here: installation of Contacts through Registry admission and the controller. The Release workflow's"
echo "        install job does that with a dry-run release on the pinned platform (tests/install.sh); no release of"
echo "        Contacts or the platform is published yet (PRD 0040, PRD 0052 D-3, R-6)."
echo "Run the isolated browser suites separately with bash tests/compat.sh pinned browser."
printf '\nCompatibility checks (%s) passed against platform %s (%s).\n' "$suites" "$commit" "$mode"
