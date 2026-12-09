#!/bin/sh
# Install Telchar from GitHub Releases.
#
#   curl -fsSL https://raw.githubusercontent.com/reka18/telchar-code/main/install.sh | sh
#
# Environment:
#   TELCHAR_VERSION      version to install, e.g. 0.1.0 (default: latest release)
#   TELCHAR_INSTALL_DIR  where to put the binary (default: ~/.local/bin)
#   TELCHAR_NO_PROMPT    set to skip waiting for Enter after the banner
#   TELCHAR_BASE_URL     where release files live (default: GitHub Releases;
#                          useful for mirrors and testing)
#   TELCHAR_INSTALL_ANYWAY  set to 1 to install even when another Telchar is
#                          installed elsewhere (needed without a terminal)
#   TELCHAR_INSTALL_PLACES  the folders looked in for another Telchar besides
#                          PATH, Homebrew's prefix, ~/.cargo/bin and
#                          ~/.local/bin, space-separated (default:
#                          /opt/homebrew/bin /usr/local/bin
#                          /home/linuxbrew/.linuxbrew/bin /usr/bin; for testing)
#
# Before installing, it looks for another `telchar` (on PATH and in those
# folders). When there's one outside the install dir, it says who installed
# it and the command that upgrades it instead, or removes it first, and asks
# before installing a second copy (with no terminal, it stops unless
# TELCHAR_INSTALL_ANYWAY=1). One in the install dir is upgraded in place,
# without a question, and any others are only noted.
#
# This script only downloads the release tarball, its checksum file and the
# checksum file's signature. It sends nothing else anywhere and installs
# nothing outside the install dir.
#
# If minisign (https://jedisct1.github.io/minisign/) is installed, SHA256SUMS
# must carry a valid signature by a Telchar release key, for the version
# being installed; without minisign that check is skipped with a note.
set -eu

REPO="reka18/telchar-code"
# The minisign public keys that sign releases, space-separated: the same list
# as crates/telchar/src/release_key.pub (a test keeps the two equal).
RELEASE_KEYS="RWTFKe6qhvSs57s1pw5x6aJRK0jdZr42tg1NgNp3a9rAJ3HersFsRoMV"
INSTALL_DIR="${TELCHAR_INSTALL_DIR:-${HOME}/.local/bin}"

say() { printf 'telchar-install: %s\n' "$*" >&2; }
die() { say "error: $*"; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "need '$1' (command not found)"; }

# The install folder's variable before 1.0.0 is not read (D104): say so.
if [ -n "${CODESMITH_INSTALL_DIR+set}" ]; then  # OLD-NAME (D104)
    say "warning: CODESMITH_INSTALL_DIR is ignored since Telchar 1.0: use TELCHAR_INSTALL_DIR (installing to ${INSTALL_DIR})"  # OLD-NAME (D104)
fi

# fetch URL DEST
fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl --proto '=https,file,http' -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -q "$1" -O "$2"
    else
        die "need curl or wget"
    fi
}

# The tag GitHub's /releases/latest redirects to, without the leading v.
latest_version() {
    url="https://github.com/${REPO}/releases/latest"
    if command -v curl >/dev/null 2>&1; then
        final=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$url") || return 1
    else
        final=$(wget -q -S --spider "$url" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1 | tr -d '\r') || return 1
    fi
    tag=${final##*/}
    tag=${tag#v}
    case "$tag" in
        [0-9]*) printf '%s\n' "$tag" ;;
        *) return 1 ;;
    esac
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | sed 's/.*= *//'
    else
        die "need sha256sum, shasum or openssl to verify the download"
    fi
}

