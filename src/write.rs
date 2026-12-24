//! `init`, `join`, `add` and `retract`: the commands that change a memory.
//!
//! What someone types here becomes immutable. So nothing keeps or shows it before
//! FORGE's secret scan has passed the very bytes that are committed. The scan
//! runs before the memory is locked. Under the lock the same checks run again,
//! on the state of that moment, and have to come to the same result.

use crate::cli::{Add, Init, Join, Retract};
use crate::entry::{Address, Content, Entry, Record, identifier};
use crate::git::{Change, Repo};
use crate::output::{Outcome, printable, recorded};
use crate::store::{GOOD_MARKER, Listed, MAX_RECORDS, Member, Membership, Store, new_memory};
use crate::{Env, Result, not_implemented, scan};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const PREVIEW: &str = "Nothing was written. Repeat the command with --apply.";
const CHANGED: &str = "another command has changed the memory in the meantime and nothing was \
                       written; look at it and try again";
/// The fewest digits of an address that a command takes.
const FEWEST_DIGITS: usize = 8;

pub fn init(env: &Env, args: &Init) -> Result<Outcome> {
    let name = &args.name;
    identifier(name).map_err(|rule| format!("the memory's name: {rule}"))?;
    let memories = env.memories();
    let dir = memories.join(name);
    // Without following a link: one that leads nowhere is in the way as well.
    if dir.symlink_metadata().is_ok() {
        return Err(format!("{} already exists", dir.display()));
    }
    if args.apply {
        create(&memories, &dir)?;
    }
    let what = if args.apply { "is" } else { "will be" };
    let shown = printable(&dir.to_string_lossy());
    let lines = vec![
        format!("Memory {name} {what} a new Git repository at {shown}."),
        format!("A project gets into it with `forge memory join {name} --as MEMBER`."),
    ];
    let json = json!({"applied": args.apply, "memory": name, "path": dir.to_string_lossy()});
    Ok(outcome(json, lines, args.apply))
}

/// Make the memory in a hidden folder and move it to its place when it is
/// complete. The commit can wait for a passphrase, and as long as `dir` had no
/// commit, it would stop every command in every project as a damaged memory.
/// After an error the hidden folder goes away. Only a command that is killed or
/// interrupted leaves it there, where [`Store::load`] skips it.
fn create(memories: &Path, dir: &Path) -> Result<()> {
    let failed = |e: std::io::Error| format!("{}: {e}", memories.display());
    fs::create_dir_all(memories).map_err(failed)?;
    let hidden = tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(memories)
        .map_err(failed)?;
    let draft = hidden.path().join("memory");
    Repo::init(&draft)?.write(|_| {
        Ok(Change {
            files: new_memory(),
            message: "memory: init".into(),
        })
    })?;
    fs::rename(&draft, dir).map_err(|e| format!("{}: {e}", dir.display()))
}

pub fn join(env: &Env, args: &Join) -> Result<Outcome> {
    let file = Member::path(&args.member).map_err(|rule| format!("the member's name: {rule}"))?;
    let project = Project::open(env)?;
    let store = Store::load(env)?;
    let new = project.joined(&store, args)?;
    let bytes = new.to_bytes()?;
    // Before the name can appear in an error or in the result.
    let typed = ("the member's name", args.member.as_str());
    scan::check(env, project.repo.root(), &bytes, typed)?;
    project.becomes(&store, args, &new)?;
    let registry = registry(env, &args.name, &new)?;

    let memory = store.memory(&args.name)?;
    let old = memory.members.get(&args.member);
    let before = project.counts_as(&store);
    let mut lines = project.what_joining_does(args, before.as_deref(), old, &new)?;
    lines.push(
        "FORGE asks for the notes once ~/.forge/plugins.toml has the lines below. If this memory \
         is in there already, only add the missing roots to its `repos`. If another memory is \
         called `notes`, take another neutral name: it appears in session records."
            .into(),
    );
    lines.extend(registry.lines().map(str::to_owned));

    // Whoever only wants to see these lines again can join again.
    if args.apply && old != Some(&new) {
        memory.sound()?.write(|_| {
            let now = Store::load(env)?;
            // The user has seen what the project and the member were before.
            let same = now.memory(&args.name)?.members.get(&args.member) == old;
            if !same || project.counts_as(&now) != before {
                return Err(CHANGED.into());
            }
            // Nothing it returns can be new, but its checks can fail by now.
            project.joined(&now, args)?;
            project.becomes(&now, args, &new)?;
            Ok(Change {
                files: [(file, bytes)].into(),
                message: "memory: join".into(),
            })
        })?;
    }

    let json = json!({
        "applied": args.apply,
        "memory": args.name,
        "member": args.member,
        "roots": new.roots,
        "marker": new.marker,
        "registry": registry,
    });
    Ok(outcome(json, lines, args.apply))
}

