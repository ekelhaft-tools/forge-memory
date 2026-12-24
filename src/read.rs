//! `list` and `verify`: the commands that only read.

use crate::cli::{List, Verify};
use crate::entry::{Content, Record, literal_path};
use crate::git::Repo;
use crate::output::{Outcome, printable, shows_nothing};
use crate::store::{Damage, Listed, Memory, Store, select};
use crate::{Env, Result};
use serde_json::{Value, json};

/// Show the entries of the project around the current directory. A project
/// that no memory knows has none, which is no error.
pub fn list(env: &Env, args: &List) -> Result<Outcome> {
    let paths: Vec<_> = args
        .paths
        .iter()
        .map(|raw| asked(raw))
        .collect::<Result<_>>()?;
    let project = Repo::open(&env.dir)?;
    let shallow = project.is_shallow();
    let store = Store::load(env)?;
    let head = project.head()?;
    let Some(membership) = store.membership(&project, head.as_deref())? else {
        return Ok(Outcome::new(
            json!({"memory": null, "member": null, "shallow": shallow, "entries": []}),
            unknown(shallow && !store.memories.is_empty()),
        ));
    };
    let mut entries = if args.all {
        membership.all()
    } else {
        membership.current()
    };
    if !paths.is_empty() {
        entries = select(&entries, |entry| entry.touches(&paths));
    }

    let (memory, member) = (&membership.memory().name, membership.member());
    let found = match (args.all, entries.len()) {
        (true, 0) => "no entries".into(),
        (true, n) => {
            let current = entries.iter().filter(|one| one.ended_by.is_empty());
            format!(
                "{} ({} current)",
                count(n, "entry", "entries"),
                current.count()
            )
        }
        (false, 0) => "no current entries".into(),
        (false, n) => count(n, "current entry", "current entries"),
    };
    let mut title = format!("{member} in memory {memory}: {found}");
    if !paths.is_empty() {
        title.push_str(&format!(" for {}", paths.join(", ")));
    }
    let mut blocks = vec![printable(&title)];
    blocks.extend(entries.iter().map(block));
    if entries.iter().any(|one| one.contested) {
        blocks.push(
            "contested: another current entry goes back to the same earlier one. To see which \
             belong together, run `forge memory list --all` and follow `replaced by` from the \
             earlier entry. A new entry that replaces the current ones among them, with \
             `--supersedes` for each, settles it."
                .into(),
        );
    }
    let entries: Vec<_> = entries.iter().map(object).collect();
    Ok(Outcome::new(
        json!({"memory": memory, "member": member, "shallow": shallow, "entries": entries}),
        blocks.join("\n\n"),
    ))
}

