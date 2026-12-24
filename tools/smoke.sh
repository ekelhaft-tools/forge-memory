#!/bin/sh
# Tries a built forge-memory with a real FORGE, in a home directory of its own.
# usage: smoke.sh /PATH/TO/forge-memory-SYSTEM /PATH/TO/forge
set -eu
[ $# = 2 ] && [ -x "$1" ] && [ -x "$2" ] || { echo "usage: smoke.sh PLUGIN FORGE" >&2; exit 2; }
work=$(mktemp -d "${TMPDIR:-/tmp}/forge-memory-smoke.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/home/.forge" "$work/project/src"
cp "$1" "$work/bin/forge-memory"
cp "$2" "$work/bin/forge"
export HOME="$work/home" PATH="$work/bin:$PATH" GIT_CONFIG_NOSYSTEM=1
unset GIT_CONFIG_GLOBAL XDG_CONFIG_HOME
git config --global user.name Robin
git config --global user.email robin@example.invalid
git config --global init.defaultBranch main
cd "$work/project"
git init -q
echo 'fn main() {}' > src/main.rs
git add -A
git commit -qm 'first commit'

forge memory --version
forge memory init private --apply > /dev/null
forge memory join private --as kestrel --apply > join.txt
sed -n '/^\[context/,$p' join.txt > "$HOME/.forge/plugins.toml"
forge memory add --kind fact --path src/main.rs --text='The program starts here.' --apply > /dev/null
forge memory list > list.txt
grep -q 'The program starts here.' list.txt
forge memory verify > verify.txt
grep -qx 'private: sound, 1 member, 1 record' verify.txt
forge memory skill claude --apply > /dev/null
forge memory skill --check > /dev/null
forge plugins --check > check.txt || { cat check.txt; exit 1; }
grep '^notes: ok, version ' check.txt
echo 'smoke test passed'