pub fn add(env: &Env, args: &Add) -> Result<Outcome> {
    let project = Project::open(env)?;
    let store = Store::load(env)?;
    let new = NewRecord::make(env, &project, &store, args.apply, |at| addition(at, args))?;

    let mut lines = vec![match new.address {
        Some(address) => format!("Entry {} is now in {}:", address.short(), place(&new.at)),
        None => format!("A new entry for {}:", place(&new.at)),
    }];
    lines.extend(new.record.entry().map(line));
    if let Some(session) = &args.session {
        let task = args.task.iter().map(|task| format!(", task {task}"));
        lines.push(format!("From session {session}{}", String::from_iter(task)));
    }
    let replaced = new.ends();
    if !replaced.is_empty() {
        lines.push("It replaces:".into());
        lines.extend(replaced.iter().map(titled));
    }
    for path in &args.paths {
        if !exists(project.repo.root(), path) {
            lines.push(format!(
                "Check the spelling: this checkout has no {}. An entry is found only by the \
                 exact path from the project's root.",
                printable(path)
            ));
        }
    }
    let mut json = new.json();
    json["note"] = json!(new.record.note());
    let supersedes = new.record.references().iter().map(Address::to_string);
    json["supersedes"] = supersedes.collect();
    Ok(outcome(json, lines, args.apply))
}

pub fn retract(env: &Env, args: &Retract) -> Result<Outcome> {
    let project = Project::open(env)?;
    let store = Store::load(env)?;
    let new = NewRecord::make(env, &project, &store, args.apply, |at| {
        Ok(Content::Retraction {
            retracts: find(&at.all(), &args.address)?,
            reason: args.reason.clone(),
        })
    })?;

    let what = if args.apply {
        "Retracted"
    } else {
        "To be retracted"
    };
    let mut lines = vec![format!("{what} from {}:", place(&new.at))];
    let retracted = new.ends();
    lines.extend(retracted.iter().map(titled));
    lines.push(format!("Reason: {}", recorded(&args.reason)));
    let mut json = new.json();
    for old in retracted {
        json["retracts"] = json!(old.address.to_string());
        json["note"] = json!(old.record.note());
    }
    json["reason"] = json!(args.reason);
    Ok(outcome(json, lines, args.apply))
}

/// The current project at the commit of its `HEAD`.
struct Project {
    repo: Repo,
    head: Option<String>,
}

impl Project {
    fn open(env: &Env) -> Result<Self> {
        let repo = Repo::open(&env.dir)?;
        let head = repo.head()?;
        Ok(Self { repo, head })
    }

    fn head(&self) -> Result<&str> {
        self.head
            .as_deref()
            .ok_or_else(|| "this project has no commit yet, so nothing identifies it".into())
    }

