#!/bin/sh
# Build, smoke-test and package a Telchar release on this Mac, and with
# --draft-upload create the draft GitHub release. See RELEASING.md.
#
#   scripts/release.sh VERSION [--dry-run | --draft-upload] [--targets "T1 T2"]
#
# VERSION is e.g. 0.2.0 or v0.2.0 and must match [workspace.package] in
# Cargo.toml. The four targets:
#
#   aarch64-apple-darwin, x86_64-apple-darwin   cargo build, with Xcode's SDK
#   aarch64-unknown-linux-musl,
#   x86_64-unknown-linux-musl                   cargo zigbuild: static, with zig
#                                               as the C compiler and linker
#                                               (bundled SQLite, ring, zstd)
#
# Results go to dist/<version>/: telchar-<version>-<target>.tar.gz, each
# holding telchar-<version>-<target>/ with the binary, Telchar's own tmux
# (libexec/telchar/tmux, D92), LICENSE, THIRD-PARTY-NOTICES.md, README.md,
# CHANGELOG.md and docs/, plus SHA256SUMS, BUILT-SHA256SUMS (the manifest the
# signing scripts check the draft against; its SHA-256 is printed at the end)
# and the rendered Homebrew formula.
# The text files and docs/ come from HEAD (git archive), so only committed,
# tracked files ship: nothing ignored or uncommitted in the working tree.
#
#   --dry-run       build, smoke-test and package, then print the gh command
#                   instead of running it. Never talks to GitHub. (Default;
#                   it also overrides --draft-upload.)
#   --draft-upload  also run `gh release create vVERSION --draft --verify-tag`
#                   with the tarballs, SHA256SUMS and BUILT-SHA256SUMS. Needs a clean tree at
#                   the pushed tag vVERSION, and a release key in
#                   crates/telchar/src/release_key.pub. The draft stays
#                   a draft: scripts/sign-macos.sh signs its macOS binaries
#                   on the mini, scripts/sign-release.sh adds
#                   SHA256SUMS.minisig on the minisign Mac, and only then is it
#                   published.
#   --targets "..." build only these targets (smoke tests and packaging too);
#                   only allowed with --dry-run.
#
# Environment:
#   TELCHAR_REPO               GitHub repo (default reka18/telchar-code)
#   MACOSX_DEPLOYMENT_TARGET     oldest macOS the binaries run on (default 11.0)
#   TELCHAR_SKIP_DOCKER=1      don't run the Linux binaries in containers
#   TELCHAR_SKIP_LINKS=1       don't check the outside links the binary shows
#                                (telchar debug links --check; a broken one
#                                stops a --draft-upload)
#
# One-time setup (Apple Silicon Mac with Xcode or its command line tools):
#
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin \
#     aarch64-unknown-linux-musl x86_64-unknown-linux-musl
#   brew install zig
#   cargo install --locked cargo-zigbuild
#   brew install gh && gh auth login   # only for --draft-upload
#
# Docker Desktop is optional: with it, each Linux binary also runs in Alpine
# and Debian containers of its architecture.
set -eu

die() { printf 'release: error: %s\n' "$*" >&2; exit 1; }
say() { printf '\n== %s\n' "$*" >&2; }

usage="usage: $0 VERSION [--dry-run | --draft-upload] [--targets \"T1 T2\"]"
[ $# -ge 1 ] || die "$usage"
version="${1#v}"
shift
mode="dry-run"
dry=no
all="aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl"
targets="$all"
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run) dry=yes ;;
        --draft-upload) mode=upload ;;
        --targets)
            [ $# -ge 2 ] || die "--targets needs a list"
            targets="$2"
            shift
            ;;
        *) die "$usage" ;;
    esac
    shift
done
# --dry-run wins over --draft-upload, whatever the order.
[ "$dry" = yes ] && mode="dry-run"
if [ "$mode" = upload ] && [ "$targets" != "$all" ]; then
    die "--targets is only for dry runs; a release has all four targets"
