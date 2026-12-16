#!/bin/sh
# Builds dist/keel-<os>-<arch>.tar.gz for install.sh: package.sh <rust target> <os>-<arch>
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked --manifest-path compiler/Cargo.toml --target "$1"
stage=$(mktemp -d)
trap 'rm -rf "${stage:?}"' EXIT
mkdir -p "$stage/keel/bin" "$stage/keel/share/keel/examples" dist
cp compiler/target/"$1"/release/keel "$stage/keel/bin/"
cp LICENSE AGENT_GUIDE.md SPEC.md "$stage/keel/share/keel/"
cp examples/*.kl "$stage/keel/share/keel/examples/"
tar -czf "dist/keel-$2.tar.gz" -C "$stage" keel
echo "dist/keel-$2.tar.gz"
