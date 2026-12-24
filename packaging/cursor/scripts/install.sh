#!/bin/sh
# Installs the oncebitten release binaries for this machine.
#
#   curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh
#
# ONCEBITTEN_VERSION      release to install, such as 0.1.0 (default: latest)
# ONCEBITTEN_INSTALL_DIR  where the binaries go (default: ~/.local/bin)
# ONCEBITTEN_RELEASE_URL  releases base URL (default: the GitHub releases page)
set -eu

version="${ONCEBITTEN_VERSION:-latest}"
install_dir="${ONCEBITTEN_INSTALL_DIR:-$HOME/.local/bin}"
base="${ONCEBITTEN_RELEASE_URL:-https://github.com/bcmyguest/oncebitten/releases}"

fail() {
    echo "oncebitten install: $*" >&2
    exit 1
}

target() {
    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) return 1 ;;
    esac
    case "$(uname -s)" in
        Linux) echo "$arch-unknown-linux-musl" ;;
        Darwin) echo "$arch-apple-darwin" ;;
        MINGW* | MSYS* | CYGWIN*) [ "$arch" = x86_64 ] && echo "x86_64-pc-windows-msvc" ;;
        *) return 1 ;;
    esac
}

download() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        fail "needs curl or wget"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        fail "needs sha256sum or shasum"
    fi
}

triple="$(target)" || fail "no release build for $(uname -s) $(uname -m)"
name="oncebitten-$triple.tar.gz"
case "$version" in
    latest) url="$base/latest/download/$name" ;;
    *) url="$base/download/v${version#v}/$name" ;;
esac

mkdir -p "$install_dir"
tmp="$(mktemp -d "$install_dir/.oncebitten-install.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT INT TERM

download "$url" "$tmp/$name" || fail "cannot download $url"
download "$url.sha256" "$tmp/$name.sha256" || fail "cannot download $url.sha256"
expected="$(cut -d ' ' -f 1 "$tmp/$name.sha256")"
[ "$(sha256 "$tmp/$name")" = "$expected" ] || fail "checksum mismatch for $name"

mkdir "$tmp/out"
tar -xzf "$tmp/$name" -C "$tmp/out"
for file in "$tmp/out"/*; do
    chmod +x "$file"
    # Same-filesystem rename, so a running copy is never half-written.
    mv -f "$file" "$install_dir/"
done
echo "oncebitten installed to $install_dir" >&2
if [ -z "${ONCEBITTEN_INSTALL_DIR:-}" ]; then
    case ":$PATH:" in
        *":$install_dir:"*) ;;
        *) echo "not on your PATH yet; run this, and add it to your shell profile: export PATH=\"$install_dir:\$PATH\"" >&2 ;;
    esac
fi