    /// The member that a new record is for.
    fn member<'a>(&self, store: &'a Store) -> Result<Membership<'a>> {
        let Some(at) = store.membership(&self.repo, self.head.as_deref())? else {
            let cut_off = if self.repo.is_shallow() {
                "; its history is cut off here, so a full clone may be known already"
            } else {
                ""
            };
            return Err(format!(
                "no memory knows this project; a person can add it with \
                 `forge memory join NAME --as MEMBER`{cut_off}"
            ));
        };
        // One more, and no command could use the memory any longer.
        if at.memory().count() >= MAX_RECORDS {
            return Err(format!(
                "memory {} is full: it has {MAX_RECORDS} records",
                at.memory().name
            ));
        }
        Ok(at)
    }

    /// What the member's file says after joining from here. No error repeats the
    /// member's name, because nothing has scanned it yet.
    fn joined(&self, store: &Store, args: &Join) -> Result<Member> {
        let memory = store
            .memory(&args.name)
            .map_err(|e| format!("{e}; `forge memory init` makes a new one"))?;
        memory.sound()?;
        if self.repo.is_shallow() {
            return Err(
                "the history of this project is cut off, so its root commits are not known; run \
                 `git fetch --unshallow REMOTE` first and name the remote that was fetched with \
                 `--depth`"
                    .into(),
            );
        }
        let head = self.head()?;
        let roots: BTreeSet<_> = self.repo.roots(head)?.into_iter().collect();
        let marker = args
            .marker
            .as_deref()
            .map(|commit| self.marker(head, &roots, commit))
            .transpose()?;
        let Some(old) = memory.members.get(&args.member) else {
            let mut names = memory.members.keys();
            // They would be one file on macOS and Windows.
            if names.any(|name| name.eq_ignore_ascii_case(&args.member)) {
                return Err(
                    "the memory has a member whose name differs only in capital letters; use \
                     that name only for the same project, and never for a fork or its origin; \
                     otherwise choose another one"
                        .into(),
                );
            }
            return Ok(Member { roots, marker });
        };
        if !old.roots.is_subset(&roots) {
            return Err(
                "the member has a root commit that is not in this history, and joining from here \
                 would take it away; if this is the same project, join from a commit that has all \
                 of them, such as the main branch after the last merge; if it is another one, \
                 such as a fork or its origin, choose another name"
                    .into(),
            );
        }
        if let (None, Some(kept)) = (&marker, &old.marker)
            && !self.repo.history_has(head, kept)?
        {
            // This has to come before any look at other members: without its marker
            // a fork counts as its origin, and must not take that name.
            return Err(format!(
                "the member's marker {kept} is not in this history; if only this branch lacks it, \
                 such as a mirror of the origin, join from another one; if it never came to the \
                 main branch, or a rebase has replaced it, join under the same name with \
                 `--marker` and {GOOD_MARKER}; if this is another project, such as the origin of \
                 that member, choose another name"
            ));
        }
        // Without its marker the notes of a fork would go to its origin too.
        let marker = marker.or_else(|| old.marker.clone());
        Ok(Member { roots, marker })
    }

    /// The full name of a commit that can set this project apart from others.
    fn marker(&self, head: &str, roots: &BTreeSet<String>, commit: &str) -> Result<String> {
        let marker = self.repo.commit(commit)?;
        if !self.repo.history_has(head, &marker)? {
            return Err("the marker is not in the history of HEAD".into());
        }
        if roots.contains(&marker) {
            return Err(format!(
                "the marker is a root commit, which the origin of a fork has as well; take \
                 {GOOD_MARKER}, or make one there if it has none yet"
            ));
        }
        Ok(marker)
    }

    /// The member that the project is now. A project that nothing knows has none,
    /// and neither has one whose member is not certain: joining is the way out.
    fn counts_as(&self, store: &Store) -> Option<String> {
        let at = store.membership(&self.repo, self.head.as_deref());
        at.ok().flatten().map(|at| place(&at))
    }

    /// Check on a copy of the memories that the project is this member once it
    /// has joined. Otherwise its notes would go elsewhere, or nowhere.
    fn becomes(&self, store: &Store, args: &Join, new: &Member) -> Result<()> {
        let mut after = store.clone();
        let mut memories = after.memories.iter_mut();
        if let Some(memory) = memories.find(|memory| memory.name == args.name) {
            memory.members.insert(args.member.clone(), new.clone());
        }
        let member = after
            .membership(&self.repo, self.head.as_deref())
            .map_err(|e| match self.counts_as(store) {
                // The error says how to join again, here or in a fork. Nobody should
                // do that after a slip, while the project has its own member.
                Some(now) => format!(
                    "this project is already {now}; if that is its own member, there is nothing \
                     to do; if that is another project, such as its origin or a fork of it, this \
                     project cannot join like that: {e}"
                ),
                None => format!("this project cannot join like that: {e}"),
            })?;
        match member {
            Some(at) if place(&at) == title(&args.member, &args.name) => Ok(()),
            // The new member lists all roots, so the other one wins by its marker
            // alone. Another marker would only make it a tie. The first own commit of
            // a fork that was merged here is no example for one that is not here.
            Some(at) => Err(format!(
                "this project would still be {}, whose marker is in its history; if that is its \
                 own member, there is nothing to do; if that is a fork of it, whose marker it has \
                 merged, join the fork again from its own checkout, with `--marker` and a commit \
                 that all its branches have and this project does not; if that is its origin, it \
                 can have no member of its own beside that one; never join under the name of \
                 another project, because the notes of both would then go to both",
                place(&at)
            )),
            // `joined` lists only what is in this history, so this cannot be.
            None => Err("this project cannot join like that: no member would match it".into()),
        }
    }

    /// For the user, who has to notice when this is the wrong project or when
    /// the wrong projects get the notes. `before` is what the project was.
    fn what_joining_does(
        &self,
        args: &Join,
        before: Option<&str>,
        old: Option<&Member>,
        new: &Member,
    ) -> Result<Vec<String>> {
        let member = &args.member;
        let root = printable(&self.repo.root().to_string_lossy());
        let memory = &args.name;
        let mut lines = vec![match old {
            None => format!("{root} joins memory {memory} as the new member {member}:"),
            Some(old) if old == new => {
                format!("{root} is member {member} of memory {memory} already, nothing changes:")
            }
            Some(_) => format!("{root} joins memory {memory} as member {member}, which changes:"),
        }];
        let roots = old.map_or(&new.roots, |old| &old.roots);
        for root in &new.roots {
            let added = if roots.contains(root) { "" } else { ", new" };
            lines.push(format!("  root {root}{added}"));
        }
        let replaced = old.and_then(|old| old.marker.as_ref());
        if let Some(marker) = &new.marker {
            lines.push(match replaced {
                Some(replaced) if replaced != marker => {
                    format!("  marker {marker}, replaces {replaced}")
                }
                Some(_) if args.marker.is_none() => format!("  marker {marker}, kept from before"),
                None if old.is_some() => format!("  marker {marker}, new"),
                _ => format!("  marker {marker}"),
            });
        }

        if let Some(before) = before
            && before != title(member, memory)
        {
            lines.push(format!(
                "Until now this project was {before}; it no longer gets those notes."
            ));
        }
        if old.is_some_and(|old| old != new) {
            lines.push(format!(
                "Checkouts without what is new here no longer get the notes of {member}."
            ));
            if let Some(replaced) = replaced
                && !self.repo.history_has(self.head()?, replaced)?
            {
                lines.push(format!(
                    "The earlier marker is not in this history. If only this branch lacks it, such \
                     as a mirror of the origin, join from another one: a marker from here can be a \
                     commit of the origin, which would then pass for {member}. If it never came to \
                     the main branch, or a rebase has replaced it, a new one is right."
                ));
            }
            lines.push(format!(
                "If {member} is another project, such as the origin or a fork of this one, choose \
                 another name."
            ));
        }
        if new.marker.is_none() {
            lines.push(format!(
                "Every clone and fork with these roots gets the notes of {member}. If this is a \
                 private fork, that includes its origin: join under a name of its own, with \
                 --marker and {GOOD_MARKER}."
            ));
        } else {
            lines.push(format!(
                "Every clone and fork with the marker in its history gets the notes of {member}."
            ));
            lines.push(format!(
                "If this project is a fork, the marker must be {GOOD_MARKER}. If the origin has \
                 it too, it passes for {member}. Branches without it do not get these notes and \
                 can count as the origin. A branch that only mirrors the origin has no such \
                 commit: join from another one, or make one on the main branch if it has none \
                 yet. After a rebase on the origin, join again under the same name with a new \
                 marker."
            ));
        }
        Ok(lines)
    }
}

