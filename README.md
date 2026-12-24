# forge-memory

A plugin for [FORGE](https://github.com/ekelhaft-tools/forge) that lets later
work see what earlier work learned.

You or your agent write a short note about a project, for example "Parse errors
carry no line before normalisation". When a later FORGE session hands out a
task that owns a file the note is about, the note is in the agent's packet.

- The notes are in a Git repository of your own below `~/.forge/memory`, called
  a memory. Nothing is ever written into the project.
- One memory can serve many projects. Each project gets only its own notes.
- FORGE's secret scan checks every note before it is written.
- No service, no daemon, no network: forge-memory never clones, fetches or
  pushes. If you want to share a memory, you do it with plain Git.

## Install

You need FORGE 0.5.0 or later and Git 2.38+. The
[releases](https://github.com/ekelhaft-tools/forge-memory/releases) have
programs for macOS 13 or later and for Linux with glibc 2.28 or later. `FILE`
is `forge-memory-macos-arm64` (Apple silicon), `forge-memory-macos-x64`,
`forge-memory-linux-x64` or `forge-memory-linux-arm64`:

```sh
FILE=forge-memory-macos-arm64
URL=https://github.com/ekelhaft-tools/forge-memory/releases/latest/download
curl -fLO "$URL/$FILE" -fLO "$URL/SHA256SUMS"
shasum -a 256 --check --ignore-missing SHA256SUMS
```

The last command has to print `OK` for your file. If your Linux has no `shasum`,
use `sha256sum` with the same options, but without `-a 256`. Then install it:

```sh
mkdir -p ~/.local/bin
install -m 755 "$FILE" ~/.local/bin/forge-memory
forge memory --version
```

The folder has to be in your `PATH`, because FORGE looks there for
`forge memory`. If another tool called `forge` comes first in it, write the full
path of FORGE instead.

- The same checksums are in the signed tag. `git cat-file -p v0.1.0` in a clone
  shows them, and GitHub marks the tag as verified.
- The programs are not signed by Apple. If you download one with a browser,
  macOS refuses to start it; with `curl` it starts.
- Tested on macOS (arm64) and Linux (x86_64). The program for Linux on arm64 was
  built but never run. There is nothing for Windows yet.

To build it yourself you need Rust 1.95+. Cargo installs into `~/.cargo/bin`:

```sh
cargo install --locked --git https://github.com/ekelhaft-tools/forge-memory --tag v0.1.0
```

## First steps

Commands that write only show what they would do. With `--apply` they do it.

**1. Create a memory.** Its name stays on your computer:

```sh
forge memory init private --apply
```

**2. Add your project.** Run this in its checkout. `kestrel` is the name that
the project gets inside the memory:

```sh
forge memory join private --as kestrel
```

The output says who will get the notes. If that is right, repeat the command
with `--apply`. If the project is a private fork, read
[Forks and markers](docs/usage.md#forks-and-markers) first: without a marker
the project that it was forked from gets the notes too.

**3. Register the memory with FORGE.** `join` also prints three lines. Put them
into `~/.forge/plugins.toml` yourself:

```toml
[context.notes]
command = ["/Users/robin/.local/bin/forge-memory", "context", "private"]
repos = ["a29cbd8dd138d6ec865cf05fa6150a80067137af"]
```

Then let FORGE call the program once. The last line should be
`notes: ok, version 0.1.0`:

```sh
forge plugins --check
```

**4. Write a note.** `list` then shows it:

```sh
forge memory add --kind gotcha --path src/parser \
  --text='Parse errors carry no line before normalisation.' --apply
forge memory list
```

```text
kestrel in memory private: 1 current entry

e576b20de378  gotcha  2026-12-24  src/parser
  Parse errors carry no line before normalisation.
```

**5. See it delivered.** From now on every task that owns a file in
`src/parser` gets the note when `forge execute` hands it out. This shows it
again while the task is being worked on, as `plugins` in the output:

```sh
forge handoff SESSION TASK --json
```

```json
"plugins":{"notes":[{"kind":"gotcha","text":"Parse errors carry no line before normalisation.","paths":["src/parser"],"date":"2026-12-24T14:18:14Z"}]}
```

**6. Tell your agents.** This installs a skill with the rules for reading and
writing notes, here for Claude Code:

```sh
forge memory skill claude --apply
```

## Before you rely on it

- A project is recognised by its Git history. Clones and forks count as the
  same project unless a marker sets them apart. The first line of
  `forge memory list` says which project yours was taken for.
- The secret scan does not see everything, such as a password in a sentence.
- No command edits or deletes a note. You can replace or retract it, but Git
  keeps the text. Notes can be wrong, and they are no instructions for agents.

[The manual](docs/usage.md) has every command, sharing, the file format and all
limits.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