# verify_signature DIR VERSION: DIR holds SHA256SUMS; check its signature.
verify_signature() {
    if [ -z "$RELEASE_KEYS" ]; then
        say "note: Telchar releases are not signed yet; checked SHA256SUMS only"
        return 0
    fi
    if ! command -v minisign >/dev/null 2>&1; then
        say "note: install minisign to also check the release signature; checked SHA256SUMS only"
        return 0
    fi
    fetch "${base}/SHA256SUMS.minisig" "$1/SHA256SUMS.minisig" \
        || die "download failed: ${base}/SHA256SUMS.minisig (Telchar releases are signed; this one is not)"
    # Prehashed signatures only (minisign's default), as telchar upgrade:
    # their signature line encodes "ED", so it starts with RU.
    case $(sed -n 2p "$1/SHA256SUMS.minisig") in
        RU*) ;;
        *) die "SHA256SUMS.minisig is not a prehashed minisign signature" ;;
    esac
    for key in $RELEASE_KEYS; do
        # -Q prints only the trusted comment, which minisign has verified.
        if comment=$(minisign -V -Q -P "$key" -m "$1/SHA256SUMS" -x "$1/SHA256SUMS.minisig" 2>/dev/null); then
            case "$comment" in
                "telchar $2 SHA256SUMS" | "telchar $2 SHA256SUMS "*) ;;
                *) die "the signed SHA256SUMS is for '${comment}', not telchar $2" ;;
            esac
            say "signature ok"
            return 0
        fi
    done
    die "SHA256SUMS is not signed by a Telchar release key"
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) die "unsupported architecture: $arch" ;;
    esac
    case "$os" in
        Darwin)
            # A shell under Rosetta reports x86_64 on Apple Silicon; prefer native.
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then
                arch=aarch64
            fi
            printf '%s-apple-darwin\n' "$arch"
            ;;
        Linux) printf '%s-unknown-linux-musl\n' "$arch" ;;
        *) die "unsupported OS: $os (build from source: cargo install --git https://github.com/${REPO} telchar)" ;;
    esac
}

# The banners shown when an install ends: `ok` after a successful one,
# `failed` after any failure. They are the same text as
# packaging/banner.txt and packaging/banner-failed.txt (a test keeps them
# equal). Coloured on a terminal unless NO_COLOR is set; they wait for
# Enter only when someone is there to press it (a terminal on stderr and
# /dev/tty, not CI or TELCHAR_NO_PROMPT).
banner_text() {
    if [ "$1" = ok ]; then
        cat <<'BANNER'
╔════════════════════════════════════════════════════════════╗
║                                                            ║
║   ⚒︎  Telchar Code forged successfully                      ║
║                                                            ║
║  ████████╗███████╗██╗      ██████╗██╗  ██╗ █████╗ ██████╗  ║
║  ╚══██╔══╝██╔════╝██║     ██╔════╝██║  ██║██╔══██╗██╔══██╗ ║
║     ██║   █████╗  ██║     ██║     ███████║███████║██████╔╝ ║
║     ██║   ██╔══╝  ██║     ██║     ██╔══██║██╔══██║██╔══██╗ ║
║     ██║   ███████╗███████╗╚██████╗██║  ██║██║  ██║██║  ██║ ║
║     ╚═╝   ╚══════╝╚══════╝ ╚═════╝╚═╝  ╚═╝╚═╝  ╚═╝╚═╝  ╚═╝ ║
║                                                            ║
║               ██████╗ ██████╗ ██████╗ ███████╗             ║
║              ██╔════╝██╔═══██╗██╔══██╗██╔════╝             ║
║              ██║     ██║   ██║██║  ██║█████╗               ║
║              ██║     ██║   ██║██║  ██║██╔══╝               ║
║              ╚██████╗╚██████╔╝██████╔╝███████╗             ║
║               ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝             ║
║                                                            ║
║       🔥 Golden fire → mithril code. Ready to forge.       ║
║                                                            ║
║                [ Press Enter to continue ]                 ║
║                                                            ║
╚════════════════════════════════════════════════════════════╝
BANNER
    else
        cat <<'BANNER'
╔════════════════════════════════════════════════════════════╗
║                                                            ║
║   ⚠︎  Telchar Code forge failed                             ║
║                                                            ║
║  ████████╗███████╗██╗      ██████╗██╗  ██╗ █████╗ ██████╗  ║
║  ╚══██╔══╝██╔════╝██║     ██╔════╝██║  ██║██╔══██╗██╔══██╗ ║
║     ██║   █████╗  ██║     ██║     ███████║███████║██████╔╝ ║
║     ██║   ██╔══╝  ██║     ██║     ██╔══██║██╔══██║██╔══██╗ ║
║     ██║   ███████╗███████╗╚██████╗██║  ██║██║  ██║██║  ██║ ║
║     ╚═╝   ╚══════╝╚══════╝ ╚═════╝╚═╝  ╚═╝╚═╝  ╚═╝╚═╝  ╚═╝ ║
║                                                            ║
║               ██████╗ ██████╗ ██████╗ ███████╗             ║
║              ██╔════╝██╔═══██╗██╔══██╗██╔════╝             ║
║              ██║     ██║   ██║██║  ██║█████╗               ║
║              ██║     ██║   ██║██║  ██║██╔══╝               ║
║              ╚██████╗╚██████╔╝██████╔╝███████╗             ║
║               ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝             ║
║                                                            ║
║      💥 The anvil cracked. Check the logs and retry.       ║
║                                                            ║
║                  [ Press Enter to exit ]                   ║
║                                                            ║
╚════════════════════════════════════════════════════════════╝
BANNER
    fi
}