fn title(member: &str, memory: &str) -> String {
    format!("member {member} of memory {memory}")
}

/// Which project a command took this one for. A member that the user does not
/// expect shows that it is the wrong one.
fn place(at: &Membership) -> String {
    title(at.member(), &at.memory().name)
}

/// A record that has passed all checks and the secret scan.
struct NewRecord<'a> {
    at: Membership<'a>,
    record: Record,
    /// Only a written one has an address: the salt is new each time.
    address: Option<Address>,
}

impl<'a> NewRecord<'a> {
    /// Make a record for the project, and commit it with `apply`. `content`
    /// checks the state of the memory and says what to write.
    fn make(
        env: &Env,
        project: &Project,
        store: &'a Store,
        apply: bool,
        content: impl Fn(&Membership) -> Result<Content>,
    ) -> Result<Self> {
        let at = project.member(store)?;
        let record = Record::new(at.member(), content(&at)?)?;
        let bytes = record.to_bytes()?;
        let typed = match &record.content {
            Content::Entry(entry) => ("text", entry.text.as_str()),
            Content::Retraction { reason, .. } => ("reason", reason.as_str()),
            // This version reads redactions, but none of its commands makes one.
            Content::Redaction { .. } => return not_implemented(),
        };
        scan::check(env, project.repo.root(), &bytes, typed)?;
        let address = Address::of(&bytes);
        if apply {
            let what = match &record.content {
                Content::Retraction { retracts, .. } => format!("retract {}", retracts.short()),
                _ => format!("add {}", address.short()),
            };
            at.memory().sound()?.write(|_| {
                // All memories, because the project can have joined another one.
                let now = Store::load(env)?;
                let then = project.member(&now)?;
                if place(&then) != place(&at) || content(&then)? != record.content {
                    return Err(CHANGED.into());
                }
                Ok(Change {
                    files: [(address.path(), bytes)].into(),
                    message: format!("memory: {what}"),
                })
            })?;
        }
        Ok(Self {
            at,
            record,
            address: apply.then_some(address),
        })
    }

