#!/bin/sh
# Installs shotx in ~/.local/bin.
#   From a clone:  ./install.sh            (builds with cargo)
#   Without one:   curl -fsSL https://raw.githubusercontent.com/leandrodaf/shotx/main/install.sh | sh
#                  (downloads the latest release for your CPU)
set -eu
BIN="${BIN:-$HOME/.local/bin}"
REPO="leandrodaf/shotx"
mkdir -p "$BIN"

if [ -f Cargo.toml ] && grep -q '^name = "shotx"' Cargo.toml 2>/dev/null; then
    command -v cargo >/dev/null || { echo "shotx: cargo not found (https://rustup.rs)" >&2; exit 1; }
    cargo build --release --locked
    install -m755 target/release/shotx "$BIN/shotx"
else
    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) echo "shotx: no release for $(uname -m); build from source with cargo" >&2; exit 1 ;;
    esac
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    url="https://github.com/$REPO/releases/latest/download/shotx-linux-$arch.tar.gz"
    echo "downloading $url"
    curl -fsSL "$url" -o "$tmp/shotx.tar.gz"
    curl -fsSL "$url.sha256" -o "$tmp/shotx.tar.gz.sha256"
    (cd "$tmp" && sed "s|  .*|  shotx.tar.gz|" shotx.tar.gz.sha256 | sha256sum -c -)
    tar -xzf "$tmp/shotx.tar.gz" -C "$tmp"
    install -m755 "$tmp"/shotx-linux-$arch/shotx "$BIN/shotx"
fi

echo "installed $BIN/shotx ($("$BIN/shotx" --version))"
case ":$PATH:" in
    *":$BIN:"*) ;;
    *) echo "note: $BIN is not on your PATH" ;;
esac
echo "Bind \"$BIN/shotx\" to a key (GNOME: Settings > Keyboard > Custom Shortcuts) to select an area."
