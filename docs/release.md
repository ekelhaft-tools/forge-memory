# Release

The owner decides about each release. Ask before the tag is pushed and again
before the release is published; one yes covers one step. Never move or delete
a pushed tag and never replace a published file: make a new version instead.

## Prepare

In a pull request: set the version in `Cargo.toml` and `Cargo.lock`, write the
entry in `CHANGELOG.md` and change the version in the README. All checks in
`AGENTS.md` pass on macOS and Linux.

## Build

You need a Linux x64 host with Git, Rust 1.95+, Python 3.11+, `cargo-zigbuild`,
Zig, `file` and these Rust targets: `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`. The
first release used Rust 1.100.0, cargo-zigbuild 0.23.0 and Zig 0.15.1. The Linux
programs need glibc 2.28 or later.

```sh
# in a checkout of main, after the merge; copy the archive and the script to the host
git archive --format=tar HEAD > forge-memory.tar
# on the host; `matrix` must not exist
bash build-matrix.sh forge-memory.tar "$PWD/matrix"
```

Remove an older `target/matrix/` from your checkout and copy `matrix/` there. It
has a program for each system, the licences of what is in them, the source
revision and the checksums. Both commands have to succeed:

```sh
(cd target/matrix && shasum -a 256 --check SHA256SUMS)
test "$(cat target/matrix/REVISION)" = "$(git rev-parse HEAD)" && echo same revision
```

Try each program on a system that can run it, and note which ones you could not
try:

```sh
sh tools/smoke.sh target/matrix/forge-memory-macos-arm64 /PATH/TO/forge
```

## Sign

The tag carries the checksums, so that swapped files on the release page do not
go unnoticed.

```sh
VERSION=0.1.0
{ printf 'forge-memory %s\n\n' "$VERSION"; cat target/matrix/SHA256SUMS; } > target/tag.txt
git tag -s -F target/tag.txt "v$VERSION" "$(cat target/matrix/REVISION)"
git verify-tag "v$VERSION"
```

After the owner's yes:

```sh
git push origin "v$VERSION"
```

GitHub must show the tag as verified.

## Publish

The notes are the version's entry in `CHANGELOG.md`:

```sh
awk -v v="$VERSION" '/^## / {p = ($2 == v); next} p' CHANGELOG.md > target/notes.md
cat target/notes.md
```

After the owner's yes:

```sh
gh release create "v$VERSION" --verify-tag --title "forge-memory $VERSION" \
  --notes-file target/notes.md target/matrix/*
```

Then follow the README's download commands once, without a login.