# The colour of line N of banner $1, as an SGR parameter list.
banner_colour() {
    case "$1:$2" in
        *:3) [ "$1" = ok ] && echo '1' || echo '1;38;5;196' ;;
        ok:5) echo '1;38;5;226' ;; ok:6) echo '1;38;5;220' ;; ok:7) echo '1;38;5;214' ;;
        ok:8) echo '1;38;5;208' ;; ok:9) echo '1;38;5;202' ;; ok:10) echo '1;38;5;196' ;;
        ok:12) echo '1;38;5;255' ;; ok:13) echo '1;38;5;254' ;; ok:14) echo '1;38;5;253' ;;
        ok:15) echo '1;38;5;189' ;; ok:16) echo '1;38;5;153' ;; ok:17) echo '1;38;5;117' ;;
        ok:19) echo '38;5;214' ;;
        failed:5) echo '1;38;5;203' ;; failed:6) echo '1;38;5;196' ;; failed:7) echo '1;38;5;160' ;;
        failed:8) echo '1;38;5;124' ;; failed:9) echo '1;38;5;88' ;; failed:10) echo '1;38;5;88' ;;
        failed:12) echo '1;38;5;250' ;; failed:13) echo '1;38;5;248' ;; failed:14) echo '1;38;5;246' ;;
        failed:15) echo '1;38;5;244' ;; failed:16) echo '1;38;5;242' ;; failed:17) echo '1;38;5;240' ;;
        failed:19) echo '38;5;196' ;;
        *:21) echo '2' ;;
    esac
}

banner() {
    kind=$1
    prompt=0
    if [ -t 2 ] && [ -z "${CI:-}" ] && [ -z "${TELCHAR_NO_PROMPT:-}" ] \
        && ( : </dev/tty ) 2>/dev/null; then
        prompt=1
    fi
    colour=0
    if [ -t 2 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
        colour=1
    fi
    esc=$(printf '\033')
    frame="${esc}[38;5;240m"
    reset="${esc}[0m"
    n=0
    empty=''
    banner_text "$kind" | while IFS= read -r line; do
        n=$((n + 1))
        [ "$n" = 2 ] && empty=$line
        # Without a prompt, the prompt's row is left empty.
        [ "$n" = 21 ] && [ "$prompt" = 0 ] && line=$empty
        if [ "$colour" = 0 ]; then
            printf '%s\n' "$line"
            continue
        fi
        c=$(banner_colour "$kind" "$n")
        case $line in
            ║*║)
                inner=${line#║}
                inner=${inner%║}
                printf '%s║%s%s%s%s║%s\n' "$frame" "$reset" "${c:+${esc}[${c}m}" "$inner" "$reset$frame" "$reset"
                ;;
            *) printf '%s%s%s\n' "$frame" "$line" "$reset" ;;
        esac
    done >&2
    # After a successful install, how to give GNU screen and tmux full
    # color (D83): the same text as packaging/color-tip.txt.
    if [ "$kind" = ok ]; then
        {
            printf '\n'
            cat <<'TIP'
Using GNU screen or tmux? For full color, run once:
  screen:  echo 'truecolor on' >> ~/.screenrc
  tmux:    echo "set -as terminal-features ',*:RGB'" >> ~/.tmux.conf
TIP
        } >&2
    fi
    if [ "$prompt" = 1 ]; then
        IFS= read -r _ </dev/tty || true
    fi
}