fi
for t in $targets; do
    case " $all " in
        *" $t "*) ;;
        *) die "unknown target: $t (expected one of: $all)" ;;
    esac
done

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
repo="${TELCHAR_REPO:-reka18/telchar-code}"
tag="v${version}"
dist="${root}/dist/${version}"
target_dir="${CARGO_TARGET_DIR:-${root}/target}"
# Telchar's own tmux per target (D92), built by scripts/build-tmux.sh.
tmux_dir="${root}/dist/tmux-${version}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"

# ---------------------------------------------------------------- preflight

[ "$(uname -s)" = Darwin ] || die "release.sh runs on macOS (it builds the macOS binaries natively)"
crate_version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
[ -n "$crate_version" ] || die "no version in [workspace.package] in Cargo.toml"
[ "$version" = "$crate_version" ] || die "version $version does not match Cargo.toml's $crate_version"

missing=""
need() { command -v "$1" >/dev/null 2>&1 || missing="${missing}
  $1: $2"; }
need cargo "install Rust with rustup (https://rustup.rs)"
need rustup "install Rust with rustup (https://rustup.rs)"
need xcrun "install Xcode or run: xcode-select --install"
need shasum "part of macOS"
need git "install Xcode or run: xcode-select --install"
case "$targets" in
    *linux*)
        need zig "brew install zig"
        cargo zigbuild --help >/dev/null 2>&1 || missing="${missing}
  cargo-zigbuild: cargo install --locked cargo-zigbuild"
        ;;
esac
[ "$mode" = upload ] && need gh "brew install gh && gh auth login"
installed=$(rustup target list --installed 2>/dev/null || true)
for t in $targets; do
    printf '%s\n' "$installed" | grep -qx "$t" || missing="${missing}
  rust target $t: rustup target add $t"
done
[ -z "$missing" ] || die "missing tools (one-time setup):${missing}"

# A draft is uploaded only when the signing step can follow: the binaries
# pin a release key (release_key.pub) and sign-release.sh signs SHA256SUMS
# with it. Without a pinned key there would be nothing to sign with.
keys=$(grep -v -e '^[[:space:]]*#' -e '^[[:space:]]*$' -e '^PLACEHOLDER$' \
    crates/telchar/src/release_key.pub || true)
if [ -z "$keys" ]; then
    [ "$mode" = upload ] && die "no release key in crates/telchar/src/release_key.pub, so this release could not be signed; generate one first (RELEASING.md, \"Signing the checksums\")"
    printf 'release: note: no release key yet; a --draft-upload would refuse (RELEASING.md)\n' >&2
fi
sdk=$(xcrun --sdk macosx --show-sdk-path 2>/dev/null) || die "no macOS SDK: install Xcode or run xcode-select --install"

if [ "$mode" = upload ]; then
    [ -z "$(git status --porcelain)" ] || die "the working tree is not clean"
    git rev-parse -q --verify "refs/tags/${tag}" >/dev/null || die "no tag ${tag}; tag and push it first (RELEASING.md)"
    [ "$(git rev-parse HEAD)" = "$(git rev-parse "${tag}^{commit}")" ] || die "HEAD is not at ${tag}"
    gh auth status >/dev/null 2>&1 || die "gh is not logged in: gh auth login"
fi

# ---------------------------------------------------------------- links

# Every outside page the binary shows or opens (API key pages, setup and
# help pages) must still be there: a provider that moved a page would ship
# a dead link. Gone pages stop an upload; a dry run only reports them.
# Pages that moved permanently, block scripts or had a server error are
# warnings to look at. TELCHAR_SKIP_LINKS=1 skips this (offline).
if [ "${TELCHAR_SKIP_LINKS:-}" = 1 ]; then
    printf 'release: note: TELCHAR_SKIP_LINKS=1, outside links not checked\n' >&2
else
    say "outside links"
    if ! cargo run --locked -q -p telchar -- debug links --check >&2; then
        [ "$mode" = upload ] && die "outside links are broken (above); fix them, or set TELCHAR_SKIP_LINKS=1 when offline"
        printf 'release: warning: outside links are broken (above); an upload would stop here\n' >&2
    fi
