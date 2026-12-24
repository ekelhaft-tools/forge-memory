# Working on forge-memory

forge-memory is a plugin for [FORGE](https://github.com/ekelhaft-tools/forge),
written in Rust: the command `forge memory …` and a context provider. It keeps
notes in Git repositories of the user, never in a project.

| Path | Content |
| --- | --- |
| `src/` | the program: a library with a thin `main.rs` |
| `tests/` | integration tests against the built binary |
| `skill/` | the skill that `forge memory skill` installs |
| `docs/usage.md` | every command, the file format and the limits |
| `docs/release.md` | how a release is built, signed and published |
| `tools/` | the scripts for a release |

## Build and check

You need Rust 1.95+ and Git 2.38+. Every change passes all of these:

```sh
cargo build --locked
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

`tests/forge.rs` runs against a real FORGE and is ignored by default. Name the
binary yourself; never call a bare `forge`, other tools use that name:

```sh
FORGE_BIN=/path/to/forge cargo test --locked --test forge -- --ignored
```

## Rules

- Build features as a FORGE session with the `forge-workflow` skill. Small
  fixes may go straight to a branch.
- A change in behaviour comes with a test that fails without it, and with its
  change to `docs/usage.md`.
- The program opens no network connection, runs no daemon and starts no agent.
  It never clones, fetches or pushes, and it writes nothing into a project.
- An entry is untrusted text. Never interpret it, and escape it in text output.
- Entries, retractions and their addresses stay readable: a later version
  still reads what an earlier one wrote.
- Errors and output never repeat a text in which the secret scan found
  something.

## Keep private things out

This repository is public. Name no private project, repository, session,
person, host or local path, neither in files nor in commit messages, pull
requests or session records. Examples and tests use invented names.

## Git

- Commit messages follow Conventional Commits. Sign every commit.
- Ask the owner before each push, pull request, merge and release. One yes
  covers one step.