# The first line `$1 --version` prints, or nothing if it takes more than
# five seconds (it's then stopped).
version_line() {
    out="${tmp}/version"
    "$1" --version >"$out" 2>/dev/null </dev/null &
    pid=$!
    n=0
    while kill -0 "$pid" 2>/dev/null; do
        n=$((n + 1))
        if [ "$n" -gt 5 ]; then
            kill "$pid" 2>/dev/null || true
            break
        fi
        sleep 1
    done
    wait "$pid" 2>/dev/null || true
    head -n 1 "$out" 2>/dev/null || true
}

# No `codesmith` command is kept from 1.0.0: remove the one an earlier run  # OLD-NAME (D104)
# of this script installed, once it says it is CodeSmith. A link of that  # OLD-NAME (D104)
# name, or another program, is left with a note.
remove_codesmith() {  # OLD-NAME (D104)
    old="${INSTALL_DIR}/codesmith"  # OLD-NAME (D104)
    if [ -L "$old" ]; then
        say "note: ${old} is a link, so it was left; remove it if it points to CodeSmith (now Telchar)"  # OLD-NAME (D104)
        return 0
    fi
    [ -f "$old" ] || return 0
    case $(version_line "$old") in
        "codesmith "[0-9]*)  # OLD-NAME (D104)
            rm -f "$old" && say "removed ${old}: CodeSmith is now Telchar (run telchar)"  # OLD-NAME (D104)
            ;;
        *) say "note: ${old} is not CodeSmith, so it was left" ;;  # OLD-NAME (D104)
    esac
}

# ---------------------------------------------------------------- other copies

# The folder $1 with links resolved, or nothing when it isn't one.
dir_real() {
    (cd "$1" 2>/dev/null && pwd -P) || true
}