    /// The entries that this record replaces or withdraws, with their texts. Only
    /// current ones: the text of a redacted entry must not come out again.
    fn ends(&self) -> Vec<Listed<'a>> {
        let mut entries = self.at.current();
        entries.retain(|old| self.record.references().contains(&old.address));
        entries
    }

    /// The part that all records have in common.
    fn json(&self) -> serde_json::Value {
        json!({
            "applied": self.address.is_some(),
            "memory": self.at.memory().name,
            "member": self.at.member(),
            "address": self.address.map(|address| address.to_string()),
        })
    }
}

/// The entry that `add` asks for, unless a current one says the same already.
fn addition(at: &Membership, args: &Add) -> Result<Content> {
    let entries = at.all();
    let supersedes = args.supersedes.iter().map(|digits| find(&entries, digits));
    let supersedes = supersedes.collect::<Result<Vec<_>>>()?;
    let set = |paths: &[String]| paths.iter().cloned().collect::<BTreeSet<_>>();
    let same = at.current().into_iter().find(|old| {
        old.entry.text == args.text
            && set(&old.entry.paths) == set(&args.paths)
            // A replacement can change only the kind, or settle two equal ones.
            && !supersedes.contains(&old.address)
    });
    if let Some(same) = same {
        return Err(format!(
            "entry {} already says this about the same paths",
            same.address.short()
        ));
    }
    Ok(Content::Entry(Entry {
        kind: args.kind,
        text: args.text.clone(),
        paths: args.paths.clone(),
        session: args.session.clone(),
        task: args.task.clone(),
        supersedes,
    }))
}

