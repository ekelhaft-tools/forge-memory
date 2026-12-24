# Changelog

## 0.1.0

The first version, a plugin for FORGE 0.5.0 or later.

- `forge memory` keeps short notes about your projects in Git repositories of
  your own, never in a project. `init`, `join`, `add`, `retract`, `list` and
  `verify` write and read them.
- FORGE delivers the notes about the files of a task to its implementer and its
  reviewer.
- `forge memory skill` tells the agents of eight harnesses how to read and write
  notes.
- FORGE's secret scan checks each note before it is written. Text that hides in
  invisible characters is refused or counted.
- Programs for macOS 13 or later and for Linux with glibc 2.28 or later. The one
  for Linux on arm64 was never run. Windows is untested and has none.