/// Check one memory or all, and show everything that is wrong. This needs no
/// project: the other commands send the user here when a memory is damaged.
pub fn verify(env: &Env, args: &Verify) -> Result<Outcome> {
    let mut store = Store::load(env)?;
    if let Some(name) = &args.name {
        store.memory(name)?;
        store.memories.retain(|memory| memory.name == *name);
    }
    let memories = &store.memories;
    let ok = memories.iter().all(|memory| memory.damage.is_empty());
    let mut lines: Vec<_> = memories
        .iter()
        .flat_map(|memory| report(env, memory))
        .collect();
    if memories.is_empty() {
        let folder = env.memories().display().to_string();
        lines.push(format!("There is no memory in {}.", printable(&folder)));
    }
    let mut damage = memories.iter().flat_map(|memory| &memory.damage);
    if damage.any(|one| one.file.is_some()) {
        // Whoever opens the file in the folder can see another content.
        lines.push(
            "\nOnly the last commit of a memory counts, not the files in its folder. There, \
             `git show HEAD:FILE` shows what was read. Commit a repair, then verify again."
                .into(),
        );
    }
    let memories: Vec<_> = memories
        .iter()
        .map(|memory| {
            let damage = memory.damage.iter();
            let damage =
                damage.map(|Damage { file, reason }| json!({"file": file, "reason": reason}));
            json!({
                "name": memory.name,
                "members": memory.members.len(),
                "records": memory.count(),
                "damage": damage.collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Outcome {
        json: json!({"ok": ok, "memories": memories}),
        text: lines.join("\n"),
        ok,
    })
}

/// A path that a person asks about. Shells add the slash after a folder.
fn asked(raw: &str) -> Result<&str> {
    let path = raw.strip_suffix('/').unwrap_or(raw);
    literal_path(path)
        .map(|()| path)
        .map_err(|rule| format!("--path '{raw}': {rule}"))
}

/// What to say when no memory knows the project. With the whole history one
/// `might` know it.
fn unknown(might: bool) -> String {
    let mut text = "No memory knows this project.".to_owned();
    if might {
        text.push_str(
            " Its history is cut off here, so one may know it all the same. Run `git fetch \
             --unshallow REMOTE`, with the remote that was fetched with `--depth`, and try again.",
        );
    }
    text
}

/// How a record ends an entry, and why if it says so.
fn end(record: &Record) -> (&'static str, Option<&str>) {
    match &record.content {
        Content::Entry(_) => ("replaced", None),
        Content::Retraction { reason, .. } => ("retracted", Some(reason)),
        Content::Redaction { reason, .. } => (REDACTED, Some(reason)),
    }
}

/// After a merge of two clones several records can end one entry. The strongest
/// one gives the state: an entry that was withdrawn is wrong, replaced or not.
fn state(listed: &Listed) -> &'static str {
    [REDACTED, "retracted", "replaced"]
        .into_iter()
        .find(|state| listed.ended_by.iter().any(|(_, by)| end(by).0 == *state))
        .unwrap_or("current")
}

/// The state of an entry whose text nobody should see any more. Its file can
/// still be there.
const REDACTED: &str = "redacted";

/// An entry for programs.
fn object(listed: &Listed) -> Value {
    let state = state(listed);
    let note = listed.record.note().filter(|_| state != REDACTED);
    let mut object = json!({
        "address": listed.address.to_string(),
        "state": state,
        "contested": listed.contested,
        "note": note,
    });
    if let Some(session) = &listed.entry.session {
        object["session"] = json!(session);
    }
    if let Some(task) = &listed.entry.task {
        object["task"] = json!(task);
    }
    if !listed.ended_by.is_empty() {
        let ends = listed.ended_by.iter().map(|(address, by)| {
            let mut one = json!({"address": address.to_string()});
            if let Some(reason) = end(by).1 {
                one["reason"] = json!(reason);
            }
            one
        });
        object["ended_by"] = ends.collect();
    }
    object
}

/// An entry for people: what it is about, its text, and what ended it. A
/// redacted one shows neither its text nor what it is about, such as a path.
fn block(listed: &Listed) -> String {
    let entry = listed.entry;
    let state = state(listed);
    let mut head = vec![listed.address.short()];
    if listed.contested {
        head.push("contested".into());
    } else if state != "current" {
        head.push(state.into());
    }
    let mut lines = Vec::new();
    if state != REDACTED {
        let date = listed.record.date.to_string();
        let day = date.split('T').next().unwrap_or(&date);
        head.extend([entry.kind.as_str().into(), day.into()]);
        head.push(if entry.paths.is_empty() {
            "whole project".into()
        } else {
            let paths: Vec<_> = entry.paths.iter().map(|path| words(path)).collect();
            paths.join(", ")
        });
        lines.push(format!("  {}", words(&entry.text)));
    }
    lines.insert(0, head.join("  "));
    for (address, by) in &listed.ended_by {
        let (how, reason) = end(by);
        let reason = reason
            .map(|reason| format!(": {}", words(reason)))
            .unwrap_or_default();
        lines.push(format!("  {how} by {}{reason}", address.short()));
    }
    let lines: Vec<_> = lines.iter().map(|line| printable(line)).collect();
    lines.join("\n")
}

/// The words of a text with one space between them. A terminal wraps long lines
/// without the indent, so with enough blanks a text could put the head of an
/// entry that does not exist at the start of a line. Such a head now lacks the
/// double spaces of a real one, as far as Unicode says what is blank. What a font
/// lacks can look like a gap all the same.
fn words(text: &str) -> String {
    // Braille without a dot is no white space for Unicode, but looks like it.
    // [`printable`] escapes the fillers that do.
    let words = text
        .split(|c: char| c.is_whitespace() || c == '\u{2800}')
        .filter(|word| !word.chars().all(shows_nothing));
    words.collect::<Vec<_>>().join(" ")
}

/// The state of a memory: one line, and one more for each damage.
fn report(env: &Env, memory: &Memory) -> Vec<String> {
    let name = &memory.name;
    let members = count(memory.members.len(), "member", "members");
    let records = count(memory.count(), "record", "records");
    let mut lines = Vec::new();
    if memory.damage.is_empty() {
        lines.push(format!("{name}: sound, {members}, {records}"));
    } else {
        let folder = env.memories().join(name);
        lines.push(format!(
            "{name}: damaged, {members} and {records} could be read, in {}",
            folder.display()
        ));
    }
    lines.extend(memory.damage.iter().map(|Damage { file, reason }| {
        let place = file.as_deref().unwrap_or("the memory as a whole");
        format!("  {place}: {reason}")
    }));
    lines.iter().map(|line| printable(line)).collect()
}

fn count(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}
