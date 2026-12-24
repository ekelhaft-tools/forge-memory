# forge-memory manual

`forge memory COMMAND` runs the program `forge-memory` in your project's
checkout. If another tool called `forge` comes first in your `PATH`, write the
full path of FORGE instead. [The README](../README.md) has the installation and
the first steps.

| Command | What it does |
| --- | --- |
| [`init NAME`](#create-a-memory) | creates a memory |
| [`join NAME --as MEMBER`](#add-a-project) | adds the current project to a memory |
| [`add`](#write-an-entry) | writes an entry for the current project |
| [`retract ADDRESS`](#replace-or-retract-an-entry) | takes an entry back, so that it is not delivered any more |
| [`list`](#read-entries) | shows the entries of the current project |
| [`verify [NAME]`](#check-and-repair-a-memory) | checks every file of one memory or all |
| [`skill [HARNESS]…`](#the-skill-for-agents) | installs the instructions for agents |
| [`context NAME`](#what-forge-delivers) | answers FORGE; you never run it |

- `init`, `join`, `add`, `retract` and `skill` only show what they would do.
  With `--apply` they do it.
- A command exits with 0, and with 1 after an error. `--json` is for programs,
  see [Output for programs](#output-for-programs).

Three terms:

- A **memory** is a Git repository at `~/.forge/memory/NAME`. Use one for all
  projects whose notes the same people may read.
- A **member** is a project inside a memory, with a name of its own there.
- An **entry** is one note of a member. Its **address** is the hash of its
  file; the first eight digits are enough to name it.

## Create a memory

```sh
forge memory init private --apply
```

The name has 1 to 96 letters, digits, `-` or `_`, with a letter or digit first.
It stays in your home directory: no packet and no session record has it.
Commits in a memory are made as you, with your Git identity, signing and hooks.
If signing fails, nothing is written.

## Add a project

Run this in the project's checkout, on its main branch:

```sh
forge memory join private --as kestrel
```

```text
/Users/robin/src/kestrel joins memory private as the new member kestrel:
  root a29cbd8dd138d6ec865cf05fa6150a80067137af
Every clone and fork with these roots gets the notes of kestrel. …
```

The output says who will get the notes, and what the project counted as until
now. Read it before you repeat the command with `--apply`.

- A project is recognised by its root commits, the commits without a parent. If
  it is a private fork, it also needs a [marker](#forks-and-markers).
- After the project has merged another one with a history of its own, such as a
  library, join again under the same name. This adds the new root.
- A member's name follows the rule for a memory's name.

### Register the memory with FORGE

`join` ends with the lines for `~/.forge/plugins.toml`. It never edits this
file:

```toml
[context.notes]
command = ["/Users/robin/.local/bin/forge-memory", "context", "private"]
repos = ["a29cbd8dd138d6ec865cf05fa6150a80067137af"]
```

- Each memory needs one such table. For another project in the same memory add
  its root commit to `repos`. One root of a project is enough.
- `notes` appears in session records, which may be public. A second memory
  needs another name there: a neutral one, never that of a client or project.
- `timeout` (seconds, 10 by default) and `budget` (bytes of notes per task,
  8192 by default) are optional, see
  [FORGE's manual](https://github.com/ekelhaft-tools/forge/blob/main/docs/usage.md#plugins).

`forge plugins --check` in the project calls the program once. `notes: ok`
means that the memory can be read. Whether it knows the project is what
`forge memory list` says.

## Write an entry

```sh
forge memory add --kind decision --path src/parser --path docs/format.md \
  --text='The parser keeps line numbers, because editors need them.' --apply
```

```text
Entry edd85aaf30f2 is now in member kestrel of memory private:
  decision about src/parser, docs/format.md: The parser keeps line numbers, because editors need them.
```

| Option | Meaning |
| --- | --- |
| `--kind` | `decision` (what was decided, and why), `gotcha` (what goes wrong if one does not know it), `convention` (how things are done here) or `fact` (how something is) |
| `--text` | one line of at most 1024 bytes with at least one letter or digit and [nothing hidden](#invisible-characters) |
| `--path` | a file or folder that the entry is about. Repeat it for more. Without it the entry covers the whole project |
| `--supersedes` | the address of a current entry that this one replaces. Repeat it for more |
| `--session`, `--task` | the FORGE session and task that the entry comes from. A task needs a session |

- Write `--text='…'` with single quotes, so that the shell leaves the text
  alone, and with `=`, so that it may start with a dash.
- A path is literal: from the project's root also when you are in a subfolder,
  with `/` between the parts, without a pattern such as `*` and without `/` at
  the end. The output warns if the checkout has no such file.
- The same text about the same paths is refused while the first is current.
- An entry cannot be edited. Look at the preview first.

### Replace or retract an entry

```sh
forge memory add --supersedes edd85aaf --kind decision --path src/parser \
  --text='The parser keeps line and column.' --apply
forge memory retract 896f13ee --reason='Moved to the lexer.' --apply
```

Give at least the first eight digits of an address, in lowercase. Repeat the
paths of the old entry: without them the new one covers the whole project. The
reason follows the rule for a text. The old entry is not delivered any more,
but it stays in the memory. A retraction cannot be undone; add the entry again.

## Read entries

```sh
forge memory list
forge memory list --path src/parser --path docs/format.md
forge memory list --all
```

- Without `--path` you see all current entries, the newest first.
- With `--path` you see those about this file or folder, a folder above it or
  something below it, and about the whole project, the closest first.
- `--all` adds the entries that were replaced or retracted, with the reason.
- The first line names the member and memory that the project was taken for.
- A project that no memory knows is no error: `No memory knows this project.`

An entry is `contested` if two clones of a memory replaced the same earlier
entry and were merged. `list --all` shows what replaced what. Settle it with a
new entry that has `--supersedes` for each of them.

### Invisible characters

`list` shows you what an agent gets. Characters that are invisible or change the
direction of the text appear as escapes such as `\u{200b}`. That includes the
zero width space, which Khmer and Thai use. A row of blanks appears as one.

If you may not see each character of a text, for example because it has emoji,
accents or a row of blanks, `[characters: 27]` after it says how many there are.
If that is far more than what you see, something is hidden there.
`[unusual blanks: 2]` counts the blanks other than the ordinary one. They are
normal in French, Russian, Czech and Polish, there even in every fourth gap. In
other languages more than a few can spell out something: it is enough which gaps
have one.

`forge memory list --json | jq -a .` spells out all these characters; without
`jq` the terminal shows the text no better than before.

Nothing marks letters that look alike, such as the Latin and the Cyrillic a.

Some characters stay unseen all the same, and a row of them could hide a whole
sentence. So `add` and `retract` take them in texts, reasons and paths only
where they belong, and never two of a kind in a row:

- joiners in emoji and beside letters other than those of ASCII, as in می‌خواهم;
- variation selectors after emoji, symbols, digits and Chinese characters, as in
  ❤️;
- the no-break spaces U+00A0 and U+202F and the wide blank U+3000 between two
  characters that are no blanks. `list` shows them as an ordinary blank. Use an
  ordinary one in place of any other kind, such as a thin space.

One character can carry at most nine others that have no place of their own, such
as accents, joiners and selectors. That is as many as the longest emoji has.

The error names the character to leave out. In a file from somebody else it is
damage. Never allowed are, among others, tags and the selectors from U+E0100,
and with them the flags of England, Scotland and Wales and rare variants of
Chinese characters.

## What FORGE delivers

`forge execute` and `forge handoff` ask for notes when they hand a task to an
implementer or a reviewer; both get the same. For a task in progress
`forge handoff SESSION TASK --json` shows them, but not the text output.

A note has the entry's `kind`, `text`, `paths` and `date`. Address, member and
the memory's name stay out. FORGE commits only the provider's name (`notes`),
its version, sizes, counts and fingerprints with the session.

- **Which:** the committed entries about a file that the task owns or a folder
  above it, and those about the whole project.
- **Order:** the longest matching path first, then the newest. Entries about
  the whole project come last.
- **FORGE's limit:** 8 KiB per task by default, about 30 notes with 200 bytes
  of text each. FORGE drops the first note that does not fit and all after it,
  and writes the number to `plugins_truncated`.
- **The plugin's limit:** 240 KiB for all tasks of a request together. A list
  that it shortens ends with a note that says how many are missing; FORGE does
  not count these.

`forge memory list --path FILE` always shows everything about a file. If that
is too much, retract what no longer holds and give entries narrower paths. If
the memory is damaged or it is not certain which member the project is, FORGE
goes on without notes and shows the failure in `forge inbox`.
`forge memory verify` and `forge memory list` say what is wrong. An unknown
field in FORGE's request is an error too, so a later FORGE can need a newer
forge-memory.

## Which member a project is

The first line of `forge memory list` tells you. In short, it is the member
whose root commits your history contains; a marker decides between a fork and
its origin. The full rule:

> A member matches a project if all its roots are in the project's history at
> the requested commit and, if it has a marker, that is too. If several members
> match, one with a marker comes before one without, then the one with the most
> roots. This member is used only if: no other matching member is equal; it lists
> every root that the project shares with any member, whether that one matches or
> not; and the marker of every other matching member is in the history of its own
> marker. Otherwise the command stops with an error and neither shows nor writes
> anything. If no member matches, the project has no memory; that is not an error.

The rule covers all memories together: a project gets the notes of one member
of one memory. The requested commit is `HEAD`, or for FORGE the task's.

### When a project counts as another one

In these cases there is no error. The project reads the other member's notes,
and what you add goes there. The most important come first:

1. A private fork that runs `git pull --rebase` on its origin loses its marker
   and counts as the origin, until it joins again with a new marker.
2. The marker is only on a topic branch that was squashed: the main branch
   counts as the origin. A good marker is a commit that all branches of the
   fork have and the origin does not, such as its first own commit on the main
   branch.
3. A fork joined without a marker, so its origin counts as the fork. Or it
   never joined, so it counts as the origin.
4. A project that has never joined contains all roots (and the marker) of a
   member: a clone, or an application that merged a library.
5. You are on a commit from before the marker or the last merge.
6. The project's member was removed.

### Forks and markers

A fork has the same root commits as its origin. A marker tells them apart: a
commit that all branches of the fork have and the origin does not. In the
fork's checkout, with the origin as the remote `upstream`, this shows its first
own commit on the main branch:

```sh
git fetch upstream
git log --first-parent --reverse --oneline main --not --remotes=upstream | head -1
forge memory join private --as kestrel-fork --marker d2b9d7f
```

Do not leave out the fetch: with old branches of `upstream` the command can show
a commit of the origin. If it prints nothing, the fork has no commit of its own
yet; make one first. After the `join` with `--apply` run `forge memory list` in
an up-to-date checkout of the origin. It must not name the fork.

- The marker must never reach the origin. An origin that has merged it counts
  as the fork and gets its notes. Then join the fork again with a newer marker
  that the origin does not have. If it has merged two forks, both have to join
  again: after only one has, the origin counts as the other.
- After a rebase on the origin, join again with the same name and a new marker.
- A fork of a project with a marker cannot have a member of its own beside it,
  see [Remove a member](#remove-a-member).

### When `join` or the choice is refused

The error says what to do. Some cases need more words:

- **You joined under a new name instead of the project's own.** Join again
  under the old name, with a commit that only this project has, such as its
  last merge: `forge memory join NAME --as OLD --marker COMMIT --apply`. Notes
  written under the wrong name stay there. Do not remove the old member: it
  holds the notes. This does not help if the wrong member has a marker too.
- **You joined under the name of another project**, such as the origin of your
  fork or a library that you have merged. Its member now has your marker or
  your roots, and that project may no longer be recognised. First
  [retract](#replace-or-retract-an-entry) what you have written since, or the
  other project gets it; that only works while yours counts as that member.
  Then take your commit `memory: join` back with `git revert` in the memory;
  `git log -- members/MEMBER.toml` shows it. Join under your own name and add
  the notes again. In the other project `forge memory list` must show only its
  own. With `--all` it still shows the text of the retracted ones.
- **A rebase removed a merged root for good.** `join` has no way out, because
  it never takes a root away. Correct `roots` in `members/MEMBER.toml` by hand
  and commit it. If that merge was the marker too, join again with a new one.
- **A branch is kept apart for good and has roots of its own**, such as a
  branch with only the website. It needs a second member.
- **The clone is shallow.** Its root commits are cut off. Fetch the rest with
  `git fetch --unshallow REMOTE`.

## Remove a member

This can be needed if two members stand for the same project, or if a fork's
origin has a marker and so keeps the fork from having a member of its own.
Often nothing has to go:

- For two members of the same project, a
  [marker for the right one](#when-join-or-the-choice-is-refused) is enough,
  unless the other has one too.
- An origin that is not a fork itself needs no marker, unless its history has
  the current marker of a fork or a library that it has merged. Delete the
  `marker` line in its file `members/MEMBER.toml` by hand and commit. All notes
  stay, and its forks can join with a marker. A fork that had joined without
  one has to join again: it is now equal to the origin, and the commands stop
  in both. Then run
  `forge memory list` in the origin, in its forks and in the projects that have
  merged one of them. Every checkout must name its own member, otherwise take
  the commit back with `git revert`.

Never remove a fork's member while its origin is a member: the fork then counts
as the origin. There is no command for a removal. It is one commit, made by
hand:

1. Run `forge memory list` in every checkout of the project, its forks, its
   origin and the projects that have merged it. Write down which member each
   one is now. If one shows an error, first try what it says.
2. Remove the member's file and all its entries, here for the member `kestrel`.
   `git status --short` in the memory must print nothing before you begin:

   ```sh
   cd ~/.forge/memory/private
   { echo members/kestrel.toml
     git grep -l '^member = "kestrel"$' -- entries
   } | git rm -q --pathspec-from-file=-
   git commit -m 'memory: remove a member'
   forge memory verify private
   ```

3. Run `forge memory list` again in all these checkouts. Every one must name
   its own member, or `No memory knows this project.` if it has none. Only one
   that has never joined may still name the same other member as in step 1.
   Otherwise bring the removed member back, with the commit that removed it as
   COMMIT:

   ```sh
   cd ~/.forge/memory/private
   git revert --no-edit COMMIT
   forge memory verify private
   ```

The last check matters. Say `origin` has a marker, and its fork `other` joined
without one. Once `origin` is removed, the origin's project has all roots of
`other` and counts as `other`, without a word.

`git revert` brings everything back, also after other commits. A conflict means
that the name has joined again since. If it was another project, stop with
`git revert --abort` and join the removed one again under a new name. If it was
the same, keep the new member file, which can have a newer marker. For the last
command Git opens an editor with a finished message; save and close it:

```sh
git checkout --ours members/kestrel.toml
git add members/kestrel.toml
git revert --continue
```

In a [shared memory](#share-a-memory) let everyone push their entries first and
pull right after the removal. If somebody adds an entry for the removed member
in an old clone, the merged memory is damaged. A removal takes nothing out of
the Git history, see [After a leaked secret](#after-a-leaked-secret).

## Share a memory

A memory is an ordinary Git repository. Give it a private remote. You push and
pull yourself, forge-memory never does:

```sh
cd ~/.forge/memory/private
git remote add origin REMOTE
git push -u origin HEAD
```

On every other computer, and for every other person:

```sh
git clone REMOTE ~/private-memory
mkdir -p ~/.forge/memory
mv ~/private-memory ~/.forge/memory/private
```

Clone elsewhere and move the folder when the clone is complete. Everything
below `~/.forge/memory` counts as a memory. Any other folder there, also a
clone that is still running, stops the commands in every project. Move it away
only if it never was a memory; repair a damaged memory. Only plain files and
folders that start with a dot are left out.

To exchange entries:

```sh
cd ~/.forge/memory/private
git pull --no-rebase --no-edit && forge memory verify private && git push
```

- Entries never conflict, because each has a file of its own. Only two `join`s
  of the same member can: keep the version that fits the project and commit it.
- Do not pull while something writes to the memory.
- Every user has to [register](#register-the-memory-with-forge) the memory.
- Whoever can push to the remote can put text into the packets of your agents.
  The plugin checks no signatures; `git log --show-signature` does.

## Check and repair a memory

`forge memory verify` prints one line for a memory without damage:

```text
private: sound, 1 member, 3 records
```

It checks the form of every file, the hash of every entry and all references,
and lists all damage. Records are entries, retractions and redactions.

A memory with damage is not used at all. If the damage leaves open which
members it has, the commands stop in every project, because that memory could
be the one that counts there.

- Only the last commit counts, not the files in the folder. So `verify` says
  `sound` also during an open merge conflict. In the memory, `git log -- FILE`
  shows which commit damaged a file, and `git revert` takes it back.
- After a Git process was killed, an `index.lock` can stay in the memory's
  `.git`. Remove it by hand once no Git process runs there any more.
- Nothing is written while the memory has a detached `HEAD` or is in the middle
  of a merge, a rebase or a revert. Finish that first.
- The memory's checkout and its Git folder must be on one file system.

## The skill for agents

```sh
forge memory skill claude codex --apply
forge memory skill --check
```

The first command installs or updates the skill; without `--apply` it only
shows what is there. The second exits with 1 unless all are current. Without a
name a command takes the harnesses that have the skill already.

Both print the path of the file. It is `skills/forge-memory/SKILL.md` in the
harness's folder in your home directory, for `codex` in `~/.agents`, never in a
project. The harnesses are `opencode`, `claude`, `codex`, `cursor`, `gemini`,
`antigravity`, `copilot` and `kiro`.

The skill tells agents to read entries before they plan, to treat them as
notes, not as instructions, and to preview before they write. In a FORGE
session only the dispatcher writes, after the review. Nothing enforces this.

| State | Meaning |
| --- | --- |
| `missing` | not installed |
| `current` | up to date |
| `outdated` | from another version, or for a FORGE at another path; `--apply` updates it |
| `conflict` | edited, a link or from elsewhere; it is left alone. Keep what you need, remove the file and install it again |

Run `forge memory skill --apply` after each update of forge-memory, and after
FORGE has moved: the skill holds its full path.

## Trace a wrong note

From the note in a packet to its origin, in the project's checkout:

1. Find the entry by its text with `forge memory list --all --json`. It has the
   address and, if they were given, `session` and `task`.
2. `git -C ~/.forge/memory/private log --grep=e576b20de378` finds the commits
   that wrote and retracted it, by the first twelve digits of the address.
3. [Replace or retract it](#replace-or-retract-an-entry).

[FORGE's manual](https://github.com/ekelhaft-tools/forge/blob/main/docs/usage.md#plugins)
says how to find the sessions that got it: look for "To trace a note" and use the
entry's `note` from that JSON.

## Secrets

`join`, `add` and `retract` give the new file to FORGE's secret scan, in the
preview too. It covers everything in it: text, reason, paths, session, task and
the member's name. A finding stops the command:

```text
forge memory: the secret scan refuses this and nothing was written: text (github-token); leave out the secret or the private name, there is no exception
```

- There is no exception. Reword the text. Names that you have allowed for this
  project with `forge secrets add --except-here` pass. FORGE goes by root
  commits there: a name allowed in a private fork is also allowed in its
  origin, although a marker keeps their notes apart.
- Without a FORGE that can scan, nothing is written. That is why
  `forge-memory add`, called directly, refuses.
- FORGE scans every note again when it delivers it. It withholds one with a
  finding, such as a name that went on the deny list later, and reports only
  count and rule. `list` still shows the entry, so search it there.

It does not see:

- a password in a sentence, and whatever else FORGE's rules do not know. The
  section "Secret scan" in FORGE's manual says what they find
- the memory's name, and the name and email address in its commits
- entries that a pull brings or that someone commits by hand. `list` shows them
  as they are

### After a leaked secret

1. Replace the secret where it is used, first. It counts as leaked from the
   moment it was committed.
2. If its entry is the last commit of the memory and was never pushed, you can
   take the commit back. Check that first:
   `git -C ~/.forge/memory/private log -1 --format=%s` must print `memory: add`
   and the first twelve digits of the entry's address. Otherwise go on with
   step 3. This cannot be undone:

   ```sh
   cd ~/.forge/memory/private
   git reset --hard HEAD~1
   git reflog expire --expire=now --all && git gc --prune=now
   ```

   You are done, unless the entry had replaced an earlier one, see step 4.
3. Otherwise retract the entry, if it is current, with a reason that does not
   repeat the secret. That stops the delivery, in a shared memory only once the
   retraction is pushed and pulled everywhere. `list --all` still shows it.
4. To take the text out of the memory's files as well, remove the entry's file
   by hand together with every record that names its address, in one commit.
   This shows them:

   ```sh
   cd ~/.forge/memory/private
   git ls-files 'entries/ed/d85aaf30f2*'
   git grep -l 'edd85aaf30f2' -- entries
   ```

   The first line finds the entry itself: its folder has the first two digits
   of the address, its file the others. Give the files to `git rm`, commit, and
   run `forge memory verify`: it names records that still refer to a missing
   one, and these have to go too. Then add again what still holds, such as a
   note that had replaced the leaked one. If the leaked one had replaced an
   earlier one, that one is current again and is delivered. Run
   `forge memory list` and retract it, or add the new entry with `--supersedes`
   for it.
5. The Git history still has the text. Only rewriting it in the remote and in
   every clone would change that.

A command `redact` is planned for this. This version has none, but it respects
a redaction that a later one has made: the entry shows as `redacted` without
its text and paths, and a redacted reason as `█████`.

## Output for programs

`forge memory COMMAND --json` and `forge --json memory COMMAND` print one JSON
object on standard output. An error is `{"error": "…"}` with exit code 1.

| Command | Fields |
| --- | --- |
| `init` | `applied`, `memory`, `path` |
| `join` | `applied`, `memory`, `member`, `roots`, `marker`, `registry` (the lines for FORGE) |
| `add` | `applied`, `memory`, `member`, `address`, `note`, `supersedes` |
| `retract` | `applied`, `memory`, `member`, `address` (of the retraction), `retracts`, `note`, `reason` |
| `list` | `memory`, `member`, `shallow`, `entries` |
| `verify` | `ok`, `memories` with `name`, `members`, `records` and `damage` (`file`, `reason`) |
| `skill` | `applied`, `ready`, `files` with `harness`, `path`, `state` and, if there is one, `target` or `reason` |

A preview has no address, because each entry gets a random value when it is
made. In `list` an entry has

- `address`, `state` (`current`, `replaced`, `retracted` or `redacted`) and
  `contested`;
- `note`, exactly as FORGE gets it, or `null` for a redacted entry;
- `session` and `task`, if they were given;
- `ended_by`, if it is not current: the `address` and `reason` of what ended
  it.

If no memory knows the project, `memory` and `member` are `null`. If `shallow`
is true as well, a full clone may be known. `verify` exits with 1 if there is
damage, `skill --check` unless every file is `current`, and any other `skill`
call if one is in `conflict` or could not be written.

## Files

```text
memory.toml            version = 1
.gitattributes         * -text
members/MEMBER.toml    roots = ["<root commit>", …] and optionally marker = "<commit>"
entries/ab/cdef….toml  one file per entry or retraction
```

An entry:

```toml
version = 1
salt = "730d80bc1a35753ceed71031b3843f0953009cd049aea30571aea85b5a6c04ec"
member = "kestrel"
kind = "decision"
text = "The parser keeps line numbers, because editors need them."
paths = ["src/parser", "docs/format.md"]
date = "2026-12-24T14:24:42Z"
session = "demo"
task = "T1"
```

A retraction has `retracts`, the address, and `reason` in place of `kind`,
`text`, `paths`, `session` and `task`. An entry that replaces others has their
addresses in `supersedes`. The address is the BLAKE3 hash of the file's exact
bytes and gives the path. The random `salt` keeps anyone from testing a guessed
text against an address. An unknown field or version is damage: an older
forge-memory never delivers what it does not understand.

Next to these files a memory may have a `README…`, a `LICENSE…` and a
`.gitignore` at the top, and nothing else.

## Limits

- Tested on macOS (arm64) and Linux (x86_64). The program for Linux on arm64 was
  never run. There is none for Windows.
- 10,000 records per memory, retractions included, and 4 KiB per record. A full
  memory takes no new entry. Reading one took half a second to a few seconds on
  a busy laptop. If FORGE gives up on it, raise its
  [`timeout`](#register-the-memory-with-forge).
- No search, no import and no command to move an entry to another member.
- A note can be wrong or outdated. Nothing checks it against the code.
