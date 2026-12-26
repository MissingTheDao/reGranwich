#!/bin/bash
# build_linux.sh [cargo options]: the release program of an exported tree (with shared/ and the generated game code in place), without this PC's paths in it.
# Fails when the program still names the home folder, the user or the tree.
set -eu
cd "$(dirname "$0")/../.."
CH=${CARGO_HOME:-$HOME/.cargo}; RH=${RUSTUP_HOME:-$HOME/.rustup}; TD=${CARGO_TARGET_DIR:-$PWD/port/target}
[ -d shared ] || { echo "no shared/ here: this is not an exported tree"; exit 1; }
# later mappings win: the home folder first, the more precise ones after it
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$HOME=home --remap-path-prefix=$CH=cargo --remap-path-prefix=$RH=rustup --remap-path-prefix=$PWD=regranwich"
cargo build --release --locked --manifest-path port/Cargo.toml -p render --example native_run --features sim/release "$@"
P=$TD/release/examples/native_run; [ -s "$P" ] || { echo "no program at $P"; exit 1; }
for w in "$HOME" "$PWD/" "/home/" "$(id -un)/"; do
  n=$(grep -aoF -- "$w" "$P" | wc -l); [ "$n" = 0 ] || { echo "the program names '$w' $n times"; exit 1; }
done
echo "built: $P (no paths of this PC)"