fi

# ---------------------------------------------------------------- build

# Every binary carries the commit it's built from as its build id, and
# `telchar --version` shows it (D85); the smoke tests below check for
# exactly that line.
build_id=$(git rev-parse --short=12 HEAD) || die "can't read the commit to build"
TELCHAR_BUILD_ID="$build_id"
export TELCHAR_BUILD_ID

for t in $targets; do
    say "build $t"
    case "$t" in
        *apple-darwin) SDKROOT="$sdk" cargo build --release --locked -p telchar --target "$t" ;;
        *linux-musl) cargo zigbuild --release --locked -p telchar --target "$t" ;;
    esac
    # Telchar's own tmux for background sessions (D92).
    say "build tmux $t"
    scripts/build-tmux.sh "$t" "${tmux_dir}/${t}"
done

# ---------------------------------------------------------------- smoke tests

docker_ok=no
if [ "${TELCHAR_SKIP_DOCKER:-}" != 1 ] && command -v docker >/dev/null 2>&1 \
    && docker info >/dev/null 2>&1; then
    docker_ok=yes
fi

expect="telchar ${version} (${build_id})"
check_output() { # TARGET HOW OUTPUT
    [ "$3" = "$expect" ] || die "$1 ($2) printed '$3', expected '$expect'"
    printf '  %s: %s ok\n' "$2" "$3" >&2
}

for t in $targets; do
    say "smoke test $t"
    tmux_bin="${tmux_dir}/${t}/tmux"
    [ -x "$tmux_bin" ] || die "$tmux_bin was not built"
    case "$t" in
        aarch64-apple-darwin) "$tmux_bin" -V >&2 || die "$t tmux did not run" ;;
        x86_64-apple-darwin)
            if [ -e /Library/Apple/usr/libexec/oah/libRosettaRuntime ]; then
                arch -x86_64 "$tmux_bin" -V >&2 || die "$t tmux did not run"
            fi
            ;;
        *linux-musl)
            file "$tmux_bin" | grep -q 'statically linked' || die "$tmux_bin is not statically linked"
            if [ "$docker_ok" = yes ]; then
                case "$t" in
                    aarch64*) platform=linux/arm64 ;;
                    *) platform=linux/amd64 ;;
                esac
                docker run --rm --network none --platform "$platform" \
                    -v "${tmux_dir}/${t}:/tmux:ro" alpine:3.20 /tmux/tmux -V >&2 \
                    || die "$t tmux did not run in alpine ($platform)"
            fi
            ;;
    esac
    bin="${target_dir}/${t}/release/telchar"
    [ -x "$bin" ] || die "$bin was not built"
    file "$bin" >&2
    printf '  size: %s bytes\n' "$(wc -c < "$bin" | tr -d ' ')" >&2
    case "$t" in
        aarch64-apple-darwin)
            check_output "$t" native "$("$bin" --version)"
            ;;
        x86_64-apple-darwin)
            # Rosetta's runtime; /usr/bin tools are arm64e-only, so they
            # can't serve as the probe.
            if [ -e /Library/Apple/usr/libexec/oah/libRosettaRuntime ]; then
                check_output "$t" rosetta "$(arch -x86_64 "$bin" --version)"
            else
                printf '  Rosetta is not installed (softwareupdate --install-rosetta); not running it\n' >&2
            fi
            ;;
        *linux-musl)
            file "$bin" | grep -Eq 'statically linked|static-pie linked' || die "$bin is not statically linked"
            printf '  statically linked: ok\n' >&2
            if [ "$docker_ok" = yes ]; then
                case "$t" in
                    aarch64*) platform=linux/arm64 ;;
                    *) platform=linux/amd64 ;;
                esac
                for image in alpine:3.20 debian:12-slim; do
                    out=$(docker run --rm --network none --platform "$platform" \
                        -v "${target_dir}/${t}/release:/release:ro" "$image" \
                        /release/telchar --version) || die "$t did not run in $image ($platform)"
                    check_output "$t" "$image $platform" "$out"
                done
            else
                printf '  Docker is not available; not running it\n' >&2
            fi
            ;;
    esac
