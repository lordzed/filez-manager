#!/bin/sh
# Build and install FileZ Manager for the current user (or a custom prefix).
#
#   ./packaging/install.sh                  -> ~/.local/bin, ~/.local/share/...
#   PREFIX=/usr/local sudo ./packaging/install.sh
#   DESTDIR=/tmp/stage PREFIX=/usr ./packaging/install.sh   (packaging builds)
#
# Requires a Rust toolchain (cargo) and, on Linux, a C linker (`cc`).
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
PREFIX=${PREFIX:-"$HOME/.local"}
DESTDIR=${DESTDIR:-}
BIN_DIR="$DESTDIR$PREFIX/bin"
APP_DIR="$DESTDIR$PREFIX/share/applications"
ICON_BASE="$DESTDIR$PREFIX/share/icons/hicolor"
META_DIR="$DESTDIR$PREFIX/share/metainfo"
APP_ID=com.gitlab.lzzed07.FileZManager

if ! command -v cargo >/dev/null 2>&1; then
    echo "error: cargo was not found. Install Rust from https://rustup.rs and try again." >&2
    exit 1
fi

echo "Building filez-manager (release)…"
cargo build --release --manifest-path "$ROOT/Cargo.toml" -p filez-manager

install -Dm755 "$ROOT/target/release/filez-manager" "$BIN_DIR/filez-manager"
install -Dm644 "$ROOT/packaging/$APP_ID.desktop" "$APP_DIR/$APP_ID.desktop"
install -Dm644 "$ROOT/packaging/$APP_ID.metainfo.xml" "$META_DIR/$APP_ID.metainfo.xml"
for size in 16 24 32 48 64 128 256 512 1024; do
    install -Dm644 "$ROOT/packaging/hicolor/${size}x${size}/apps/filez-manager.png" \
        "$ICON_BASE/${size}x${size}/apps/filez-manager.png"
done

# Refresh desktop caches when the tools are available. Failures here are benign.
if [ -z "$DESTDIR" ]; then
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t "$DESTDIR$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
    fi
fi

echo
echo "Installed FileZ Manager:"
echo "  binary : $BIN_DIR/filez-manager"
echo "  menu   : $APP_DIR/$APP_ID.desktop"
echo "  icons  : $ICON_BASE"
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *)
        if [ -z "$DESTDIR" ]; then
            echo
            echo "Note: $PREFIX/bin is not on your PATH. Launch from your application menu,"
            echo "      or run: $BIN_DIR/filez-manager"
        fi
        ;;
esac
