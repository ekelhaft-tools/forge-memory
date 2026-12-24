#!/usr/bin/env bash
# Builds the release files on Linux x64. Pass a `git archive --format=tar COMMIT`
# of this repository and a new, absolute output directory. See docs/release.md.
set -euo pipefail
umask 022
[[ $# = 2 && -f $1 && $2 = /* && ! -e $2 ]] || {
  echo "usage: build-matrix.sh ARCHIVE.tar /NEW/OUTPUT" >&2
  exit 2
}
revision=$(git get-tar-commit-id < "$1")
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/forge-memory-build.XXXXXXXX")" && pwd -P)
trap 'rm -rf "$work"' EXIT
mkdir "$work/src" "$work/out"
tar -C "$work/src" -xf "$1"
printf '%s\n' "$revision" > "$work/out/REVISION"

mkdir -p "${CARGO_HOME:-$HOME/.cargo}"
CARGO_HOME=$(cd "${CARGO_HOME:-$HOME/.cargo}" && pwd -P)
export CARGO_HOME CARGO_TARGET_DIR=$work/target CARGO_PROFILE_RELEASE_STRIP=symbols
# Panic messages name source files. Without this they would show the folders of
# the build host to every user.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$CARGO_HOME=/cargo"$'\x1f'"--remap-path-prefix=$work=/build"

cd "$work/src"
cargo fetch --locked
cargo zigbuild --locked --offline --release \
  --target x86_64-unknown-linux-gnu.2.28 --target aarch64-unknown-linux-gnu.2.28 \
  --target x86_64-apple-darwin --target aarch64-apple-darwin

collect() {
  local name=forge-memory-$2 status=0
  install -m 755 "$CARGO_TARGET_DIR/$1/release/forge-memory" "$work/out/$name"
  file "$work/out/$name" | sed "s|$work/out/||"
  grep -aqF -e "$HOME/" -e "$CARGO_HOME/" -e "$work" "$work/out/$name" || status=$?
  (( status == 1 )) || {
    echo "$name holds a path of this host, or could not be searched" >&2
    exit 1
  }
}
collect x86_64-unknown-linux-gnu linux-x64
collect aarch64-unknown-linux-gnu linux-arm64
collect x86_64-apple-darwin macos-x64
collect aarch64-apple-darwin macos-arm64

# Rust's standard library and parts of Zig's toolchain end up in the programs.
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$work/out/LICENSES-rust.html"
zig=$(zig env | sed -n 's/.*lib_dir"\{0,1\} *[=:] *"\(.*\)".*/\1/p')
python3 tools/licenses.py "Zig's runtime library=$zig/../LICENSE" \
  "LLVM's libunwind=$zig/libunwind/LICENSE.TXT" > "$work/out/LICENSES.txt"

(cd "$work/out" && sha256sum REVISION LICENSES* forge-memory-* > SHA256SUMS)
cp -R "$work/out" "$2"
echo "Source revision: $revision"
