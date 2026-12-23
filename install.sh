#!/bin/sh
# Installs Okto, or brings it to the newest version:
#   curl -fsSL https://raw.githubusercontent.com/axvilab/okto/main/install.sh | sh
# A version may be named: … | sh -s -- 0.1.0. OKTO_DIR is where it goes, ~/.local/bin when unset.
set -eu

# A function, so that a download cut half way does nothing
install() {
    version=${1:-}
    folder=${OKTO_DIR:-$HOME/.local/bin}
    releases=${OKTO_RELEASES:-https://github.com/axvilab/okto/releases}

    case $(uname -s) in
        Linux) system=linux sum=sha256sum ;;
        # A Mac has the same under another name
        Darwin) system=macos sum="shasum -a 256" ;;
        *) fail "Okto is built for Linux and macOS." ;;
    esac
    case $(uname -m) in
        x86_64 | amd64) kind=x86_64 ;;
        aarch64 | arm64) kind=aarch64 ;;
        *) fail "There is no build for $(uname -m)." ;;
    esac
    [ "$system-$kind" != macos-x86_64 ] || fail "There is no build for a Mac with an Intel processor."
    for need in curl tar "${sum%% *}"; do
        command -v "$need" > /dev/null || fail "$need is needed to install Okto."
    done

    if [ -z "$version" ]; then
        page=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest")
        version=${page##*/tag/v}
    fi
    case $version in
        '' | *[!0-9.]*) fail "The newest version is not known. Try again later." ;;
    esac

    archive=okto-$version-$system-$kind.tar.gz
    place=$(mktemp -d)
    trap 'rm -rf "$place"' EXIT
    echo "Okto $version for $system $kind"
    curl -fsSL -o "$place/$archive" "$releases/download/v$version/$archive"
    curl -fsSL -o "$place/$archive.sha256" "$releases/download/v$version/$archive.sha256"
    (cd "$place" && $sum --check --status "$archive.sha256") || fail "The download is broken: its checksum is another one. Nothing was installed."
    tar -xzf "$place/$archive" -C "$place" okto
    "$place/okto" --version > /dev/null || fail "This build doesn't start here. Nothing was installed."

    mkdir -p "$folder"
    # Beside the old one and then in its place: one that runs is not disturbed
    cp "$place/okto" "$folder/.okto-new"
    chmod 755 "$folder/.okto-new"
    mv "$folder/.okto-new" "$folder/okto"

    echo "Installed: $folder/okto"
    case :$PATH: in
        *":$folder:"*) ;;
        *) echo "Add $folder to your PATH to start it as okto." ;;
    esac
}

fail() {
    echo "$1" >&2
    exit 1
}

install "$@"
