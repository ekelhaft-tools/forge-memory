"""Print the licences of forge-memory and of every crate in its release files.

The licences of the crates ask for their text beside a binary. Fails if a crate
has none. Each argument NAME=FILE adds the licence of something else in them.
Needs Python 3.11+ and the crates in Cargo's cache; no network.
"""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
)
NAMES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def crates(target):
    """The packages that a build for this target needs, without build scripts."""
    command = ["cargo", "metadata", "--format-version=1", "--locked", "--offline"]
    result = subprocess.run(
        [*command, "--filter-platform", target], cwd=ROOT, check=True, capture_output=True
    )
    data = json.loads(result.stdout)
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    root = data["resolve"]["root"]
    seen, todo = {root}, [root]
    while todo:
        for dependency in nodes[todo.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                todo.append(dependency["pkg"])
    return [packages[package] for package in seen - {root}]


def texts(folder):
    """The licence files of a crate, in a fixed order."""
    found = sorted(f for f in folder.iterdir() if f.name.upper().startswith(NAMES))
    files = [g for f in found for g in (sorted(f.iterdir()) if f.is_dir() else [f])]
    return [f.read_text(encoding="utf-8").strip() for f in files]


def main():
    found = {(p["name"], p["version"]): p for target in TARGETS for p in crates(target)}
    print("forge-memory is licensed under either of the MIT license or the Apache")
    print("License, Version 2.0, at your option. Its programs contain what is listed")
    print("below and Rust's standard library, see LICENSES-rust.html.\n")
    users = {}
    for text in texts(ROOT):
        users.setdefault(text, []).append("forge-memory")
    missing = []
    for (name, version), package in sorted(found.items()):
        print(f"{name} {version}: {package['license']}")
        own = texts(Path(package["manifest_path"]).parent)
        if not own:
            missing.append(name)
        for text in own:
            users.setdefault(text, []).append(f"{name} {version}")
    for argument in sys.argv[1:]:
        name, file = argument.split("=", 1)
        print(f"{name}: see below")
        users.setdefault(Path(file).read_text(encoding="utf-8").strip(), []).append(name)
    if missing:
        sys.exit(f"no licence file: {', '.join(missing)}")
    for text, names in users.items():
        print(f"\n{'=' * 78}\n{', '.join(names)}\n{'=' * 78}\n\n{text}")


if __name__ == "__main__":
    main()