done

# ---------------------------------------------------------------- package

say "package into dist/${version}"
rm -rf "$dist"
mkdir -p "$dist"
for t in $targets; do
    name="telchar-${version}-${t}"
    mkdir "${dist}/${name}"
    cp "${target_dir}/${t}/release/telchar" "${dist}/${name}/"
    # Beside it, where every install looks for it: libexec/telchar/tmux.
    mkdir -p "${dist}/${name}/libexec/telchar"
    cp "${tmux_dir}/${t}/tmux" "${dist}/${name}/libexec/telchar/tmux"
    chmod 755 "${dist}/${name}/libexec/telchar/tmux"
    # The README links into docs/, so ship the guide too. Only what HEAD
    # tracks: an ignored or untracked file under docs/ never ships.
    git archive --format=tar HEAD LICENSE THIRD-PARTY-NOTICES.md README.md CHANGELOG.md docs \
        | tar -x -C "${dist}/${name}"
    # No AppleDouble files, extended attributes or local user names.
    COPYFILE_DISABLE=1 tar -C "$dist" --no-xattrs --no-mac-metadata \
        --uid 0 --gid 0 --uname root --gname root \
        -czf "${dist}/${name}.tar.gz" "$name"
    rm -rf "${dist:?}/${name}"
done
(cd "$dist" && shasum -a 256 telchar-*.tar.gz > SHA256SUMS)
cat "${dist}/SHA256SUMS" >&2
count=$(wc -l < "${dist}/SHA256SUMS" | tr -d ' ')
for t in $targets; do
    tar -tzf "${dist}/telchar-${version}-${t}.tar.gz" \
        | grep -qx "telchar-${version}-${t}/telchar" || die "the ${t} tarball has no binary"
done

# BUILT-SHA256SUMS: what this Mac built, for the signing Macs to check the
# draft against (the draft itself is not trusted). Each tarball's hash, and
# for the macOS ones each member as tar lists it, with its file's hash (a
# folder gets 64 dashes): sign-macos.sh replaces only the binary, so
# sign-release.sh can check that nothing else changed. Its own SHA-256 is
# printed below and must reach the signing Macs another way than the draft
# (RELEASING.md, "Checklist").
# >>> built manifest (tests run this part on its own)
built="${dist}/BUILT-SHA256SUMS"
: > "${built}.tmp"
for t in $targets; do
    name="telchar-${version}-${t}"
    (cd "$dist" && shasum -a 256 "${name}.tar.gz") >> "${built}.tmp"
    case "$t" in
        *apple-darwin)
            x=$(mktemp -d)
            tar -xzf "${dist}/${name}.tar.gz" -C "$x"
            tar -tzf "${dist}/${name}.tar.gz" | LC_ALL=C sort | while IFS= read -r m; do
                case "$m" in
                    */) h=$(printf '%064d' 0 | tr 0 -) ;;
                    *) h=$(shasum -a 256 "$x/$m" | cut -c1-64) ;;
                esac
                printf '%s  %s.tar.gz//%s\n' "$h" "$name" "$m"
            done >> "${built}.tmp"
            rm -rf "$x"
            ;;
    esac
done
LC_ALL=C sort -k 2 "${built}.tmp" > "$built"
rm -f "${built}.tmp"
built_sha=$(shasum -a 256 "$built" | cut -c1-64)
# <<< built manifest

# The formula and install.sh must work with what was built.
if [ "$targets" = "$all" ]; then
    [ "$count" -eq 4 ] || die "expected 4 tarballs, found $count"
    scripts/update-homebrew.sh "$version" "${dist}/SHA256SUMS" "${dist}/telchar.rb"
    printf '  rendered dist/%s/telchar.rb\n' "$version" >&2