/// The current entry whose address begins with these digits. They have to be
/// unique among all entries: digits that someone wrote down for an entry that
/// was replaced must not mean another one. The error for such an entry says what
/// ended it, and never repeats a text.
fn find(all: &[Listed], digits: &str) -> Result<Address> {
    let hex = |c| matches!(c, b'0'..=b'9' | b'a'..=b'f');
    if digits.len() < FEWEST_DIGITS || !digits.bytes().all(hex) {
        return Err(format!(
            "expected the address of an entry, or at least its first {FEWEST_DIGITS} digits, in \
             lowercase"
        ));
    }
    let mut found = all
        .iter()
        .filter(|one| one.address.to_string().starts_with(digits));
    let one = found
        .next()
        .ok_or("this project has no entry with this address")?;
    if found.next().is_some() {
        return Err(
            "several entries have an address that begins like this; give more digits".into(),
        );
    }
    if one.ended_by.is_empty() {
        return Ok(one.address);
    }
    let ends = one.ended_by.iter().map(|(address, record)| {
        let how = match record.content {
            Content::Entry(_) => "replaced",
            Content::Retraction { .. } => "retracted",
            Content::Redaction { .. } => "redacted",
        };
        format!("{how} by {}", address.short())
    });
    Err(format!(
        "entry {} is not current any more: {}",
        one.address.short(),
        ends.collect::<Vec<_>>().join(", ")
    ))
}

/// The lines for `~/.forge/plugins.toml`. They are shown as they are, because an
/// escape of [`printable`] would be wrong in TOML.
fn registry(env: &Env, memory: &str, member: &Member) -> Result<String> {
    let program = env.program.canonicalize();
    let program = program.as_ref().unwrap_or(&env.program).to_str();
    let program = program.filter(|path| printable(path) == *path).ok_or(
        "the path of this program has a character that cannot be shown as it is, so FORGE cannot \
         be told where the program is; move it",
    )?;
    let provider = json!({"command": [program, "context", memory], "repos": member.roots});
    toml::to_string(&json!({"context": {"notes": provider}}))
        .map_err(|e| format!("the lines for FORGE: {e}"))
}

/// Whether the project has this path, spelled exactly like this. Some file
/// systems also find `SRC` for `src`, but no note would.
fn exists(root: &Path, path: &str) -> bool {
    let mut folder = root.to_owned();
    path.split('/').all(|part| {
        let mut items = fs::read_dir(&folder).into_iter().flatten().flatten();
        folder.push(part);
        items.any(|item| item.file_name() == part)
    })
}

/// An entry in one line of text output.
fn line(entry: &Entry) -> String {
    let paths: Vec<_> = entry.paths.iter().map(|path| recorded(path)).collect();
    let about = if paths.is_empty() {
        "the whole project".to_owned()
    } else {
        paths.join(", ")
    };
    let kind = entry.kind.as_str();
    format!("  {kind} about {about}: {}", recorded(&entry.text))
}

fn titled(old: &Listed) -> String {
    format!("  {}{}", old.address.short(), line(old.entry))
}

fn outcome(json: serde_json::Value, mut lines: Vec<String>, applied: bool) -> Outcome {
    if !applied {
        lines.push(PREVIEW.into());
    }
    Outcome::new(json, lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Kind;

    #[test]
    fn a_short_address_has_to_be_unique_among_all_entries() {
        let entry = Entry {
            kind: Kind::Fact,
            text: "One.".into(),
            paths: vec![],
            session: None,
            task: None,
            supersedes: vec![],
        };
        let record = Record::new("app", Content::Entry(entry.clone())).unwrap();
        let address = |end: &str| Address::parse(&format!("{end:a<64}")).unwrap();
        let listed = |address, ended_by| Listed {
            address,
            record: &record,
            entry: &entry,
            ended_by,
            contested: false,
        };
        let (one, old) = (address("123456780"), address("123456781"));
        let by = (address("9"), &record);
        let all = [listed(one, vec![]), listed(old, vec![by])];
        // The other one is not current, but the user may mean it.
        let error = find(&all, "12345678").unwrap_err();
        assert!(error.contains("give more digits"), "{error}");
        assert_eq!(find(&all, "123456780"), Ok(one));
        assert_eq!(find(&all, &one.to_string()), Ok(one));
        let error = find(&all, "123456781").unwrap_err();
        assert!(error.contains("replaced by 9aaaaaaaaaaa"), "{error}");
        assert_eq!(find(&all[..1], "12345678"), Ok(one));
        assert!(find(&all[..1], "1234567").is_err());
        assert!(find(&all, &format!("{one}a")).is_err());
    }
}