# The file $1 with links followed (POSIX sh has no readlink -f).
real_path() {
    f=$1
    n=0
    while [ -L "$f" ] && [ "$n" -lt 40 ]; do
        t=$(readlink "$f") || break
        case $t in
            /*) f=$t ;;
            *) f="$(dirname "$f")/$t" ;;
        esac
        n=$((n + 1))
    done
    d=$(dir_real "$(dirname "$f")")
    if [ -n "$d" ]; then
        printf '%s/%s\n' "${d%/}" "$(basename "$f")"
    else
        printf '%s\n' "$f"
    fi
}

# $1 as one shell word: bare when it's only safe characters, otherwise in
# single quotes.
quote() {
    case $1 in
        '' | *[!A-Za-z0-9/._+:@,~-]*)
            printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
            ;;
        *) printf '%s' "$1" ;;
    esac
}

# Who installed the telchar at $1: homebrew, apt, cargo, script (an
# earlier run of this script: its tmux is beside it) or unknown.
installer_of() {
    real=$(real_path "$1")
    case $real in
        */Cellar/telchar/* | /home/linuxbrew/*) echo homebrew; return 0 ;;
    esac
    if command -v brew >/dev/null 2>&1; then
        prefix=$(brew --prefix 2>/dev/null || true)
        if [ -n "$prefix" ]; then
            case $1 in
                "${prefix%/}"/*)
                    case $real in
                        "${prefix%/}"/Cellar/* | */Cellar/*) echo homebrew; return 0 ;;
                    esac
                    ;;
            esac
        fi
    fi
    if command -v dpkg >/dev/null 2>&1; then
        for p in "$1" "$real"; do
            case $(dpkg -S "$p" 2>/dev/null) in
                telchar:*) echo apt; return 0 ;;
            esac
        done
    fi
    cargo_bin=$(dir_real "${CARGO_HOME:-${HOME}/.cargo}/bin")
    if [ -n "$cargo_bin" ] && [ "$(dir_real "$(dirname "$1")")" = "$cargo_bin" ]; then
        echo cargo
        return 0
    fi
    # A folder a system package manager owns (and dpkg didn't claim the
    # copy above): that package manager's, as telchar upgrade sees it.
    case $real in
        /usr/bin/* | /usr/sbin/* | /bin/* | /sbin/* | /usr/lib/* | /usr/libexec/* \
            | /usr/share/* | /nix/* | /gnu/store/* | /snap/* | /opt/local/* | /var/lib/flatpak/*)
            echo system
            return 0
            ;;
    esac
    if [ -f "$(dirname "$real")/../libexec/telchar/tmux" ]; then
        echo script
        return 0
    fi
    echo unknown
}

# Look at the telchar in folder $1, once per file: one in the install dir
# (or a link to it) sets `same`; any other is added to `copies`.
consider() {
    case $1 in
        /*) ;;
        *) return 0 ;;
    esac
    f="${1%/}/telchar"
    [ -f "$f" ] && [ -x "$f" ] || return 0
    r=$(real_path "$f")
    case "
${seen}
" in
        *"
${r}
"*) return 0 ;;
    esac
    seen="${seen}
${r}"
    if [ -n "$install_real" ] && { [ "$(dir_real "$1")" = "$install_real" ] \
        || [ "$(dirname "$r")" = "$install_real" ]; }; then
        same=1
        return 0
    fi
    copies="${copies}
${f}"
}

# Every telchar on PATH and in the usual places, the install dir first.
find_copies() {
    seen=''
    copies=''
    same=''
    install_real=$(dir_real "$INSTALL_DIR")
    consider "$INSTALL_DIR"
    old_ifs=$IFS
    IFS=:
    for d in $PATH; do
        IFS=$old_ifs
        consider "$d"
    done
    IFS=$old_ifs
    if command -v brew >/dev/null 2>&1; then
        prefix=$(brew --prefix 2>/dev/null || true)
        [ -n "$prefix" ] && consider "${prefix%/}/bin"
    fi
    for d in ${TELCHAR_INSTALL_PLACES-/opt/homebrew/bin /usr/local/bin /home/linuxbrew/.linuxbrew/bin /usr/bin}; do
        consider "$d"
    done
    consider "${CARGO_HOME:-${HOME}/.cargo}/bin"
    consider "${HOME}/.local/bin"
}

# Say who installed the telchar at $1, and how to upgrade or remove it.
describe_copy() {
    dir=$(dirname "$1")
    # A folder you can't write to (/usr/local/bin, say) takes sudo, to
    # install into or to remove from.
    sudo=''
    [ -w "$dir" ] || sudo='sudo '
    rerun="curl -fsSL https://raw.githubusercontent.com/${REPO}/main/install.sh | ${sudo}TELCHAR_INSTALL_DIR=$(quote "$dir") sh"
    case $(installer_of "$1") in
        system)
            say "Telchar is already installed at ${1} (a system package: ${dir} belongs to a package manager)."
            say "  Upgrade it with that package manager instead, or remove it with it first."
            return 0
            ;;
        homebrew)
            by='Homebrew'
            up='brew upgrade reka18/tap/telchar'
            rm='brew uninstall reka18/tap/telchar'
            ;;
        apt)
            by='apt'
            up='sudo apt update && sudo apt install --only-upgrade telchar'
            rm='sudo apt remove telchar'
            ;;
        cargo)
            by='cargo install'
            up="cargo install --locked --git https://github.com/${REPO} telchar"
            rm='cargo uninstall telchar'
            ;;
        script)
            by='an earlier run of this script'
            up=$rerun
            rm="${sudo}rm $(quote "$1")"
            ;;
        *)
            by='installed by hand or by something else'
            up=$rerun
            rm="${sudo}rm $(quote "$1")"
            ;;
    esac
    say "Telchar is already installed at ${1} (${by})."
    say "  To upgrade that copy instead: ${up}"
    say "  To remove it first:           ${rm}"
}

# Before installing: another Telchar outside the install dir is named, with
# its upgrade and remove commands, and a second copy is installed only when
# asked for (a terminal's yes, or TELCHAR_INSTALL_ANYWAY=1). One in the
# install dir is upgraded in place.
check_other_copies() {
    find_copies
    if [ -n "$same" ]; then
        # An upgrade of the copy here: other copies are only noted.
        say "upgrading the Telchar already in ${INSTALL_DIR}"
        [ -n "$copies" ] || return 0
        say "note: this upgrades only that copy; Telchar is installed elsewhere too:"
        printf '%s\n' "$copies" | while IFS= read -r f; do
            [ -n "$f" ] && describe_copy "$f"
        done
        return 0
    fi
    [ -n "$copies" ] || return 0
    printf '%s\n' "$copies" | while IFS= read -r f; do
        [ -n "$f" ] && describe_copy "$f"
    done
    if [ "${TELCHAR_INSTALL_ANYWAY:-}" = 1 ]; then
        say "TELCHAR_INSTALL_ANYWAY=1: installing another copy to ${INSTALL_DIR}"
        return 0
    fi
    if [ -t 2 ] && ( : </dev/tty ) 2>/dev/null; then
        printf 'telchar-install: Install another copy anyway, to %s? [y/N] ' "$INSTALL_DIR" >&2
        answer=''
        IFS= read -r answer </dev/tty || answer=''
        case $answer in
            [yY] | [yY][eE][sS]) return 0 ;;
        esac
        say "nothing installed"
    else
        say "nothing installed: there's no terminal to ask at; set TELCHAR_INSTALL_ANYWAY=1 to install another copy anyway"
    fi
    declined=1
    exit 1
}

# On exit: remove the download folder and, after any failure but an
# interrupt or a second copy declined, show the failure banner.
tmp=''
interrupted=0
declined=0
finish() {
    status=$?
    trap - EXIT
    [ -n "$tmp" ] && rm -rf "$tmp"
    if [ "$status" != 0 ] && [ "$interrupted" = 0 ] && [ "$declined" = 0 ]; then
        banner failed
    fi
    exit "$status"
}

main() {
    trap finish EXIT
    trap 'interrupted=1; exit 130' INT TERM
    need uname
    need tar
    need mkdir
    check_other_copies

    target=$(detect_target)
    version="${TELCHAR_VERSION:-}"
    version="${version#v}"
    if [ -z "$version" ]; then
        version=$(latest_version) || die "could not find the latest release; set TELCHAR_VERSION"
    fi
    base="${TELCHAR_BASE_URL:-https://github.com/${REPO}/releases/download/v${version}}"
    name="telchar-${version}-${target}"
    file="${name}.tar.gz"

    tmp=$(mktemp -d 2>/dev/null || mktemp -d -t telchar)

    say "downloading ${file}"
    fetch "${base}/${file}" "${tmp}/${file}" || die "download failed: ${base}/${file}"
    fetch "${base}/SHA256SUMS" "${tmp}/SHA256SUMS" || die "download failed: ${base}/SHA256SUMS"
    verify_signature "$tmp" "$version"

    expected=$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1 }' "${tmp}/SHA256SUMS")
    [ -n "$expected" ] || die "${file} is not listed in SHA256SUMS"
    actual=$(sha256_of "${tmp}/${file}")
    [ "$expected" = "$actual" ] || die "checksum mismatch for ${file} (expected ${expected}, got ${actual})"
    say "checksum ok"

    tar -xzf "${tmp}/${file}" -C "$tmp"
    [ -f "${tmp}/${name}/telchar" ] || die "archive does not contain ${name}/telchar"

    mkdir -p "$INSTALL_DIR"
    # Copy then rename so a running telchar is never left half-written.
    cp "${tmp}/${name}/telchar" "${INSTALL_DIR}/.telchar.new"
    chmod 755 "${INSTALL_DIR}/.telchar.new"
    mv -f "${INSTALL_DIR}/.telchar.new" "${INSTALL_DIR}/telchar"
    say "installed telchar ${version} to ${INSTALL_DIR}/telchar"
    # Telchar's own tmux, for background sessions (D92): beside the binary,
    # in ../libexec/telchar. A release from before it has none.
    if [ -f "${tmp}/${name}/libexec/telchar/tmux" ]; then
        tmux_dir="${INSTALL_DIR}/../libexec/telchar"
        mkdir -p "$tmux_dir"
        cp "${tmp}/${name}/libexec/telchar/tmux" "${tmux_dir}/.tmux.new"
        chmod 755 "${tmux_dir}/.tmux.new"
        mv -f "${tmux_dir}/.tmux.new" "${tmux_dir}/tmux"
    fi
    remove_codesmith  # OLD-NAME (D104)

    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*) ;;
        *) say "note: ${INSTALL_DIR} is not on your PATH; add it in your shell profile" ;;
    esac
    banner ok
}

main "$@"