fi
case " $targets " in
    *" aarch64-apple-darwin "*)
        say "install.sh from dist/${version}"
        # >>> install check
        # Nothing is signed yet (that happens on the signing Macs), and
        # install.sh refuses an unsigned release. So it runs against a copy
        # of the files signed with a throwaway key, and a copy of install.sh
        # that trusts only that key: the signature check still runs, and the
        # real install.sh and release key are untouched.
        check_dir=$(mktemp -d)
        bin_dir="${check_dir}/bin"
        mkdir "${check_dir}/release" "$bin_dir"
        cp "${dist}/SHA256SUMS" "${dist}/telchar-${version}-aarch64-apple-darwin.tar.gz" "${check_dir}/release/"
        if command -v minisign >/dev/null 2>&1; then
            minisign -G -W -p "${check_dir}/check.pub" -s "${check_dir}/check.key" >/dev/null
            minisign -S -s "${check_dir}/check.key" -m "${check_dir}/release/SHA256SUMS" \
                -t "telchar ${version} SHA256SUMS" >/dev/null
            check_key=$(sed -n 2p "${check_dir}/check.pub")
            sed "s|^RELEASE_KEYS=.*|RELEASE_KEYS=\"${check_key}\"|" install.sh > "${check_dir}/install.sh"
            grep -q "^RELEASE_KEYS=\"${check_key}\"$" "${check_dir}/install.sh" \
                || die "could not point the install.sh copy at the throwaway key"
        else
            printf '  note: minisign is not installed; install.sh checks SHA256SUMS only\n' >&2
            cp install.sh "${check_dir}/install.sh"
        fi
        # Telchar installed on this Mac is no reason to stop: this copy
        # goes to a folder of its own and is removed after.
        TELCHAR_VERSION="$version" TELCHAR_BASE_URL="file://${check_dir}/release" \
            TELCHAR_INSTALL_DIR="$bin_dir" TELCHAR_NO_PROMPT=1 TELCHAR_INSTALL_ANYWAY=1 \
            sh "${check_dir}/install.sh"
        installed=$("${bin_dir}/telchar" --version)
        rm -rf "$check_dir"
        # <<< install check
        check_output aarch64-apple-darwin install.sh "$installed"
        ;;
esac

# ---------------------------------------------------------------- release

set -- "${dist}"/telchar-*.tar.gz "${dist}/SHA256SUMS" "$built"
built_note() {
    printf '\nBUILT-SHA256SUMS sha256: %s\n' "$built_sha" >&2
    printf '  Give this hash to the signing Macs yourself (not through the draft):\n' >&2
    printf '  TELCHAR_BUILT_SUMS_SHA256=%s\n' "$built_sha" >&2
}
if [ "$mode" = dry-run ]; then
    say "dry run: not creating a release. With --draft-upload this runs:"
    printf '  gh release create %s --repo %s --draft --verify-tag --title "Telchar %s" --generate-notes \\\n' \
        "$tag" "$repo" "$tag" >&2
    for f in "$@"; do printf '    %s\n' "${f#"${root}/"}" >&2; done
    built_note
    exit 0
fi

say "create the draft release ${tag}"
gh release create "$tag" "$@" --repo "$repo" --draft --verify-tag \
    --title "Telchar ${tag}" --generate-notes
say "done: the draft ${tag} is NOT signed yet, and stays a draft. Next:"
printf '  1. on the mini:         TELCHAR_BUILT_SUMS_SHA256=%s scripts/sign-macos.sh %s   (Developer ID, notarization, final SHA256SUMS)\n' "$built_sha" "$tag" >&2
printf '  2. on the minisign Mac: TELCHAR_BUILT_SUMS_SHA256=%s TELCHAR_TEAM_ID=<team> scripts/sign-release.sh %s (minisign: uploads SHA256SUMS.minisig)\n' "$built_sha" "$tag" >&2
printf '  3. check and publish (RELEASING.md, "Checklist")\n' >&2
built_note
