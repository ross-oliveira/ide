#!/bin/sh
# Builds ide from this checkout and installs it for the current user.
#
#   ./install.sh               build and install to ~/.local/bin
#   IDE_INSTALL_DIR=DIR ./install.sh   install somewhere else
#   ./install.sh --uninstall   remove the installed binary
#
# If the install directory is not on PATH, one line is added to your shell's
# startup file (zsh, bash, fish or ~/.profile). Running it again is safe.
set -eu

BIN_DIR="${IDE_INSTALL_DIR:-$HOME/.local/bin}"
MARKER="# added by ide install.sh"

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN_DIR/ide"
    say "Removed $BIN_DIR/ide."
    say "If install.sh added a PATH line, remove the line marked '$MARKER' from your shell startup file."
    exit 0
fi
[ $# -eq 0 ] || die "unknown argument: $1 (use --uninstall or no arguments)"

cd "$(dirname "$0")"
[ -f Cargo.toml ] || die "run this from the ide source checkout"
command -v cargo >/dev/null 2>&1 || die "cargo not found. Install Rust from https://rustup.rs and run install.sh again."

say "Building ide (release)..."
cargo build --release --locked

mkdir -p "$BIN_DIR"
# Copy to a temporary file and rename, so a running ide is not overwritten in
# place (macOS kills processes whose executable changes under them).
cp target/release/ide "$BIN_DIR/.ide.tmp.$$"
chmod 755 "$BIN_DIR/.ide.tmp.$$"
mv -f "$BIN_DIR/.ide.tmp.$$" "$BIN_DIR/ide"
say "Installed $BIN_DIR/ide ($("$BIN_DIR/ide" --version))"

case ":$PATH:" in
    *":$BIN_DIR:"*)
        say "$BIN_DIR is already on your PATH. Run: ide"
        exit 0
        ;;
esac

case "$(basename "${SHELL:-sh}")" in
    zsh) rc="${ZDOTDIR:-$HOME}/.zshrc"; line="export PATH=\"$BIN_DIR:\$PATH\"" ;;
    bash)
        # macOS Terminal starts bash as a login shell, which reads .bash_profile.
        if [ "$(uname)" = Darwin ]; then rc="$HOME/.bash_profile"; else rc="$HOME/.bashrc"; fi
        line="export PATH=\"$BIN_DIR:\$PATH\""
        ;;
    fish) rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"; line="fish_add_path \"$BIN_DIR\"" ;;
    *) rc="$HOME/.profile"; line="export PATH=\"$BIN_DIR:\$PATH\"" ;;
esac

if [ -f "$rc" ] && grep -qF "$MARKER" "$rc"; then
    say "$rc already adds $BIN_DIR to PATH."
else
    mkdir -p "$(dirname "$rc")"
    printf '\n%s\n%s\n' "$MARKER" "$line" >> "$rc"
    say "Added $BIN_DIR to PATH in $rc."
fi
say "Open a new terminal (or run: . \"$rc\"), then run: ide"
