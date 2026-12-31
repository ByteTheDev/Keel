#!/bin/sh
# Installs Keel on Linux and macOS: downloads a release, checks its SHA-256, puts it in ~/.keel
# and adds ~/.keel/bin to PATH.
#
#   curl -fsSL https://raw.githubusercontent.com/ByteTheDev/Keel/main/installer/install.sh | sh
#   ... | sh -s -- --uninstall
#
# Environment: KEEL_VERSION (e.g. v0.1.0; default: the latest release), KEEL_HOME (default
# ~/.keel), KEEL_BASE_URL (another place to download from), KEEL_NO_PATH=1 (leave the shell
# startup files alone).
set -eu

home=${KEEL_HOME:-${HOME:?}/.keel}
releases=https://github.com/ByteTheDev/Keel/releases
marker='# added by the Keel installer'

die() { echo "error: $*" >&2; exit 1; }

# The startup file of the user's shell.
profile() {
  case ${SHELL:-} in
    */zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash) if [ "$(uname -s)" = Darwin ]; then echo "$HOME/.bash_profile"; else echo "$HOME/.bashrc"; fi ;;
    */fish) echo "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/keel.fish" ;;
    *) echo "$HOME/.profile" ;;
  esac
}

drop_path_line() {
  [ -f "$1" ] && grep -qF "$marker" "$1" || return 0
  # rewrite in place: the file may be a symlink into a dotfiles repository
  rest=$(grep -vF "$marker" "$1" || true)
  if [ -n "$rest" ]; then printf '%s\n' "$rest" > "$1"; else : > "$1"; fi
}

uninstall() {
  [ -f "${home:?}/bin/keel" ] || die "Keel is not installed in $home"
  rm -f "${home:?}/bin/keel"
  rm -rf "${home:?}/lib" "${home:?}/share/keel"
  # only directories that are now empty
  rmdir "${home:?}/share" "${home:?}/bin" "${home:?}" 2>/dev/null || true
  drop_path_line "$(profile)"
  echo "Removed Keel from $home"
}

fetch() {
  if command -v curl >/dev/null 2>&1; then curl -fsSL "$1" -o "$2" || die "cannot download $1"
  elif command -v wget >/dev/null 2>&1; then wget -qO "$2" "$1" || die "cannot download $1"
  else die "curl or wget is needed"; fi
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1
}

install() {
  case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) die "unsupported system $(uname -s); on Windows use install.ps1" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) die "unsupported processor $(uname -m); build from source instead (see README.md)" ;;
  esac
  name=keel-$os-$arch.tar.gz
  if [ -n "${KEEL_BASE_URL:-}" ]; then base=$KEEL_BASE_URL
  elif [ -n "${KEEL_VERSION:-}" ]; then base=$releases/download/$KEEL_VERSION
  else base=$releases/latest/download; fi

  tmp=$(mktemp -d)
  trap 'rm -rf "${tmp:?}"' EXIT
  echo "Downloading $base/$name"
  fetch "$base/$name" "$tmp/$name"
  fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS"
  want=$(awk -v n="$name" '{ f = $2; sub(/^\*/, "", f); if (f == n) print $1 }' "$tmp/SHA256SUMS")
  [ -n "$want" ] && [ "$(sha256 "$tmp/$name")" = "$want" ] || die "checksum mismatch for $name; nothing was installed"

  tar -xzf "$tmp/$name" -C "$tmp"
  mkdir -p "$home/bin" "$home/lib" "$home/share/keel"
  cp -R "$tmp/keel/share/keel/." "$home/share/keel/"
  if [ -d "$tmp/keel/lib" ]; then cp -R "$tmp/keel/lib/." "$home/lib/" 2>/dev/null || true; fi
  # a new file, then a rename: a running keel keeps working
  cp "$tmp/keel/bin/keel" "$home/bin/keel.new"
  chmod 755 "$home/bin/keel.new"
  mv -f "$home/bin/keel.new" "$home/bin/keel"
  echo "Installed $("$home/bin/keel" version) in $home/bin"

  case :$PATH: in
    *":$home/bin:"*) ;;
    *)
      if [ -z "${KEEL_NO_PATH:-}" ]; then
        rc=$(profile)
        mkdir -p "$(dirname "$rc")"
        drop_path_line "$rc"
        case $rc in
          *.fish) echo "fish_add_path \"$home/bin\" $marker" >> "$rc" ;;
          *) echo "export PATH=\"$home/bin:\$PATH\" $marker" >> "$rc" ;;
        esac
        echo "Added it to PATH in $rc; open a new terminal to use keel"
      else
        echo "Add $home/bin to PATH to use keel"
      fi ;;
  esac
  if ! command -v cc >/dev/null 2>&1 && ! command -v gcc >/dev/null 2>&1 && ! command -v clang >/dev/null 2>&1; then
    echo "Keel also needs a C compiler:"
    if [ "$os" = macos ]; then echo "  xcode-select --install"
    else echo "  Debian/Ubuntu: sudo apt install gcc libc6-dev    Fedora: sudo dnf install gcc    Alpine: apk add gcc musl-dev"; fi
  fi
}

# everything runs from here, so a download cut short does nothing
case ${1:-} in
  '') install ;;
  --uninstall) uninstall ;;
  *) die "unknown option $1 (only --uninstall)" ;;
esac
