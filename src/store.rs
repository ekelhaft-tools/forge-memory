//! Load a memory, choose the member of a project and find current entries.
//!
//! Every command starts with [`Store::load`] and asks [`Store::membership`]
//! which member of which memory the project is. Entries are reached only from
//! there, so that no command shows those of a damaged memory or of another
//! member. In doubt the answer is an error: the project may be public, and the
//! memory is not.

use crate::entry::{Address, Content, Entry, FOLDER, MAX_BYTES, Record, identifier};
use crate::git::{File, Limits, Repo};
use crate::{Env, Result};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use toml::{Table, Value};

/// The most records a memory may have: entries, retractions and redactions. One
/// more makes the whole memory unusable, so a command that writes checks first.
pub const MAX_RECORDS: usize = 10_000;

/// Room for the members and the few other files next to the records.
const LIMITS: Limits = Limits {
    files: MAX_RECORDS + 2_000,
    bytes: MAX_BYTES as u64,
};
/// The file that makes a repository a memory.
const FORMAT: &str = "memory.toml";
const MEMBERS: &str = "members";
/// What a redacted record holds in place of its texts. A text needs a letter or
/// digit, so nobody can have written this one, and [`Record::to_bytes`] refuses
/// a record that has it.
const BLACKED_OUT: &str = "█████";

/// The files of a new memory, ready for its first commit.
pub fn new_memory() -> BTreeMap<String, Vec<u8>> {
    // Git must not change line endings: an address is the hash of exact bytes.
    [(FORMAT, "version = 1\n"), (".gitattributes", "* -text\n")]
        .map(|(path, content)| (path.to_owned(), content.as_bytes().to_vec()))
        .into()
}

/// What `members/NAME.toml` says: how to recognise a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The root commits of the project. All of them must be in its history.
    pub roots: BTreeSet<String>,
    /// A commit that a private fork has and its public origin does not.
    pub marker: Option<String>,
}

impl Member {
    /// The member's file inside the memory.
    pub fn path(name: &str) -> Result<String> {
        identifier(name).map(|()| format!("{MEMBERS}/{name}.toml"))
    }

    /// Read a member's file. Errors name the field and never repeat a value.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(format!("the member has more than {MAX_BYTES} bytes"));
        }
        let mut fields = table(bytes)?;
        let listed = match fields.remove("roots") {
            Some(Value::Array(listed)) if !listed.is_empty() => listed,
            Some(_) => return Err("`roots`: expected a list of root commits".into()),
            None => return Err("`roots` is missing".into()),
        };
        let mut roots = BTreeSet::new();
        for (index, value) in listed.iter().enumerate() {
            let place = format!("`roots`, number {}", index + 1);
            let root = commit_name(value).map_err(|rule| format!("{place}: {rule}"))?;
            if !roots.insert(root) {
                return Err(format!("{place}: the same value again"));
            }
        }
        let marker = fields
            .remove("marker")
            .map(|value| commit_name(&value).map_err(|rule| format!("`marker`: {rule}")))
            .transpose()?;
        // Whoever has the roots has such a marker too. A fork would believe
        // itself set apart while its origin gets the notes.
        if marker.as_ref().is_some_and(|marker| roots.contains(marker)) {
            return Err("`marker` is one of the roots, so it tells no fork from its origin".into());
        }
        if !fields.is_empty() {
            return Err("the member has a field that this release does not know".into());
        }
        Ok(Self { roots, marker })
    }

    /// The bytes of the member's file. A member that [`Member::parse`] would
    /// refuse is not written.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let roots = self.roots.iter().cloned().map(Value::String).collect();
        let mut fields = Table::from_iter([("roots".to_owned(), Value::Array(roots))]);
        if let Some(marker) = &self.marker {
            fields.insert("marker".into(), Value::String(marker.clone()));
        }
        let bytes = fields.to_string().into_bytes();
        Self::parse(&bytes)?;
        Ok(bytes)
    }

    /// Of several members that match, the highest is the candidate. It still has
    /// to list the roots of all the others, see [`Store::membership`].
    fn precision(&self) -> (bool, usize) {
        (self.marker.is_some(), self.roots.len())
    }
}

/// Something in a memory that this release cannot trust or understand.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Damage {
    /// The path inside the memory, or `None` for the memory as a whole. It can
    /// be any text, so text output escapes it.
    pub file: Option<String>,
    /// The rule that is broken. It repeats nothing from a file, but can name
    /// the memory's folder: it is for the user and not for FORGE.
    pub reason: String,
}

/// One folder below `~/.forge/memory`.
#[derive(Clone, Debug)]
pub struct Memory {
    pub name: String,
    /// The members whose files could be read, by name.
    pub members: BTreeMap<String, Member>,
    /// Everything that is wrong, in the order of the files. Without a readable
    /// `memory.toml` nothing says what the other files mean, and only that is
    /// listed.
    pub damage: Vec<Damage>,
    /// Those that could be read, by the address in their path.
    records: BTreeMap<Address, Record>,
    /// The damage leaves open whether `members` holds all of them.
    lacks_members: bool,
    repo: Option<Repo>,
}

impl Memory {
    fn open(name: String, dir: &Path) -> Self {
        let opened = identifier(&name)
            .map_err(|rule| format!("the name of the folder: {rule}"))
            // Not the checkout around it: the home directory can be one.
            .and_then(|()| Repo::at(dir))
            .and_then(|repo| Ok((repo.head()?, repo)));
        match opened {
            Ok((head, repo)) => Self::load(name, repo, head.as_deref()),
            Err(reason) => Self::unreadable(name, None, reason),
        }
    }

    fn load(name: String, repo: Repo, commit: Option<&str>) -> Self {
        let files = commit
            .ok_or_else(|| "the repository has no commit at HEAD".to_owned())
            .and_then(|commit| repo.files(commit, LIMITS));
        match files {
            Ok(files) => Self {
                repo: Some(repo),
                ..Self::read(name, files)
            },
            Err(reason) => Self::unreadable(name, None, reason),
        }
    }

    fn unreadable(name: String, file: Option<&str>, reason: String) -> Self {
        Self {
            name,
            members: BTreeMap::new(),
            damage: vec![Damage {
                file: file.map(str::to_owned),
                reason,
            }],
            records: BTreeMap::new(),
            lacks_members: true,
            repo: None,
        }
    }

    fn read(name: String, files: Vec<File>) -> Self {
        let format = files
            .iter()
            .find(|file| file.path == FORMAT)
            .ok_or_else(|| "the file is missing, so this is no memory".to_owned())
            .and_then(|file| file.content.as_deref().map_err(Clone::clone))
            .and_then(check_format);
        if let Err(reason) = format {
            return Self::unreadable(name, Some(FORMAT), reason);
        }
        let mut read = Reading::default();
        read.files(files);
        read.references();
        read.black_out();
        read.damage.sort();
        Self {
            name,
            members: read.members,
            damage: read.damage,
            records: read.records,
            lacks_members: read.lacks_members,
            repo: None,
        }
    }

    /// The memory's checkout, to write to. An error for a memory with any
    /// damage: a command that needs this memory passes the error on.
    pub fn sound(&self) -> Result<&Repo> {
        self.repo
            .as_ref()
            .filter(|_| self.damage.is_empty())
            .ok_or_else(|| {
                format!(
                    "memory {0} is damaged and not used; run `forge memory verify {0}`",
                    self.name
                )
            })
    }

    /// How many entries, retractions and redactions of all members could be
    /// read. See [`MAX_RECORDS`].
    pub fn count(&self) -> usize {
        self.records.len()
    }
}

/// What the files of a memory hold, and what is wrong with them.
#[derive(Default)]
struct Reading {
    members: BTreeMap<String, Member>,
    records: BTreeMap<Address, Record>,
    /// Members and records with a file, whether it could be read or not. What
    /// refers to an unreadable one is not reported again.
    named: BTreeSet<String>,
    present: BTreeSet<Address>,
    lacks_members: bool,
    damage: Vec<Damage>,
}

impl Reading {
    fn files(&mut self, files: Vec<File>) {
        let records = |file: &&File| Address::from_path(&file.path).is_ok();
        let too_many = files.iter().filter(records).count() > MAX_RECORDS;
        if too_many {
            let reason = format!("more than {MAX_RECORDS} records");
            self.report(FOLDER, reason);
        }
        for File { path, content } in files {
            if let Some(name) = member_name(&path) {
                match content.and_then(|bytes| Member::parse(&bytes)) {
                    Ok(member) => _ = self.members.insert(name.to_owned(), member),
                    Err(reason) => {
                        self.lacks_members = true;
                        self.report(&path, reason);
                    }
                }
                self.named.insert(name.to_owned());
            } else if let Ok(address) = Address::from_path(&path) {
                self.present.insert(address);
                if !too_many {
                    self.record(&path, address, content);
                }
            } else if path != FORMAT && !beside(&path) {
                // It can be a record of a later version, or a retraction in the
                // wrong place whose entry would come back.
                self.report(&path, "a memory has no such file");
                // Outside the folder of the records it can also be a member in the
                // wrong place, whose project would then pass for another one.
                self.lacks_members |= path.split('/').next() != Some(FOLDER);
            }
        }
    }

    fn record(&mut self, path: &str, address: Address, content: Result<Vec<u8>>) {
        let bytes = match content {
            Ok(bytes) => bytes,
            Err(reason) => return self.report(path, reason),
        };
        if Address::of(&bytes) != address {
            self.report(path, "the content does not have the hash in its path");
        }
        match Record::parse(&bytes) {
            Ok(record) => _ = self.records.insert(address, record),
            Err(reason) => self.report(path, reason),
        }
    }

    /// Check what no file can tell alone.
    fn references(&mut self) {
        let records = std::mem::take(&mut self.records);
        // Only a redaction by the same member explains a missing entry: the
        // entry belonged to whoever redacted it.
        let redacted: BTreeSet<(Address, &str)> = records
            .values()
            .filter_map(|record| match record.content {
                Content::Redaction { redacts, .. } => Some((redacts, record.member.as_str())),
                _ => None,
            })
            .collect();
        for (address, record) in &records {
            if !self.named.contains(&record.member) {
                self.lacks_members = true;
                self.report(&address.path(), "`member` has no file in `members`");
            }
            for (index, target) in record.references().iter().enumerate() {
                let (field, needs_entry) = match record.content {
                    Content::Entry(_) => (format!("`supersedes`, number {}", index + 1), true),
                    Content::Retraction { .. } => ("`retracts`".into(), true),
                    Content::Redaction { .. } => ("`redacts`".into(), false),
                };
                let rule = match records.get(target) {
                    Some(other) if other.member != record.member => "a record of another member",
                    // Withdrawing a retraction would not bring its entry back,
                    // whatever its author meant.
                    Some(other) if needs_entry && other.entry().is_none() => "no entry",
                    None if !self.present.contains(target)
                        && !redacted.contains(&(*target, &record.member)) =>
                    {
                        "a missing record, and no redaction explains it"
                    }
                    _ => continue,
                };
                self.report(&address.path(), format!("{field}: names {rule}"));
            }
        }
        // Right hashes rule a circle out, but one with wrong hashes would also
        // keep every entry in it from being current.
        let sorted: BTreeSet<_> = in_order(&records).into_iter().collect();
        for address in records.keys().filter(|address| !sorted.contains(address)) {
            self.report(&address.path(), "its references lead into a circle");
        }
        self.records = records;
    }

    /// Take the texts out of every record that its member has redacted and whose
    /// file is still there. No command can show them then, whatever it lists.
    /// The rest stays, so that nothing else changes about what is current.
    fn black_out(&mut self) {
        let redactions: Vec<_> = self
            .records
            .values()
            .filter_map(|record| match record.content {
                Content::Redaction { redacts, .. } => Some((redacts, record.member.clone())),
                _ => None,
            })
            .collect();
        for (address, member) in redactions {
            let record = self.records.get_mut(&address);
            let Some(record) = record.filter(|record| record.member == member) else {
                continue;
            };
            match &mut record.content {
                Content::Entry(entry) => {
                    entry.text = BLACKED_OUT.into();
                    entry.paths.clear();
                }
                Content::Retraction { reason, .. } | Content::Redaction { reason, .. } => {
                    *reason = BLACKED_OUT.into();
                }
            }
        }
    }

    fn report(&mut self, path: &str, reason: impl Into<String>) {
        self.damage.push(Damage {
            file: Some(path.to_owned()),
            reason: reason.into(),
        });
    }
}

/// All memories of the user, sorted by name.
#[derive(Clone, Debug, Default)]
pub struct Store {
    /// The damaged ones too, for `verify`. [`Store::membership`] is what
    /// decides which one a command uses.
    pub memories: Vec<Memory>,
}

impl Store {
    /// Read every memory from the commit at its `HEAD`. A folder that is no
    /// memory is one with damage. Plain files and hidden folders are left out.
    /// An error means that the folder with the memories cannot be read, such as
    /// a link to a disk that is not there. A missing one holds none.
    pub fn load(env: &Env) -> Result<Self> {
        let folder = env.memories();
        let failed = |e: std::io::Error| format!("{}: {e}", folder.display());
        let found = match fs::read_dir(&folder) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return match lost_link(&folder) {
                    None => Ok(Self::default()),
                    Some(link) => Err(format!("{} is a link that leads nowhere", link.display())),
                };
            }
            found => found.map_err(failed)?,
        };
        let mut memories = Vec::new();
        for item in found {
            let item = item.map_err(failed)?;
            let name = item.file_name().to_string_lossy().into_owned();
            // A link that leads nowhere is no file, but a memory out of reach.
            if !name.starts_with('.') && !item.path().is_file() {
                memories.push(Memory::open(name, &item.path()));
            }
        }
        memories.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { memories })
    }

    /// The memory with this name, damaged or not: call [`Memory::sound`] before
    /// you rely on it. The error does not repeat the name: FORGE would write it into
    /// its records if a provider were registered with a wrong command.
    pub fn memory(&self, name: &str) -> Result<&Memory> {
        self.memories
            .iter()
            .find(|memory| memory.name == name)
            .ok_or_else(|| "there is no memory with this name".into())
    }

    /// Which member of which memory the project is at `commit`: a full commit
    /// name from [`Repo::commit`], or what [`Repo::head`] returned.
    ///
    /// `None` means that no memory knows the project; that is no error. In a
    /// shallow clone it only means that nothing known is in sight, which is
    /// worth a word to the user ([`Repo::is_shallow`]).
    ///
    /// If several members match, one with a marker comes before one without, then
    /// the one with the most roots. It is the project only if no other is equal, it
    /// lists every root that the project shares with any member, matching or not,
    /// and the marker of every other matching member is in the history of its own.
    ///
    /// An error means that it is not certain, and the command must neither show
    /// nor write anything: no member wins by that rule, the history is cut off, a
    /// memory that might know the project cannot be read, the one that does is
    /// damaged, or there is no such commit. The text says what to do. It names
    /// memories and members and can name local paths, so it is not for FORGE.
    pub fn membership(
        &self,
        project: &Repo,
        commit: Option<&str>,
    ) -> Result<Option<Membership<'_>>> {
        // Without a commit there is no root that a member could list.
        let Some(commit) = commit else {
            return Ok(None);
        };
        let roots: BTreeSet<_> = project.roots(commit)?.into_iter().collect();
        // It could hold a member that is more precise than any other. A private
        // fork would then write its notes into the memory of its origin.
        if let Some(memory) = self.memories.iter().find(|memory| memory.lacks_members) {
            return Err(format!(
                "memory {0} may be the one for this project but cannot be read; \
                 run `forge memory verify {0}` and repair it; move it away only if it never was \
                 a memory",
                memory.name
            ));
        }
        let mut matches = Vec::new();
        let mut others = Vec::new();
        for memory in &self.memories {
            for (name, member) in &memory.members {
                // What a shallow clone shows is there, but roots and markers of a
                // more precise member can be out of sight.
                if project.is_shallow() && !member.roots.is_disjoint(&roots) {
                    return Err(format!(
                        "the history of {} is cut off, so it is not certain which member of a \
                         memory this project is; run `git fetch --unshallow REMOTE` there and \
                         name the remote that was fetched with `--depth`",
                        project.root().display()
                    ));
                }
                let one = Membership {
                    memory,
                    member: name,
                };
                let marked = |marker: &String| project.history_has(commit, marker);
                if member.roots.is_subset(&roots)
                    && member.marker.as_ref().map_or(Ok(true), marked)?
                {
                    matches.push((member, one));
                } else {
                    others.push((member, one));
                }
            }
        }
        let Some(&(best, winner)) = matches.iter().max_by_key(|(member, _)| member.precision())
        else {
            return Ok(None);
        };
        // Neither a marker nor the number of roots alone tells which project came
        // out of which: a merged library can have a marker, and the origin of a
        // fork can merge a library that the fork's member does not list yet. A
        // root that the best one lacks speaks for the member that lists it, even
        // if that one does not match here: on a branch from before its last merge
        // or its marker, a library would otherwise take the project's place.
        let lacks = |member: &Member| {
            let mut shared = member.roots.intersection(&roots);
            shared.any(|root| !best.roots.contains(root))
        };
        // A marker that the best one has never seen belongs to a project that went
        // its own way, such as a fork.
        let knows = |marker: &String| match &best.marker {
            Some(newest) => project.history_has(newest, marker),
            None => Ok(false),
        };
        let mut unclear = Vec::new();
        for (member, one) in matches {
            let below = member.precision() < best.precision()
                && !lacks(member)
                && member.marker.as_ref().map_or(Ok(true), knows)?;
            if !below {
                unclear.push((member, one));
            }
        }
        others.retain(|(member, _)| lacks(member));
        if unclear.len() == 1 && others.is_empty() {
            return winner.memory.sound().map(|_| Some(winner));
        }
        let titles = |list: &[(&Member, Membership)], between: &str| {
            let titles: Vec<_> = list.iter().map(|(_, one)| one.title()).collect();
            titles.join(between)
        };
        let tied = unclear
            .iter()
            .filter(|(member, _)| member.precision() == best.precision());
        let way_out = way_out(best, &winner.title(), tied.count() > 1, best.roots == roots);
        let elsewhere = if others.is_empty() {
            String::new()
        } else {
            // Joined from here, the member would lose what it has elsewhere.
            format!(
                "if it is {}, this commit lacks a root or the marker of that member, so do not \
                 join from here but use a commit that has both, such as the main branch after \
                 the last merge, or join again there with a new marker if a rebase has replaced \
                 the old one; if it is another project, ",
                titles(&others, " or ")
            )
        };
        unclear.extend(others);
        Err(format!(
            "it is not certain which member this project is: {}; {elsewhere}{way_out}",
            titles(&unclear, ", ")
        ))
    }
}

/// What sets a fork apart, for every text that asks for a marker. One from a
/// topic branch may never come to the others, which then count as the origin.
pub(crate) const GOOD_MARKER: &str = "a commit that all its branches have and the origin does \
                                      not, such as its first own commit on the main branch";

/// What to say about removing a member. Its project then counts as any other one
/// that matches it: a fork as its origin, but also an origin as a fork that has
/// joined without a marker, or whose marker it has merged. No text can tell when
/// that is safe, so only the guide says how, with a check afterwards.
const REMOVAL: &str = "remove a member only as \"Remove a member\" in forge-memory's \
                       docs/usage.md says";

/// What the user can do when no member wins. Joined again, a member lists all
/// roots of today. With a marker from after the last merge as well, it wins over
/// every member that lacks one of the two.
fn way_out(best: &Member, name: &str, tied: bool, has_all_roots: bool) -> String {
    let again = "join it from here under its own name, also if it has joined before, with";
    // An older commit, such as the first own one, would not have the markers of the
    // others in its history, and the error would stay.
    let latest = "`--marker` and a commit that only it has and all its branches need, which is \
                  its last merge of another project or a later one";
    // The marker of such a fork came with a merge, like its first own commit. The
    // check is for a fork of a fork: its join is refused as long as that fork has not
    // joined again. Left like this, this project would count as that fork, and no
    // error would say so.
    let forks = format!(
        "join every fork of this project among them again from its own checkout, with \
         `--marker` and a commit that all its branches have and this project lacks, until \
         `forge memory list` in each of them and here names its own member; if this project is \
         a fork of one of them, it can have no member of its own beside that one, nor join \
         under its name; {REMOVAL}"
    );
    match (best.marker.is_some(), has_all_roots) {
        (false, false) => format!("{again} `--marker` if it is a fork"),
        (true, false) => format!("{again} {latest}"),
        // Not from here: this can be the origin, and the fork gets its commits. Once
        // a fork has its marker, a fork of it that has none counts as it.
        (false, true) => format!(
            "join every one that is a fork again from its own checkout, a fork of a fork first, \
             with `--marker` and {GOOD_MARKER}; {REMOVAL}"
        ),
        (true, true) if tied => format!(
            "more than one has a marker and all roots of this project, so joining again from here \
             does not help; {forks}"
        ),
        (true, true) => {
            format!("if this project is {name}, join it again from here with {latest}; {forks}")
        }
    }
}

/// The member that a project is. Only [`Store::membership`] can make one, and
/// only for a sound memory, so whoever has it may use the entries.
#[derive(Clone, Copy, Debug)]
pub struct Membership<'a> {
    memory: &'a Memory,
    member: &'a str,
}

/// An entry and what became of it.
#[derive(Clone, Debug)]
pub struct Listed<'a> {
    pub address: Address,
    /// The whole record, with the date and the note for FORGE.
    pub record: &'a Record,
    pub entry: &'a Entry,
    /// The records that replace, withdraw or redact it, and thereby the reason
    /// why it is not current. A current entry has none.
    pub ended_by: Vec<(Address, &'a Record)>,
    /// The entry is current, and so is another one that goes back to the same
    /// replaced entry. That happens when two clones are merged. An entry that
    /// supersedes both settles it.
    pub contested: bool,
}

impl<'a> Membership<'a> {
    pub fn memory(&self) -> &'a Memory {
        self.memory
    }

    /// The member's name.
    pub fn member(&self) -> &'a str {
        self.member
    }

    fn title(&self) -> String {
        format!("{} in memory {}", self.member, self.memory.name)
    }

    /// The current entries of the member, the newest first. This is what notes
    /// are made of.
    pub fn current(&self) -> Vec<Listed<'a>> {
        let mut entries = self.all();
        entries.retain(|listed| listed.ended_by.is_empty());
        entries
    }

    /// All entries of the member in the same order, also those that something
    /// replaces, withdraws or redacts. Never deliver these without a look at
    /// `ended_by`. A redacted one has lost its text and its paths, so it seems to
    /// be about the whole project.
    pub fn all(&self) -> Vec<Listed<'a>> {
        let records = &self.memory.records;
        let mut ended_by: BTreeMap<Address, Vec<(Address, &'a Record)>> = BTreeMap::new();
        for (address, record) in records {
            for target in record.references() {
                ended_by
                    .entry(*target)
                    .or_default()
                    .push((*address, record));
            }
        }
        let contested = contested(records, &ended_by);
        let mut entries: Vec<_> = records
            .iter()
            .filter(|(_, record)| record.member == self.member)
            .filter_map(|(address, record)| {
                let entry = record.entry()?;
                let ended_by = ended_by.remove(address).unwrap_or_default();
                Some(Listed {
                    address: *address,
                    record,
                    entry,
                    contested: ended_by.is_empty() && contested.contains(address),
                    ended_by,
                })
            })
            .collect();
        entries.sort_by_key(|listed| (Reverse(listed.record.date), listed.address));
        entries
    }
}

/// Those of `entries` that `length` finds: the longest match first, then the
/// newest, then by address. `length` is [`Entry::covers`] with the files of a
/// task or [`Entry::touches`] with paths that a person asks about.
///
/// Both always find the entries about the whole project, and without any paths
/// they find nothing else. Whoever wants all entries because nobody named a path
/// takes [`Membership::current`] or [`Membership::all`] as they are.
pub fn select<'a>(
    entries: &[Listed<'a>],
    length: impl Fn(&Entry) -> Option<usize>,
) -> Vec<Listed<'a>> {
    let mut found: Vec<_> = entries
        .iter()
        .filter_map(|listed| Some((length(listed.entry)?, listed)))
        .collect();
    found.sort_by_key(|(length, listed)| {
        (
            Reverse(*length),
            Reverse(listed.record.date),
            listed.address,
        )
    });
    found
        .into_iter()
        .map(|(_, listed)| listed.clone())
        .collect()
}

/// The current entries that share a replaced one with another current entry,
/// however many replacements ago. Each step looks at a record once, because a
/// memory can hold long and tangled chains.
fn contested(
    records: &BTreeMap<Address, Record>,
    ended_by: &BTreeMap<Address, Vec<(Address, &Record)>>,
) -> BTreeSet<Address> {
    let order = in_order(records);
    // The current entries that replace an address in the end. Two of them are
    // enough to know.
    let mut heads: BTreeMap<Address, BTreeSet<Address>> = BTreeMap::new();
    // From the last replacement back. Redacted entries without a record come
    // at the end, after everything that replaces them.
    let gone = ended_by
        .keys()
        .filter(|target| !records.contains_key(target));
    for address in order.iter().rev().chain(gone) {
        let mut found = BTreeSet::new();
        match ended_by.get(address) {
            None => _ = found.insert(*address),
            Some(ends) => {
                let replacements = ends.iter().filter(|(_, record)| record.entry().is_some());
                for head in replacements
                    .filter_map(|(next, _)| heads.get(next))
                    .flatten()
                {
                    found.insert(*head);
                    if found.len() > 1 {
                        break;
                    }
                }
            }
        }
        heads.insert(*address, found);
    }
    let mut contested = BTreeSet::new();
    for address in &order {
        let Some(entry) = records.get(address).and_then(Record::entry) else {
            continue;
        };
        if entry.supersedes.iter().any(|old| {
            contested.contains(old) || heads.get(old).is_some_and(|heads| heads.len() > 1)
        }) {
            contested.insert(*address);
        }
    }
    contested
}

/// The records, each after those that it refers to. Without the ones whose
/// references lead into a circle.
fn in_order(records: &BTreeMap<Address, Record>) -> Vec<Address> {
    let mut order = Vec::new();
    let mut waiting: BTreeMap<Address, usize> = BTreeMap::new();
    let mut referrers: BTreeMap<Address, Vec<Address>> = BTreeMap::new();
    for (address, record) in records {
        let targets = record.references().iter();
        let targets: Vec<_> = targets.filter(|old| records.contains_key(old)).collect();
        for target in &targets {
            referrers.entry(**target).or_default().push(*address);
        }
        if targets.is_empty() {
            order.push(*address);
        } else {
            waiting.insert(*address, targets.len());
        }
    }
    let mut next = 0;
    while let Some(done) = order.get(next) {
        for referrer in referrers.remove(done).unwrap_or_default() {
            if let Some(left) = waiting.get_mut(&referrer) {
                *left -= 1;
                if *left == 0 {
                    order.push(referrer);
                }
            }
        }
        next += 1;
    }
    order
}

/// The link because of which a missing `path` is missing. It can be the path or a
/// folder above it.
fn lost_link(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|part| fs::symlink_metadata(part).is_ok())
        // Follows links, so it fails for one without a target.
        .filter(|part| fs::metadata(part).is_err())
}

/// The member whose file this path is.
fn member_name(path: &str) -> Option<&str> {
    path.strip_prefix(MEMBERS)?
        .strip_prefix('/')?
        .strip_suffix(".toml")
        .filter(|name| identifier(name).is_ok())
}

/// Files at the top that people and Git need. Nobody reads their content here.
fn beside(path: &str) -> bool {
    matches!(path, ".gitattributes" | ".gitignore")
        || (path.starts_with("README") || path.starts_with("LICENSE")) && !path.contains('/')
}

/// Check the content of `memory.toml`.
fn check_format(bytes: &[u8]) -> Result<()> {
    let mut fields = table(bytes)?;
    match fields.remove("version") {
        Some(Value::Integer(1)) if fields.is_empty() => Ok(()),
        Some(Value::Integer(1)) => Err("a field that this release does not know".into()),
        Some(_) => Err("`version` is not 1, the only one this release reads".into()),
        None => Err("`version` is missing".into()),
    }
}

/// The errors of the TOML parser quote the file, so they stay out.
fn table(bytes: &[u8]) -> Result<Table> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|raw| toml::from_str(raw).ok())
        .ok_or_else(|| "the file is not valid TOML".into())
}

/// A commit in the form that Git prints. Any other would never match.
fn commit_name(value: &Value) -> Result<String> {
    value
        .as_str()
        .filter(|name| matches!(name.len(), 40 | 64))
        .filter(|name| name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
        .map(str::to_owned)
        .ok_or_else(|| "expected a full commit name in lowercase".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Date, Kind};
    use crate::git::fixture::{commit, run};
    use tempfile::TempDir;

    const ONE: &str = "1111111111111111111111111111111111111111";
    const TWO: &str = "2222222222222222222222222222222222222222";

    fn member(roots: &[&str], marker: Option<&str>) -> Member {
        Member {
            roots: roots.iter().map(|root| root.to_string()).collect(),
            marker: marker.map(str::to_owned),
        }
    }

    fn entry(text: &str, paths: &[&str], supersedes: &[Address]) -> Content {
        Content::Entry(Entry {
            kind: Kind::Fact,
            text: text.into(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
            session: None,
            task: None,
            supersedes: supersedes.to_vec(),
        })
    }

    fn retraction(retracts: Address) -> Content {
        let reason = "Wrong.".into();
        Content::Retraction { retracts, reason }
    }

    fn redaction(redacts: Address) -> Content {
        let reason = "Leaked.".into();
        Content::Redaction { redacts, reason }
    }

    fn bytes(member: &str, day: u8, content: Content) -> Vec<u8> {
        let mut record = Record::new(member, content).unwrap();
        record.date = Date::parse(&format!("2026-01-{day:02}T09:00:00Z")).unwrap();
        record.to_bytes().unwrap()
    }

    /// The files of a memory with the members `app` and `lib`.
    struct Files(BTreeMap<String, Vec<u8>>);

    impl Files {
        fn new() -> Self {
            let mut files = Self(new_memory());
            for (name, root) in [("app", ONE), ("lib", TWO)] {
                let content = member(&[root], None).to_bytes().unwrap();
                files.put(&Member::path(name).unwrap(), content);
            }
            files
        }

        fn put(&mut self, path: &str, content: impl Into<Vec<u8>>) {
            self.0.insert(path.into(), content.into());
        }

        fn add_for(&mut self, member: &str, day: u8, content: Content) -> Address {
            let bytes = bytes(member, day, content);
            let address = Address::of(&bytes);
            self.put(&address.path(), bytes);
            address
        }

        /// A record of `app`.
        fn add(&mut self, day: u8, content: Content) -> Address {
            self.add_for("app", day, content)
        }

        fn remove(&mut self, address: Address) {
            self.0.remove(&address.path()).unwrap();
        }

        fn read(&self) -> Memory {
            let files = self.0.iter().map(|(path, content)| File {
                path: path.clone(),
                content: Ok(content.clone()),
            });
            Memory::read("notes".into(), files.collect())
        }

        /// Path and reason of each damage.
        fn damage(&self) -> Vec<(String, String)> {
            let damage = self.read().damage.into_iter();
            damage.map(|d| (d.file.unwrap(), d.reason)).collect()
        }

        /// The only damage, which has to be at `path`.
        fn reason(&self, path: &str) -> String {
            let mut damage = self.damage();
            assert_eq!(damage.len(), 1, "{damage:?}");
            let (file, reason) = damage.remove(0);
            assert_eq!(file, path);
            reason
        }

        /// The texts of the current entries of `app`; `!` marks contested ones.
        fn current(&self) -> Vec<String> {
            let memory = self.read();
            assert_eq!(memory.damage, []);
            let mut texts: Vec<_> = app(&memory)
                .current()
                .iter()
                .map(|one| format!("{}{}", one.entry.text, ["", "!"][one.contested as usize]))
                .collect();
            texts.sort();
            texts
        }
    }

    fn app(memory: &Memory) -> Membership<'_> {
        Membership {
            memory,
            member: "app",
        }
    }

    // The files of a memory

    #[test]
    fn a_new_memory_is_sound() {
        let memory = Files(new_memory()).read();
        assert_eq!(memory.damage, []);
        assert!(memory.members.is_empty());
        assert_eq!(new_memory()[".gitattributes"], b"* -text\n");
    }

    #[test]
    fn a_member_reads_back_as_it_was_written() {
        for one in [
            member(&[ONE], None),
            member(&[TWO, ONE], Some(&"a".repeat(40))),
            member(&[&"b".repeat(64)], None),
        ] {
            assert_eq!(Member::parse(&one.to_bytes().unwrap()), Ok(one));
        }
        let written = member(&[TWO, ONE], None).to_bytes().unwrap();
        let expected = format!("roots = [\"{ONE}\", \"{TWO}\"]\n");
        assert_eq!(String::from_utf8(written).unwrap(), expected);
        assert_eq!(Member::path("app").unwrap(), "members/app.toml");
        assert!(Member::path("../app").is_err());
    }

    #[test]
    fn a_member_needs_roots_in_their_only_form() {
        let upper = "A".repeat(40);
        for (file, reason) in [
            ("".to_owned(), "`roots` is missing"),
            ("roots = []".into(), "`roots`: expected a list"),
            (format!("roots = \"{ONE}\""), "`roots`: expected a list"),
            (
                format!("roots = [\"{ONE}\", 7]"),
                "`roots`, number 2: expected",
            ),
            (
                format!("roots = [\"{}\"]", &ONE[1..]),
                "`roots`, number 1: expected",
            ),
            (
                format!("roots = [\"{upper}\"]"),
                "`roots`, number 1: expected",
            ),
            (
                format!("roots = [\"{ONE}\", \"{ONE}\"]"),
                "`roots`, number 2: the same",
            ),
            (
                format!("roots = [\"{ONE}\"]\nmarker = \"main\""),
                "`marker`: expected",
            ),
            (
                format!("roots = [\"{ONE}\"]\nversion = 1"),
                "the member has a field",
            ),
            ("roots".into(), "the file is not valid TOML"),
        ] {
            let error = Member::parse(file.as_bytes()).unwrap_err();
            assert!(error.starts_with(reason), "{file}: {error}");
        }
        assert!(member(&[], None).to_bytes().is_err());
        let many: Vec<_> = (0..100).map(|n| format!("{n:040}")).collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        let error = member(&many, None).to_bytes().unwrap_err();
        assert!(error.contains("4096 bytes"), "{error}");
    }

    #[test]
    fn a_root_cannot_be_the_marker_because_the_origin_has_it_too() {
        let error = member(&[ONE, TWO], Some(TWO)).to_bytes().unwrap_err();
        assert!(error.contains("one of the roots"), "{error}");
    }

    #[test]
    fn without_a_readable_format_nothing_else_is_judged() {
        for (content, reason) in [
            (None, "the file is missing"),
            (Some("version = 2\nnew = 1"), "`version` is not 1"),
            (Some("version = \"1\""), "`version` is not 1"),
            (Some("name = \"x\""), "`version` is missing"),
            (Some("version = 1\nname = \"x\""), "a field that"),
            (Some("version"), "the file is not valid TOML"),
        ] {
            let mut files = Files::new();
            files.put("src/main.rs", "fn main() {}");
            files.0.remove(FORMAT);
            if let Some(content) = content {
                files.put(FORMAT, content);
            }
            assert!(files.reason(FORMAT).starts_with(reason), "{content:?}");
            assert!(files.read().lacks_members);
        }
    }

    #[test]
    fn only_the_files_of_the_format_and_a_few_beside_them_are_accepted() {
        let mut files = Files::new();
        for path in ["README", "README.md", "LICENSE-MIT", ".gitignore"] {
            files.put(path, "x".repeat(MAX_BYTES + 1));
        }
        let address = files.add(1, entry("One.", &[], &[]));
        assert_eq!(files.damage(), []);
        let digits = address.to_string();
        for path in [
            "notes.md",
            "docs/README.md",
            "README/x",
            "LICENSES/MIT",
            "docs/.gitignore",
            ".gitmodules",
            "members",
            "members/README.md",
            "members/a b.toml",
            "members/app/x.toml",
            "Members/app.toml",
            "entries/new.toml",
            "entry/ab/x.toml",
            "links/x.toml",
            &format!("entries/{digits}.toml"),
        ] {
            let mut files = Files(files.0.clone());
            files.put(path, "");
            assert_eq!(files.reason(path), "a memory has no such file");
        }
    }

    #[test]
    fn a_file_without_content_is_damage_except_beside_the_format() {
        let address = Address::of(b"").path();
        let file = |path: &str, content| File {
            path: path.into(),
            content,
        };
        let link = || Err("a symbolic link instead of a file".to_owned());
        let memory = Memory::read(
            "notes".into(),
            vec![
                file("README.md", Err("9000 bytes are too many".into())),
                file(&address, link()),
                file("members/app.toml", link()),
                file(FORMAT, Ok(b"version = 1".to_vec())),
            ],
        );
        let damaged: Vec<_> = memory.damage.iter().map(|d| d.file.as_deref()).collect();
        assert_eq!(damaged, [Some(address.as_str()), Some("members/app.toml")]);
        let format = Memory::read("notes".into(), vec![file(FORMAT, link())]);
        assert_eq!(format.damage[0].reason, "a symbolic link instead of a file");
    }

    // Damage in the records

    #[test]
    fn all_damage_is_listed_with_its_file() {
        let mut files = Files::new();
        let good = files.add(1, entry("One.", &[], &[]));
        let changed = files.add(1, entry("Two.", &[], &[]));
        files.0.get_mut(&changed.path()).unwrap().push(b'\n');
        let broken = Address::of(b"broken");
        files.put(&broken.path(), "broken");
        let both = Address::of(b"both");
        files.put(&both.path(), "neither");
        files.put("members/lib.toml", "roots = []");
        files.put("notes.md", "");
        let hash = "the content does not have the hash in its path";
        let toml = "the record is not valid TOML";
        let mut expected = vec![
            (changed.path(), hash.to_owned()),
            (broken.path(), format!("{toml} in line 1")),
            (both.path(), hash.to_owned()),
            (both.path(), format!("{toml} in line 1")),
        ];
        expected.sort();
        let damage = files.damage();
        assert_eq!(damage[..4], expected);
        assert_eq!(damage[4].0, "members/lib.toml");
        assert_eq!(damage[5].0, "notes.md");
        assert_eq!(damage.len(), 6);
        // Found last, but listed with the other records.
        files.add_for("other", 1, entry("Three.", &[], &[]));
        assert_eq!(files.damage().pop().unwrap().0, "notes.md");
        assert!(damage.iter().all(|(path, _)| *path != good.path()));
        assert!(files.read().sound().is_err());
    }

    #[test]
    fn an_entry_of_an_unknown_member_is_damage() {
        let mut files = Files::new();
        let address = files.add_for("other", 1, entry("One.", &[], &[]));
        assert!(files.reason(&address.path()).starts_with("`member` has no"));
        // Its entries are not to blame for a member that cannot be read.
        files.put("members/other.toml", "");
        assert_eq!(files.reason("members/other.toml"), "`roots` is missing");
    }

    #[test]
    fn a_reference_to_another_members_record_is_damage() {
        let mut files = Files::new();
        let foreign = files.add_for("lib", 1, entry("One.", &[], &[]));
        for content in [
            entry("Two.", &[], &[foreign]),
            retraction(foreign),
            redaction(foreign),
        ] {
            let mut files = Files(files.0.clone());
            let address = files.add(2, content);
            let reason = files.reason(&address.path());
            assert!(reason.ends_with("a record of another member"), "{reason}");
        }
    }

    #[test]
    fn a_missing_record_is_damage_unless_its_member_redacts_it() {
        for refer in [
            (|gone| entry("Two.", &[], &[gone])) as fn(Address) -> Content,
            retraction,
        ] {
            let mut files = Files::new();
            let gone = files.add(1, entry("One.", &[], &[]));
            let address = files.add(2, refer(gone));
            assert_eq!(files.damage(), []);
            files.remove(gone);
            let reason = files.reason(&address.path());
            assert!(reason.contains("names a missing record"), "{reason}");
            // Then the entry was one of `lib`.
            let mut foreign = Files(files.0.clone());
            foreign.add_for("lib", 3, redaction(gone));
            assert_eq!(foreign.reason(&address.path()), reason);
            files.add(3, redaction(gone));
            assert_eq!(files.damage(), []);
        }
    }

    #[test]
    fn only_an_entry_can_be_replaced_or_withdrawn() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        let two = files.add(1, entry("Two.", &[], &[]));
        let withdrawn = files.add(2, retraction(one));
        for (content, field) in [
            (retraction(withdrawn), "`retracts`"),
            (
                entry("Three.", &[], &[two, withdrawn]),
                "`supersedes`, number 2",
            ),
        ] {
            let mut files = Files(files.0.clone());
            let address = files.add(3, content);
            let reason = files.reason(&address.path());
            assert_eq!(reason, format!("{field}: names no entry"));
        }
        // A reason can leak something as well.
        files.add(3, redaction(withdrawn));
        assert_eq!(files.damage(), []);
    }

    #[test]
    fn a_reference_to_an_unreadable_record_is_not_reported_again() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        files.add(2, retraction(one));
        files.put(&one.path(), "broken");
        assert!(files.damage().iter().all(|(path, _)| *path == one.path()));
    }

    #[test]
    fn a_circle_of_references_is_damage() {
        let mut files = Files::new();
        let [a, b, c] = [b"a", b"b", b"c"].map(|name| Address::of(name));
        for (at, target) in [(a, b), (b, a), (c, a)] {
            files.put(&at.path(), bytes("app", 1, entry("One.", &[], &[target])));
        }
        let good = files.add(1, entry("Two.", &[], &[]));
        files.add(2, entry("Three.", &[], &[good]));
        let damage = files.damage();
        // Without the right hashes there would be no circle.
        assert_eq!(damage.len(), 6, "{damage:?}");
        for address in [a, b, c] {
            let circle = (address.path(), "its references lead into a circle".into());
            assert!(damage.contains(&circle), "{damage:?}");
        }
    }

    #[test]
    fn a_memory_has_at_most_ten_thousand_records() {
        let mut files = Files::new();
        for n in 0..MAX_RECORDS {
            files.put(&Address::of(&n.to_le_bytes()).path(), "");
        }
        assert!(files.damage().iter().all(|(path, _)| path != FOLDER));
        files.put(&Address::of(b"one more").path(), "");
        assert_eq!(files.reason(FOLDER), "more than 10000 records");
        assert!(!files.read().lacks_members);
    }

    #[test]
    fn damage_never_repeats_what_a_file_says() {
        let secret = "correct-horse-battery";
        let mut files = Files::new();
        let good = bytes("app", 1, entry(secret, &[secret], &[]));
        let good = String::from_utf8(good).unwrap();
        for (n, content) in [
            format!("{good}{secret} = 1"),
            format!("{good}{secret}"),
            good.replace("\"app\"", &format!("\"{secret}\"")),
            good.replace("\"fact\"", &format!("\"{secret}\"")),
            good.replace("2026", secret),
        ]
        .iter()
        .enumerate()
        {
            files.put(&Address::of(&[n as u8]).path(), content.as_str());
        }
        for (n, content) in [
            format!("roots = [\"{secret}\"]"),
            format!("roots = [\"{ONE}\"]\nmarker = \"{secret}\""),
            format!("roots = [\"{ONE}\"]\n{secret} = 1"),
            format!("roots = {secret}"),
        ]
        .iter()
        .enumerate()
        {
            files.put(&format!("members/m{n}.toml"), content.as_str());
        }
        let damage = files.damage();
        // Five wrong hashes, and one more reason for each file.
        assert_eq!(damage.len(), 14, "{damage:?}");
        for (file, reason) in damage {
            assert!(!reason.contains(secret), "{file}: {reason}");
        }
        files.put(FORMAT, format!("{secret} = \"{secret}\""));
        assert!(!files.reason(FORMAT).contains(secret));
    }

    // Current entries

    #[test]
    fn a_replaced_withdrawn_or_redacted_entry_is_not_current() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        assert_eq!(files.current(), ["One."]);
        let two = files.add(2, entry("Two.", &[], &[one]));
        assert_eq!(files.current(), ["Two."]);
        let three = files.add(3, entry("Three.", &[], &[two]));
        assert_eq!(files.current(), ["Three."]);
        // What it replaced does not come back.
        files.add(4, retraction(three));
        assert_eq!(files.current(), [""; 0]);
        let four = files.add(5, entry("Four.", &[], &[]));
        let five = files.add(5, entry("Five.", &[], &[]));
        files.add(6, entry("Six.", &[], &[four, five]));
        assert_eq!(files.current(), ["Six."]);
        let seven = files.add(7, entry("Seven.", &[], &[]));
        files.add(8, redaction(seven));
        assert_eq!(files.current(), ["Six."]);
    }

    #[test]
    fn a_redacted_record_loses_its_texts_and_nothing_else() {
        let mut files = Files::new();
        let mut leak = entry("Secret.", &["src/secret"], &[]);
        if let Content::Entry(leak) = &mut leak {
            (leak.session, leak.task) = (Some("spring".into()), Some("T1".into()));
        }
        let one = files.add(1, leak);
        files.add(2, entry("Two.", &["src"], &[one]));
        files.add(3, entry("Three.", &[], &[one]));
        let withdrawn = files.add(4, entry("Four.", &[], &[]));
        let retraction = files.add(5, retraction(withdrawn));
        let before = files.read();
        let first = files.add(6, redaction(one));
        let ends = [
            (one, first),
            (retraction, files.add(6, redaction(retraction))),
        ];
        // A redaction can be wrong in the same way.
        files.add(7, redaction(first));
        let after = files.read();
        assert_eq!((&before.damage, &after.damage), (&vec![], &vec![]));

        for address in [one, retraction, first] {
            let record = &after.records[&address];
            assert!(record.to_bytes().is_err(), "{record:?}");
        }
        let shown = format!("{:?}", after.records);
        for text in ["Secret.", "src/secret", "Wrong."] {
            assert!(!shown.contains(text), "{shown}");
        }
        assert_eq!(shown.matches(BLACKED_OUT).count(), 3, "{shown}");
        assert_eq!(files.current(), ["Three.!", "Two.!"]);

        let (old, new) = (app(&before).all(), app(&after).all());
        assert_eq!(old.len(), new.len());
        for (old, new) in old.iter().zip(&new) {
            let mut entry = old.entry.clone();
            if old.address == one {
                (entry.text, entry.paths) = (BLACKED_OUT.into(), vec![]);
            }
            assert_eq!((old.address, &entry), (new.address, new.entry));
            assert_eq!(old.record.date, new.record.date);
            assert_eq!(old.contested, new.contested);
            let by = |one: &Listed| one.ended_by.iter().map(|by| by.0).collect::<BTreeSet<_>>();
            let mut expected = by(old);
            expected.extend(
                ends.iter()
                    .filter(|(of, _)| *of == old.address)
                    .map(|end| end.1),
            );
            assert_eq!(expected, by(new));
        }
    }

    #[test]
    fn all_entries_tell_what_ended_them() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        let two = files.add(2, entry("Two.", &[], &[one]));
        let gone = files.add(3, retraction(one));
        files.add_for("lib", 4, entry("Other.", &[], &[]));
        let memory = files.read();
        let all = app(&memory).all();
        let texts: Vec<_> = all.iter().map(|one| one.entry.text.as_str()).collect();
        assert_eq!(texts, ["Two.", "One."]);
        assert!(all[0].ended_by.is_empty());
        let mut expected = [two, gone];
        expected.sort();
        let ended_by: Vec<_> = all[1].ended_by.iter().map(|(by, _)| *by).collect();
        assert_eq!(ended_by, expected);
        for (by, record) in &all[1].ended_by {
            assert_eq!(record.entry().is_some(), *by == two);
        }
        assert_eq!(
            (all[1].address, all[1].record.entry()),
            (one, Some(all[1].entry))
        );
    }

    #[test]
    fn the_entries_of_another_member_stay_out() {
        let mut files = Files::new();
        files.add_for("lib", 1, entry("Private.", &[], &[]));
        assert_eq!(files.current(), [""; 0]);
        let memory = files.read();
        assert!(app(&memory).all().is_empty());
        assert_eq!(memory.count(), 1);
    }

    #[test]
    fn two_current_replacements_of_one_entry_are_contested() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        files.add(1, entry("Apart.", &[], &[]));
        let two = files.add(2, entry("Two.", &[], &[one]));
        let three = files.add(3, entry("Three.", &[], &[one]));
        assert_eq!(files.current(), ["Apart.", "Three.!", "Two.!"]);
        // Either way settles it: one goes, or a new entry replaces both.
        let mut withdrawn = Files(files.0.clone());
        withdrawn.add(4, retraction(two));
        assert_eq!(withdrawn.current(), ["Apart.", "Three."]);
        files.add(4, entry("Four.", &[], &[two, three]));
        assert_eq!(files.current(), ["Apart.", "Four."]);
    }

    #[test]
    fn replacements_are_contested_however_many_steps_ago_they_parted() {
        let mut files = Files::new();
        let one = files.add(1, entry("One.", &[], &[]));
        let two = files.add(2, entry("Two.", &[], &[one]));
        let three = files.add(3, entry("Three.", &[], &[two]));
        files.add(3, entry("Other.", &[], &[one]));
        assert_eq!(files.current(), ["Other.!", "Three.!"]);
        // The way there does not matter, only where it ends.
        let four = files.add(4, entry("Four.", &[], &[three]));
        let five = files.add(4, entry("Five.", &[], &[three]));
        assert_eq!(files.current(), ["Five.!", "Four.!", "Other.!"]);
        let memory = files.read();
        let all = app(&memory).all();
        assert_eq!(all.iter().filter(|e| e.contested).count(), 3);
        files.add(5, entry("Six.", &[], &[four, five]));
        assert_eq!(files.current(), ["Other.!", "Six.!"]);
    }

    #[test]
    fn replacements_of_a_redacted_entry_can_be_contested() {
        let mut files = Files::new();
        let gone = files.add(1, entry("One.", &[], &[]));
        files.add(2, entry("Two.", &[], &[gone]));
        files.add(3, redaction(gone));
        files.remove(gone);
        assert_eq!(files.current(), ["Two."]);
        files.add(3, entry("Three.", &[], &[gone]));
        assert_eq!(files.current(), ["Three.!", "Two.!"]);
    }

    #[test]
    fn a_long_and_tangled_history_is_read_in_a_moment() {
        // Each entry replaces the two before it, so the number of ways back
        // doubles with every other step.
        let mut files = Files::new();
        let mut last = vec![];
        for n in 0..500 {
            let address = files.add(1, entry(&format!("Entry {n}."), &[], &last));
            last.push(address);
            if last.len() > 2 {
                last.remove(0);
            }
        }
        assert_eq!(files.current(), ["Entry 499."]);
    }

    #[test]
    fn entries_come_newest_first_and_then_by_address() {
        let mut files = Files::new();
        let old = files.add(1, entry("Old.", &[], &[]));
        let mut same = [(); 4].map(|()| files.add(2, entry("Same.", &[], &[])));
        same.sort();
        let new = files.add(3, entry("New.", &[], &[]));
        let memory = files.read();
        let order: Vec<_> = app(&memory).current().iter().map(|e| e.address).collect();
        assert_eq!(order, [&[new], &same[..], &[old]].concat());
    }

    #[test]
    fn the_longest_match_comes_first_then_the_newest_then_the_address() {
        let mut files = Files::new();
        let project = files.add(9, entry("Project.", &[], &[]));
        let folder = files.add(8, entry("Folder.", &["src"], &[]));
        let mut same = [(); 4].map(|()| files.add(2, entry("Same.", &["src/parser"], &[])));
        same.sort();
        // An address before theirs, so that only the date puts it behind them.
        let old = loop {
            let old = files.add(1, entry("Old.", &["src/parser"], &[]));
            if old < same[0] {
                break old;
            }
            files.remove(old);
        };
        files.add(9, entry("Elsewhere.", &["docs"], &[]));
        let replaced = files.add(3, entry("Replaced.", &["src/parser/a.rs"], &[]));
        let below = files.add(1, entry("Below.", &["src/parser/a.rs"], &[replaced]));
        let memory = files.read();
        let current = app(&memory).current();
        let addresses = |found: Vec<Listed>| found.iter().map(|e| e.address).collect::<Vec<_>>();
        let found = select(&current, |entry| entry.covers(&["src/parser/a.rs"]));
        let expected = [&[below], &same[..], &[old, folder, project]].concat();
        assert_eq!(addresses(found), expected);
        // The order does not depend on the one that comes in.
        let mut turned = current.clone();
        turned.reverse();
        let found = select(&turned, |entry| entry.covers(&["src/parser/a.rs"]));
        assert_eq!(addresses(found), expected);
        let found = select(&current, |entry| entry.covers(&["src/lib.rs"]));
        assert_eq!(addresses(found), [folder, project]);
        let found = select(&current, |entry| entry.touches(&["src/parser"]));
        assert_eq!(found.len(), 8);
    }

    // Memories in a home directory

    /// A home directory with memories, and projects beside it.
    struct Home {
        tmp: TempDir,
        env: Env,
    }

    impl Home {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let env = Env {
                home: tmp.path().join("home"),
                dir: tmp.path().into(),
                forge: None,
                config: None,
                program: "forge-memory".into(),
            };
            fs::create_dir_all(env.memories()).unwrap();
            Self { tmp, env }
        }

        fn repo(dir: &Path) -> Repo {
            let repo = Repo::init(dir).unwrap();
            run(repo.root(), &["symbolic-ref", "HEAD", "refs/heads/main"]);
            repo
        }

        fn project(&self, name: &str) -> Repo {
            Self::repo(&self.tmp.path().join(name))
        }

        /// A copy of `from` as `git clone` makes it.
        fn clone(&self, from: &Repo, name: &str, options: &[&str]) -> Repo {
            let source = format!("file://{}", from.root().display());
            let args = [&["clone", "-q"], options, &[&source, name]].concat();
            run(self.tmp.path(), &args);
            Repo::open(&self.tmp.path().join(name)).unwrap()
        }

        /// Commit a memory with these members and one entry for each, whose
        /// text is `MEMORY/MEMBER`.
        fn memory(&self, name: &str, members: &[(&str, Member)]) -> Repo {
            let mut files = Files(new_memory());
            for (member, what) in members {
                files.put(&Member::path(member).unwrap(), what.to_bytes().unwrap());
                files.add_for(member, 1, entry(&format!("{name}/{member}"), &[], &[]));
            }
            let repo = Self::repo(&self.env.memories().join(name));
            save(&repo, &files.0);
            repo
        }

        fn load(&self) -> Store {
            Store::load(&self.env).unwrap()
        }

        /// The texts that `project` gets at `HEAD`, or the error.
        fn notes(&self, project: &Repo) -> Result<Vec<String>> {
            self.notes_at(project, project.head().unwrap().as_deref())
        }

        /// Do what `join` does: list the roots of `project` at `HEAD`.
        fn join(&self, memory: &str, name: &str, project: &Repo, marker: Option<&str>) {
            let roots = project.roots(&project.head().unwrap().unwrap()).unwrap();
            let roots: Vec<_> = roots.iter().map(String::as_str).collect();
            let content = member(&roots, marker).to_bytes().unwrap();
            let memory = self.env.memories().join(memory);
            commit(&memory, &Member::path(name).unwrap(), content);
        }

        /// Remove a member by hand, with its records.
        fn remove(&self, memory: &str, name: &str) {
            let store = self.load();
            let records = store.memory(memory).unwrap().records.iter();
            let paths: Vec<_> = records
                .filter(|(_, record)| record.member == name)
                .map(|(address, _)| address.path())
                .chain([Member::path(name).unwrap()])
                .collect();
            let paths: Vec<_> = paths.iter().map(String::as_str).collect();
            let memory = self.env.memories().join(memory);
            run(&memory, &[&["rm", "-q", "--"], &paths[..]].concat());
            run(&memory, &["commit", "-q", "-m", "fixture"]);
        }

        /// `MEMORY/MEMBER` for `project` at `HEAD`, or the error.
        fn who(&self, project: &Repo) -> Result<String> {
            let store = self.load();
            let head = project.head().unwrap();
            let found = store.membership(project, head.as_deref())?.unwrap();
            Ok(format!("{}/{}", found.memory().name, found.member()))
        }

        fn notes_at(&self, project: &Repo, commit: Option<&str>) -> Result<Vec<String>> {
            let store = self.load();
            let found = store.membership(project, commit)?;
            let current = found.map(|one| one.current()).unwrap_or_default();
            Ok(current.iter().map(|one| one.entry.text.clone()).collect())
        }
    }

    fn save(repo: &Repo, files: &BTreeMap<String, Vec<u8>>) {
        for (path, content) in files {
            let path = repo.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        run(repo.root(), &["add", "-A"]);
        run(repo.root(), &["commit", "-q", "-m", "fixture"]);
    }

    /// Merge `from` into the project, whatever histories they have.
    fn merge(into: &Repo, from: &Repo) -> String {
        let source = format!("file://{}", from.root().display());
        run(into.root(), &["fetch", "-q", &source, "HEAD"]);
        let options = ["merge", "-q", "--allow-unrelated-histories", "-m", "merge"];
        run(into.root(), &[&options[..], &["FETCH_HEAD"]].concat());
        into.head().unwrap().unwrap()
    }

    fn none() -> Result<Vec<String>> {
        Ok(vec![])
    }

    fn only(text: &str) -> Result<Vec<String>> {
        Ok(vec![text.into()])
    }

    #[test]
    fn a_home_without_memories_has_none() {
        let home = Home::new();
        assert!(home.load().memories.is_empty());
        fs::remove_dir_all(&home.env.home).unwrap();
        let store = home.load();
        assert!(store.memories.is_empty());
        let error = store.memory("notes").unwrap_err();
        assert_eq!(error, "there is no memory with this name");
        let project = home.project("app");
        commit(project.root(), "a", "1");
        assert_eq!(home.notes(&project), none());
    }

    #[cfg(unix)]
    #[test]
    fn memories_behind_a_link_that_leads_nowhere_are_not_none() {
        let link = |from: &Path, to: &Path| std::os::unix::fs::symlink(to, from).unwrap();
        for part in [".forge/memory", ".forge"] {
            let home = Home::new();
            home.memory("notes", &[]);
            let (here, disk) = (home.env.home.join(part), home.tmp.path().join("disk"));
            fs::rename(&here, &disk).unwrap();
            link(&here, &disk);
            assert_eq!(home.load().memories.len(), 1);
            fs::remove_dir_all(&disk).unwrap();
            let error = Store::load(&home.env).unwrap_err();
            assert!(error.contains(part) && error.contains("leads nowhere"));
        }
        // This link is fine, there is only no memory behind it yet.
        let home = Home::new();
        let (here, disk) = (home.env.home.join(".forge"), home.tmp.path().join("disk"));
        fs::remove_dir_all(&here).unwrap();
        fs::create_dir(&disk).unwrap();
        link(&here, &disk);
        assert!(home.load().memories.is_empty());
    }

    #[test]
    fn each_folder_is_a_memory_of_its_own_with_its_own_damage() {
        let home = Home::new();
        // A home directory that is kept in Git is no memory either.
        let around = Home::repo(&home.tmp.path().join("home/.forge/memory/x"));
        let git = around.root().join(".git");
        fs::rename(git, home.env.home.join(".git")).unwrap();
        fs::remove_dir(home.env.memories().join("x")).unwrap();
        home.memory("good", &[("app", member(&[ONE], None))]);
        home.memory("also-good", &[]);
        let folder = home.env.memories();
        fs::create_dir(folder.join("plain")).unwrap();
        fs::create_dir(folder.join(".hidden")).unwrap();
        fs::write(folder.join("file"), "").unwrap();
        Home::repo(&folder.join("empty"));
        commit(Home::repo(&folder.join("code")).root(), "main.rs", "");
        fs::rename(
            home.memory("spaces", &[]).root(),
            folder.join("with spaces"),
        )
        .unwrap();
        let store = home.load();
        let found: Vec<_> = store
            .memories
            .iter()
            .map(|memory| {
                let damage = memory.damage.first();
                (memory.name.as_str(), damage.map(|d| d.reason.as_str()))
            })
            .collect();
        let names: Vec<_> = found.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            ["also-good", "code", "empty", "good", "plain", "with spaces"]
        );
        for (index, part) in [
            (1, "the file is missing, so this is no memory"),
            (2, "no commit at HEAD"),
            (4, "no Git repository of its own"),
            (5, "the name of the folder"),
        ] {
            assert!(found[index].1.unwrap().contains(part), "{found:?}");
        }
        for name in ["also-good", "good"] {
            assert!(store.memory(name).unwrap().sound().is_ok());
        }
        let error = store.memory("plain").unwrap().sound().unwrap_err();
        assert!(error.contains("forge memory verify plain"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_memory_can_be_a_link_but_not_one_that_leads_nowhere() {
        let home = Home::new();
        let repo = home.memory("real", &[]);
        let elsewhere = home.tmp.path().join("elsewhere");
        fs::rename(repo.root(), &elsewhere).unwrap();
        for (name, target) in [("link", "elsewhere"), ("lost", "nowhere")] {
            let target = home.tmp.path().join(target);
            std::os::unix::fs::symlink(target, home.env.memories().join(name)).unwrap();
        }
        let store = home.load();
        assert!(store.memory("link").unwrap().sound().is_ok());
        assert!(store.memory("lost").unwrap().sound().is_err());
    }

    #[test]
    fn a_memory_is_read_from_its_commit() {
        let home = Home::new();
        let repo = home.memory("notes", &[("app", member(&[ONE], None))]);
        let mut files = Files(BTreeMap::new());
        files.add(2, entry("New.", &[], &[]));
        let (path, content) = files.0.first_key_value().unwrap();
        fs::create_dir_all(repo.root().join(path).parent().unwrap()).unwrap();
        fs::write(repo.root().join(path), content).unwrap();
        fs::remove_file(repo.root().join("members/app.toml")).unwrap();
        let store = home.load();
        let memory = store.memory("notes").unwrap();
        assert!(memory.sound().is_ok());
        assert_eq!((memory.members.len(), memory.count()), (1, 1));
        assert!(store.memory("other").is_err());
    }

    // Which project is which

    #[test]
    fn a_project_is_the_same_member_in_every_clone_and_worktree() {
        let home = Home::new();
        let project = home.project("app");
        let root = commit(project.root(), "a", "1");
        commit(project.root(), "a", "2");
        home.memory(
            "notes",
            &[
                ("app", member(&[&root], None)),
                ("other", member(&[ONE], None)),
            ],
        );
        assert_eq!(home.notes(&project), only("notes/app"));
        let clone = home.clone(&project, "clone", &[]);
        assert_eq!(home.notes(&clone), only("notes/app"));
        run(project.root(), &["worktree", "add", "-q", "../tree"]);
        let tree = Repo::open(&home.tmp.path().join("tree")).unwrap();
        assert_eq!(home.notes(&tree), only("notes/app"));
        let foreign = home.project("foreign");
        commit(foreign.root(), "b", "1");
        assert_eq!(home.notes(&foreign), none());
    }

    #[test]
    fn a_project_without_a_commit_is_no_member() {
        let home = Home::new();
        home.memory("notes", &[("app", member(&[ONE], None))]);
        assert_eq!(home.notes(&home.project("new")), none());
    }

    #[test]
    fn a_revision_that_does_not_exist_is_an_error() {
        let home = Home::new();
        let project = home.project("app");
        let root = commit(project.root(), "a", "1");
        // With and without a memory: nobody should think that it was looked up.
        for _ in 0..2 {
            for name in [ONE, "HEAD", "main", &root[..12], ""] {
                assert!(home.notes_at(&project, Some(name)).is_err(), "{name}");
            }
            if home.load().memories.is_empty() {
                home.memory("notes", &[("app", member(&[&root], None))]);
            }
        }
    }

    #[test]
    fn an_application_with_a_merged_library_joins_again_to_be_told_apart() {
        let home = Home::new();
        let (library, app) = (home.project("library"), home.project("app"));
        let library_root = commit(library.root(), "lib", "1");
        let app_root = commit(app.root(), "app", "1");
        let before = member(&[&app_root], None);
        let after = member(&[&app_root, &library_root], None);
        home.memory("lib", &[("lib", member(&[&library_root], None))]);
        let notes = home.memory("notes", &[("app", before)]);
        let old = app.head().unwrap();
        merge(&app, &library);
        let error = home.notes(&app).unwrap_err();
        assert!(
            error.contains("lib in memory lib, app in memory notes"),
            "{error}"
        );
        let files = [("members/app.toml".to_owned(), after.to_bytes().unwrap())];
        save(&notes, &files.into());
        assert_eq!(home.notes(&app), only("notes/app"));
        assert_eq!(home.notes(&library), only("lib/lib"));
        // Before the merge the application has only one of the two roots.
        assert_eq!(home.notes_at(&app, old.as_deref()), none());
    }

    #[test]
    fn a_marker_keeps_the_notes_of_a_fork_from_its_origin() {
        let home = Home::new();
        let origin = home.project("origin");
        let root = commit(origin.root(), "a", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        commit(fork.root(), "private", "2");
        home.memory("private", &[("fork", member(&[&root], Some(&marker)))]);
        assert_eq!(home.notes(&fork), only("private/fork"));
        assert_eq!(home.notes_at(&fork, Some(&marker)), only("private/fork"));
        // The clone of the origin has never seen the marker.
        assert_eq!(home.notes(&origin), none());
        // This one has it, but not in the history of the branch.
        assert_eq!(home.notes_at(&fork, Some(&root)), none());
        run(fork.root(), &["switch", "-q", "-c", "public", &root]);
        commit(fork.root(), "b", "1");
        assert_eq!(home.notes(&fork), none());

        home.memory("public", &[("origin", member(&[&root], None))]);
        assert_eq!(home.notes(&origin), only("public/origin"));
        assert_eq!(home.notes(&fork), only("public/origin"));
        assert_eq!(home.notes_at(&fork, Some(&marker)), only("private/fork"));
    }

    #[test]
    fn the_most_precise_member_wins_if_it_lists_the_roots_of_all_others() {
        let home = Home::new();
        let (app, library) = (home.project("app"), home.project("library"));
        let one = commit(app.root(), "a", "1");
        let marker = commit(app.root(), "a", "2");
        let two = commit(library.root(), "b", "1");
        merge(&app, &library);
        let members = [
            ("one", member(&[&one], None)),
            ("both", member(&[&one, &two], None)),
            ("marked", member(&[&one], Some(&marker))),
            ("best", member(&[&one, &two], Some(&marker))),
        ];
        for (names, winner) in [
            (&["one"][..], Some("one")),
            (&["one", "both"], Some("both")),
            (&["one", "marked"], Some("marked")),
            // A marker comes first, but the other knows a root that it lacks.
            (&["both", "marked"], None),
            (&["one", "both", "marked"], None),
            (&["one", "both", "marked", "best"], Some("best")),
        ] {
            let members: Vec<_> = members.iter().filter(|m| names.contains(&m.0)).collect();
            let members: Vec<_> = members.into_iter().cloned().collect();
            let memory = home.memory("m", &members);
            match (home.who(&app), winner) {
                (Ok(found), Some(winner)) => assert_eq!(found, format!("m/{winner}")),
                (Err(error), None) => {
                    let both = "both in memory m, marked in memory m;";
                    assert!(error.contains(both), "{names:?}: {error}");
                }
                (found, _) => panic!("{names:?}: {found:?}"),
            }
            fs::remove_dir_all(memory.root()).unwrap();
        }
    }

    #[test]
    fn a_merged_library_with_a_marker_does_not_take_over_the_application() {
        let home = Home::new();
        let (library, app) = (home.project("library"), home.project("app"));
        commit(library.root(), "lib", "1");
        let library_marker = commit(library.root(), "lib", "2");
        let app_root = commit(app.root(), "app", "1");
        let early = commit(app.root(), "app", "2");
        home.memory("shared", &[]);
        home.memory("private", &[]);
        home.join("shared", "library", &library, Some(&library_marker));
        home.join("private", "app", &app, None);
        assert_eq!(home.who(&app), Ok("private/app".into()));

        let marker = merge(&app, &library);
        let unclear = |advice: &str| {
            let error = home.who(&app).unwrap_err();
            let members = "app in memory private, library in memory shared;";
            for part in [
                members,
                advice,
                "all its branches need, which is its last merge of another project or a later one",
            ] {
                assert!(error.contains(part), "{error}");
            }
        };
        let again =
            "join it from here under its own name, also if it has joined before, with `--marker`";
        unclear(again);
        // With a marker, but still without the library's root.
        let content = member(&[&app_root], Some(&marker)).to_bytes().unwrap();
        let private = home.env.memories().join("private");
        commit(&private, &Member::path("app").unwrap(), content);
        unclear(again);
        // With both roots, but without a marker.
        home.join("private", "app", &app, None);
        unclear(again);
        // With a marker that knows nothing of the library's.
        home.join("private", "app", &app, Some(&early));
        unclear(
            "if this project is app in memory private, join it again from here with `--marker`",
        );
        home.join("private", "app", &app, Some(&marker));
        assert_eq!(home.who(&app), Ok("private/app".into()));
        assert_eq!(home.who(&library), Ok("shared/library".into()));
    }

    #[test]
    fn a_library_merged_by_the_origin_does_not_take_over_the_fork() {
        let home = Home::new();
        let (origin, library) = (home.project("origin"), home.project("library"));
        commit(origin.root(), "a", "1");
        commit(library.root(), "lib", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        home.memory("public", &[]);
        home.memory("private", &[]);
        home.join("public", "origin", &origin, None);
        home.join("private", "fork", &fork, Some(&marker));

        merge(&origin, &library);
        merge(&fork, &origin);
        // Both members still list the one root that they share.
        assert_eq!(home.who(&fork), Ok("private/fork".into()));
        home.join("public", "origin", &origin, None);
        assert_eq!(home.who(&origin), Ok("public/origin".into()));
        let error = home.who(&fork).unwrap_err();
        assert!(error.contains("join it from here"), "{error}");
        assert!(error.contains("`--marker`"), "{error}");
        // Whoever forgets the marker is told so, and nothing is given away.
        home.join("private", "fork", &fork, None);
        for project in [&fork, &origin] {
            let error = home.who(project).unwrap_err();
            assert!(error.contains("`--marker`"), "{error}");
        }
        home.join("private", "fork", &fork, Some(&marker));
        assert_eq!(home.who(&fork), Ok("private/fork".into()));
        assert_eq!(home.who(&origin), Ok("public/origin".into()));
    }

    #[test]
    fn a_fork_without_a_marker_is_told_to_join_again_with_one() {
        let home = Home::new();
        let origin = home.project("origin");
        commit(origin.root(), "a", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        home.memory("notes", &[]);
        home.join("notes", "fork", &fork, None);
        home.join("notes", "origin", &origin, None);
        for project in [&fork, &origin] {
            let error = home.who(project).unwrap_err();
            // The origin has no commit that the fork will not get.
            assert!(error.contains("a fork again from its own"), "{error}");
            assert!(error.contains(GOOD_MARKER), "{error}");
        }
        home.join("notes", "fork", &fork, Some(&marker));
        assert_eq!(home.who(&fork), Ok("notes/fork".into()));
        assert_eq!(home.who(&origin), Ok("notes/origin".into()));
    }

    #[test]
    fn a_fork_of_a_fork_joins_again_before_that_one() {
        for second_first in [true, false] {
            let home = Home::new();
            let origin = home.project("origin");
            commit(origin.root(), "a", "1");
            let fork = home.clone(&origin, "fork", &[]);
            let forks = commit(fork.root(), "private", "1");
            let second = home.clone(&fork, "second", &[]);
            let seconds = commit(second.root(), "b", "1");
            home.memory("notes", &[]);
            for (name, project) in [("origin", &origin), ("fork", &fork), ("second", &second)] {
                home.join("notes", name, project, None);
            }
            let error = home.who(&second).unwrap_err();
            assert!(error.contains("a fork of a fork first"), "{error}");
            if second_first {
                home.join("notes", "second", &second, Some(&seconds));
                assert_eq!(home.who(&second), Ok("notes/second".into()));
                assert!(home.who(&fork).is_err());
                home.join("notes", "fork", &fork, Some(&forks));
                assert!(home.who(&second).is_err());
                assert_eq!(home.who(&origin), Ok("notes/origin".into()));
            } else {
                // What the order prevents.
                home.join("notes", "fork", &fork, Some(&forks));
                assert_eq!(home.who(&second), Ok("notes/fork".into()));
            }
            assert_eq!(home.who(&fork), Ok("notes/fork".into()));
        }
    }

    #[test]
    fn an_application_with_several_libraries_joins_again_without_a_marker() {
        let home = Home::new();
        let app = home.project("app");
        commit(app.root(), "app", "1");
        home.memory("notes", &[]);
        home.join("notes", "app", &app, None);
        for name in ["one", "two"] {
            let library = home.project(name);
            commit(library.root(), name, "1");
            home.join("notes", name, &library, None);
            merge(&app, &library);
            // At the second library the application's member has more roots, but
            // not this one.
            let error = home.who(&app).unwrap_err();
            let expected = format!("app in memory notes, {name} in memory notes; join it");
            assert!(error.contains(&expected), "{error}");
            assert!(error.ends_with("`--marker` if it is a fork"), "{error}");
            home.join("notes", "app", &app, None);
            assert_eq!(home.who(&app), Ok("notes/app".into()));
            assert_eq!(home.who(&library), Ok(format!("notes/{name}")));
        }
    }

    #[test]
    fn an_origin_with_a_marker_of_its_own_does_not_take_over_the_fork() {
        let home = Home::new();
        let (origin, library) = (home.project("origin"), home.project("library"));
        let root = commit(origin.root(), "a", "1");
        let library_root = commit(library.root(), "lib", "1");
        let library_marker = commit(library.root(), "lib", "2");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        home.memory("public", &[("origin", member(&[&root], None))]);
        home.memory("private", &[("fork", member(&[&root], Some(&marker)))]);
        let marked = member(&[&library_root], Some(&library_marker));
        home.memory("shared", &[("library", marked)]);

        let merged = merge(&origin, &library);
        let error = home.who(&origin).unwrap_err();
        assert!(error.contains("join it from here"), "{error}");
        home.join("public", "origin", &origin, Some(&merged));
        assert_eq!(home.who(&origin), Ok("public/origin".into()));
        assert_eq!(home.who(&fork), Ok("private/fork".into()));

        // An ordinary update. Now the origin's member has more roots, and a
        // marker as well.
        let merged = merge(&fork, &origin);
        let error = home.who(&fork).unwrap_err();
        for part in [
            // The library is no longer in doubt: the origin knows its marker.
            "is: fork in memory private, origin in memory public; if this",
            "if this project is origin in memory public, join it again",
            "its last merge of another project or a later one",
            "it can have no member of its own beside that one",
        ] {
            assert!(error.contains(part), "{error}");
        }
        home.join("private", "fork", &fork, Some(&merged));
        let error = home.who(&fork).unwrap_err();
        assert!(error.contains("does not help"), "{error}");
        assert_eq!(home.who(&origin), Ok("public/origin".into()));
        home.remove("public", "origin");
        assert_eq!(home.who(&fork), Ok("private/fork".into()));
        assert_eq!(home.who(&library), Ok("shared/library".into()));
    }

    #[test]
    fn an_origin_that_merged_its_fork_is_told_to_let_the_fork_join_again() {
        let home = Home::new();
        let origin = home.project("origin");
        commit(origin.root(), "a", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let origins = commit(origin.root(), "a", "2");
        let forks = commit(fork.root(), "private", "1");
        home.memory("public", &[]);
        home.memory("private", &[]);
        home.join("public", "origin", &origin, Some(&origins));
        home.join("private", "fork", &fork, Some(&forks));
        merge(&origin, &fork);
        let error = home.who(&origin).unwrap_err();
        let part = "join every fork of this project among them again from its own checkout";
        assert!(error.contains(part), "{error}");
        // What the text says: a new marker for the fork, from its own checkout.
        let newer = commit(fork.root(), "private", "2");
        home.join("private", "fork", &fork, Some(&newer));
        assert_eq!(home.who(&origin), Ok("public/origin".into()));
        assert_eq!(home.who(&fork), Ok("private/fork".into()));
    }

    #[test]
    fn no_advice_tells_anyone_to_remove_a_member() {
        for marker in [None, Some(TWO)] {
            for (tied, all) in [(false, false), (false, true), (true, false), (true, true)] {
                let text = way_out(&member(&[ONE], marker), "app", tied, all);
                // Whenever another member is in the way for good, it says what to read.
                assert_eq!(text.contains(REMOVAL), all, "{text}");
                assert!(!text.replace(REMOVAL, "").contains("remove"), "{text}");
            }
        }
    }

    /// Projects by the name of their member in `notes`, with their origin.
    type Family<'a> = [(&'static str, &'a Repo, Option<&'static str>)];

    /// Follow the advice for one project after the other, with the check at its end.
    /// No project may count as another one then. Returns who still has no member.
    fn follow_the_advice(home: &Home, family: &Family) -> Vec<&'static str> {
        let own = |name: &str| Ok(format!("notes/{name}"));
        let nobody_is_another = || {
            for (name, project, _) in family {
                let found = home.who(project);
                assert!(found.is_err() || found == own(name), "{name}: {found:?}");
            }
        };
        let origin_of = |one: &str| family.iter().find(|(name, ..)| *name == one)?.2;
        let is_fork_of = |one: &str, of: &str| {
            let mut origins = std::iter::successors(origin_of(one), |one| origin_of(one));
            origins.any(|origin| origin == of)
        };
        let join_again = |name: &str, project: &Repo| {
            let head = project.head().unwrap().unwrap();
            let marker = commit(project.root(), "later", head);
            home.join("notes", name, project, Some(&marker));
            // The command refuses to write what does not make the project this member.
            if home.who(project) != own(name) {
                let memory = home.env.memories().join("notes");
                run(&memory, &["reset", "-q", "--hard", "HEAD~"]);
            }
        };
        nobody_is_another();
        for (name, project, _) in family {
            let here = format!("if this project is {name} in memory notes, join it again from");
            if home.who(project).is_err_and(|error| error.contains(&here)) {
                join_again(name, project);
                nobody_is_another();
            }
            if let Err(error) = home.who(project) {
                assert!(error.contains("join every fork of this project"), "{error}");
                assert!(error.contains("and here names its own member"), "{error}");
                let forks = family.iter().filter(|(fork, ..)| {
                    error.contains(&format!("{fork} in memory notes")) && is_fork_of(fork, name)
                });
                let forks: Vec<_> = forks.collect();
                // The check can say that one of them has to join once more.
                for _ in 0..2 {
                    for (fork, checkout, _) in &forks {
                        join_again(fork, checkout);
                    }
                    let mut all = forks.iter().map(|(fork, checkout, _)| (fork, checkout));
                    if home.who(project) == own(name)
                        && all.all(|(fork, checkout)| home.who(checkout) == own(fork))
                    {
                        break;
                    }
                }
                nobody_is_another();
            }
        }
        let left = family
            .iter()
            .filter(|(_, project, _)| home.who(project).is_err());
        left.map(|(name, ..)| *name).collect()
    }

    #[test]
    fn the_advice_for_a_fork_of_a_fork_never_gives_one_to_its_origin() {
        // The member of the first fork is equal to that of the second, or better, and
        // the marker of the origin is one that both have, or missing.
        for (merged, marked) in [(false, false), (false, true), (true, false), (true, true)] {
            let home = Home::new();
            let origin = home.project("origin");
            commit(origin.root(), "a", "1");
            let origins = commit(origin.root(), "a", "2");
            let fork = home.clone(&origin, "fork", &[]);
            let mut forks = commit(fork.root(), "private", "1");
            let second = home.clone(&fork, "second", &[]);
            let seconds = commit(second.root(), "b", "1");
            home.memory("notes", &[]);
            home.join("notes", "origin", &origin, marked.then_some(&origins));
            home.join("notes", "second", &second, Some(&seconds));
            if merged {
                let library = home.project("library");
                commit(library.root(), "lib", "1");
                forks = merge(&fork, &library);
                merge(&second, &fork);
            }
            home.join("notes", "fork", &fork, Some(&forks));
            assert!(home.who(&second).is_err());
            let left = follow_the_advice(
                &home,
                &[
                    ("second", &second, Some("fork")),
                    ("fork", &fork, Some("origin")),
                    ("origin", &origin, None),
                ],
            );
            let equal = marked && !merged;
            assert_eq!(left, ["second", "fork"][..if equal { 2 } else { 1 }]);
        }
    }

    #[test]
    fn the_advice_never_gives_an_origin_to_one_of_its_forks() {
        // The origin has a second fork. It has joined without a marker, or the origin
        // has merged it, alone or together with a library that only its member lists.
        for (merged, library) in [(false, false), (true, false), (true, true)] {
            let home = Home::new();
            let origin = home.project("origin");
            commit(origin.root(), "a", "1");
            let other = home.clone(&origin, "other", &[]);
            let others = commit(other.root(), "b", "1");
            let mut origins = commit(origin.root(), "a", "2");
            if library {
                let library = home.project("library");
                commit(library.root(), "lib", "1");
                origins = merge(&origin, &library);
            }
            let fork = home.clone(&origin, "fork", &[]);
            let forks = commit(fork.root(), "private", "1");
            home.memory("notes", &[]);
            home.join("notes", "origin", &origin, Some(&origins));
            home.join("notes", "fork", &fork, Some(&forks));
            home.join("notes", "other", &other, merged.then_some(&others));
            if merged {
                merge(&origin, &other);
                assert!(home.who(&origin).is_err());
            }
            assert!(home.who(&fork).is_err());
            if !library {
                // Why no text tells the fork to remove the member of its origin, which
                // is no fork and has not merged this one.
                home.remove("notes", "origin");
                assert_eq!(home.who(&origin), Ok("notes/other".into()));
                let memory = home.env.memories().join("notes");
                run(&memory, &["reset", "-q", "--hard", "HEAD~"]);
            }
            let left = follow_the_advice(
                &home,
                &[
                    ("fork", &fork, Some("origin")),
                    ("origin", &origin, None),
                    ("other", &other, Some("origin")),
                ],
            );
            // With the library, the origin has got a marker that the fork lacks.
            assert_eq!(left, ["fork"][usize::from(library)..]);
        }
    }

    #[test]
    fn an_origin_that_merged_several_forks_is_itself_when_all_have_joined_again() {
        for (marked, back) in [(false, true), (true, false), (true, true)] {
            let home = Home::new();
            let origin = home.project("origin");
            commit(origin.root(), "a", "1");
            let [one, two] = ["one", "two"].map(|name| home.clone(&origin, name, &[]));
            let origins = commit(origin.root(), "a", "2");
            home.memory("notes", &[]);
            home.join("notes", "origin", &origin, marked.then_some(&origins));
            for (name, fork) in [("one", &one), ("two", &two)] {
                let marker = commit(fork.root(), name, "1");
                home.join("notes", name, fork, Some(&marker));
                merge(&origin, fork);
            }
            if back {
                merge(&two, &origin);
            }
            assert!(home.who(&origin).is_err());
            let family = [
                ("origin", &origin, None),
                ("one", &one, Some("origin")),
                ("two", &two, Some("origin")),
            ];
            // With the marker of its origin in its history, a fork cannot join any
            // more. Then only the guide helps, and until then the two get no notes.
            let stuck = marked && back;
            let left = follow_the_advice(&home, &family);
            assert_eq!(left, ["origin", "two"][..if stuck { 2 } else { 0 }]);
        }
    }

    #[test]
    fn an_origin_that_merged_a_fork_of_its_fork_is_itself_after_the_check() {
        let home = Home::new();
        let origin = home.project("origin");
        commit(origin.root(), "a", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let forks = commit(fork.root(), "private", "1");
        let second = home.clone(&fork, "second", &[]);
        let seconds = commit(second.root(), "b", "1");
        home.memory("notes", &[]);
        home.join("notes", "origin", &origin, None);
        home.join("notes", "second", &second, Some(&seconds));
        home.join("notes", "fork", &fork, Some(&forks));
        merge(&origin, &second);
        // The first fork has joined again, but the second one was refused before.
        let memory = home.env.memories().join("notes");
        let newer = commit(fork.root(), "private", "2");
        home.join("notes", "fork", &fork, Some(&newer));
        assert_eq!(home.who(&second), Ok("notes/second".into()));
        assert_eq!(home.who(&origin), Ok("notes/second".into()));
        run(&memory, &["reset", "-q", "--hard", "HEAD~"]);

        let family = [
            ("second", &second, Some("fork")),
            ("fork", &fork, Some("origin")),
            ("origin", &origin, None),
        ];
        assert_eq!(follow_the_advice(&home, &family), [""; 0]);
    }

    #[test]
    fn a_fork_can_go_on_after_its_origin_was_removed() {
        let home = Home::new();
        let (origin, library) = (home.project("origin"), home.project("library"));
        let root = commit(origin.root(), "a", "1");
        let library_root = commit(library.root(), "lib", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        let merged = merge(&origin, &library);
        let origins = member(&[&root, &library_root], Some(&merged));
        home.memory("public", &[("origin", origins)]);
        home.memory("private", &[("fork", member(&[&root], Some(&marker)))]);
        home.memory("shared", &[("library", member(&[&library_root], None))]);
        let merged = merge(&fork, &origin);
        assert!(home.who(&fork).is_err());
        home.remove("public", "origin");
        // One step further, the member still lacks the library's root.
        let error = home.who(&fork).unwrap_err();
        assert!(error.contains("join it from here"), "{error}");
        home.join("private", "fork", &fork, Some(&merged));
        assert_eq!(home.who(&fork), Ok("private/fork".into()));
    }

    #[test]
    fn a_branch_from_before_a_merge_does_not_pass_for_an_earlier_library() {
        let home = Home::new();
        let app = home.project("app");
        let first = commit(app.root(), "app", "1");
        home.memory("notes", &[]);
        let libraries = ["one", "two"].map(|name| {
            let library = home.project(name);
            commit(library.root(), name, "1");
            home.join("notes", name, &library, None);
            library
        });
        merge(&app, &libraries[0]);
        home.join("notes", "app", &app, None);
        run(app.root(), &["branch", "maintenance"]);
        merge(&app, &libraries[1]);
        home.join("notes", "app", &app, None);

        run(app.root(), &["switch", "-q", "maintenance"]);
        commit(app.root(), "fix", "1");
        let error = home.who(&app).unwrap_err();
        for part in [
            "is: one in memory notes, app in memory notes; if it is app in memory notes, this",
            "lacks a root or the marker of that member, so do not join from here",
            "such as the main branch",
        ] {
            assert!(error.contains(part), "{error}");
        }
        // Before any library there is nothing that it could pass for.
        assert_eq!(home.notes_at(&app, Some(&first)), none());
        merge(&app, &libraries[1]);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        run(app.root(), &["switch", "-q", "main"]);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        for (library, name) in libraries.iter().zip(["one", "two"]) {
            assert_eq!(home.who(library), Ok(format!("notes/{name}")));
        }
    }

    #[test]
    fn a_branch_from_before_the_marker_does_not_pass_for_the_library() {
        let home = Home::new();
        let (library, app) = (home.project("library"), home.project("app"));
        commit(library.root(), "lib", "1");
        let library_marker = commit(library.root(), "lib", "2");
        commit(app.root(), "app", "1");
        home.memory("shared", &[]);
        home.memory("private", &[]);
        home.join("shared", "library", &library, Some(&library_marker));
        merge(&app, &library);
        run(app.root(), &["branch", "between"]);
        let marker = commit(app.root(), "app", "2");
        home.join("private", "app", &app, Some(&marker));
        assert_eq!(home.who(&app), Ok("private/app".into()));
        assert_eq!(home.who(&library), Ok("shared/library".into()));
        run(app.root(), &["switch", "-q", "between"]);
        let error = home.who(&app).unwrap_err();
        assert!(error.contains("if it is app in memory private"), "{error}");
        assert!(error.contains("do not join from here"), "{error}");
    }

    #[test]
    fn a_branch_does_not_pass_for_a_library_that_only_it_has() {
        let home = Home::new();
        let app = home.project("app");
        commit(app.root(), "app", "1");
        home.memory("notes", &[]);
        let libraries = ["one", "two"].map(|name| {
            let library = home.project(name);
            commit(library.root(), name, "1");
            home.join("notes", name, &library, None);
            library
        });
        run(app.root(), &["branch", "maintenance"]);
        merge(&app, &libraries[0]);
        home.join("notes", "app", &app, None);
        run(app.root(), &["switch", "-q", "maintenance"]);
        merge(&app, &libraries[1]);
        // The member lists the application's root, but not this library's.
        let error = home.who(&app).unwrap_err();
        let part = "is: two in memory notes, app in memory notes; if it is app in memory notes";
        assert!(error.contains(part), "{error}");
        // A member of its own is the way out for a branch that stays apart.
        home.join("notes", "app-maintenance", &app, None);
        assert_eq!(home.who(&app), Ok("notes/app-maintenance".into()));
        run(app.root(), &["switch", "-q", "main"]);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        for (library, name) in libraries.iter().zip(["one", "two"]) {
            assert_eq!(home.who(library), Ok(format!("notes/{name}")));
        }
    }

    #[test]
    fn an_application_joins_again_when_another_has_its_new_library() {
        let home = Home::new();
        let (app, other) = (home.project("app"), home.project("other"));
        commit(app.root(), "app", "1");
        commit(other.root(), "other", "1");
        home.memory("notes", &[]);
        home.join("notes", "app", &app, None);
        // No memory knows the library itself.
        let library = home.project("library");
        commit(library.root(), "lib", "1");
        merge(&app, &library);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        merge(&other, &library);
        home.join("notes", "other", &other, None);
        assert_eq!(home.who(&other), Ok("notes/other".into()));
        // Now the library's root could speak for the other one.
        let error = home.who(&app).unwrap_err();
        for part in [
            "is: app in memory notes, other in memory notes; if it is other in memory notes,",
            "if it is another project, join it from here under its own name, also if it has joined",
        ] {
            assert!(error.contains(part), "{error}");
        }
        home.join("notes", "app", &app, None);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        assert_eq!(home.who(&other), Ok("notes/other".into()));
    }

    #[test]
    fn a_new_application_can_join_although_another_has_the_same_libraries() {
        let home = Home::new();
        let (old, new) = (home.project("old"), home.project("new"));
        commit(old.root(), "old", "1");
        commit(new.root(), "new", "1");
        home.memory("notes", &[]);
        for name in ["one", "two"] {
            let library = home.project(name);
            commit(library.root(), name, "1");
            if name == "one" {
                home.join("notes", name, &library, None);
            }
            merge(&old, &library);
            merge(&new, &library);
        }
        home.join("notes", "old", &old, None);
        // It shares more with the old application than with the library.
        let error = home.who(&new).unwrap_err();
        let part = "if it is another project, join it from here under its own name";
        assert!(error.contains(part), "{error}");
        home.join("notes", "new", &new, None);
        assert_eq!(home.who(&new), Ok("notes/new".into()));
        assert_eq!(home.who(&old), Ok("notes/old".into()));
    }

    #[test]
    fn a_fork_of_a_marked_fork_stays_an_error_until_one_member_goes() {
        let home = Home::new();
        let origin = home.project("origin");
        let root = commit(origin.root(), "a", "1");
        let first = commit(origin.root(), "a", "2");
        let fork = home.clone(&origin, "fork", &[]);
        let second = commit(fork.root(), "b", "1");
        home.memory(
            "notes",
            &[
                ("first", member(&[&root], Some(&first))),
                ("second", member(&[&root], Some(&second))),
            ],
        );
        assert_eq!(home.who(&origin), Ok("notes/first".into()));
        let error = home.who(&fork).unwrap_err();
        assert!(error.contains("does not help"), "{error}");
        home.remove("notes", "first");
        assert_eq!(home.who(&fork), Ok("notes/second".into()));
        assert_eq!(home.notes(&origin), none());
    }

    #[test]
    fn equal_members_are_an_error_that_names_them() {
        let home = Home::new();
        let project = home.project("app");
        let root = commit(project.root(), "a", "1");
        let marker = commit(project.root(), "a", "2");
        let twice = member(&[&root], None);
        let weaker = [("x", twice.clone()), ("y", twice.clone())];
        home.memory("one", &weaker);
        let error = home.notes(&project).unwrap_err();
        assert!(
            error.contains("x in memory one, y in memory one;"),
            "{error}"
        );
        // A tie further down does not matter.
        let marked = member(&[&root], Some(&marker));
        home.memory("two", &[("app", marked.clone())]);
        assert_eq!(home.notes(&project), only("two/app"));
        home.memory("three", &[("app", marked)]);
        let error = home.notes(&project).unwrap_err();
        assert!(
            error.contains("app in memory three, app in memory two;"),
            "{error}"
        );
        assert!(!error.contains("memory one"), "{error}");
    }

    #[test]
    fn a_shallow_clone_gets_an_error_instead_of_a_less_precise_member() {
        let home = Home::new();
        let (app, library) = (home.project("app"), home.project("library"));
        for n in 0..4 {
            commit(app.root(), "a", n.to_string());
        }
        let library_root = commit(library.root(), "lib", "1");
        merge(&app, &library);
        let app_root = run(app.root(), &["rev-list", "--max-parents=0", "HEAD^1"]);
        // The library's root is in sight and the application's is not.
        let shallow = home.clone(&app, "shallow", &["--depth=2"]);
        assert!(shallow.is_shallow());
        assert_eq!(home.notes(&shallow), none());
        // Without a doubt it is this one, but only a part of it can be seen.
        let both = member(&[&app_root, &library_root], None);
        let alone = home.memory("alone", &[("app", both)]);
        assert_eq!(home.notes(&app), only("alone/app"));
        let error = home.notes(&shallow).unwrap_err();
        assert!(error.contains("git fetch --unshallow"), "{error}");
        fs::remove_dir_all(alone.root()).unwrap();
        home.memory(
            "notes",
            &[
                ("app", member(&[&app_root, &library_root], None)),
                ("lib", member(&[&library_root], None)),
            ],
        );
        assert_eq!(home.notes(&app), only("notes/app"));
        let error = home.notes(&shallow).unwrap_err();
        assert!(error.contains("git fetch --unshallow"), "{error}");
        // Here neither is, so nothing says that a memory knows the project.
        let shallow = home.clone(&app, "shallower", &["--depth=1"]);
        assert_eq!(home.notes(&shallow), none());
    }

    #[test]
    fn a_cut_history_is_completed_from_the_remote_that_was_cut() {
        let home = Home::new();
        let (source, other) = (home.project("source"), home.project("other"));
        let root = commit(source.root(), "a", "1");
        for n in 0..3 {
            commit(other.root(), "b", n.to_string());
        }
        let app = home.clone(&source, "app", &[]);
        home.memory("notes", &[("app", member(&[&root], None))]);
        assert_eq!(home.who(&app), Ok("notes/app".into()));
        // The project's own history stays whole, but Git calls it shallow.
        let url = format!("file://{}", other.root().display());
        run(app.root(), &["remote", "add", "other", &url]);
        run(app.root(), &["fetch", "-q", "--depth=1", "other"]);
        let again = || home.who(&Repo::open(app.root()).unwrap());
        let error = again().unwrap_err();
        assert!(error.contains("`git fetch --unshallow REMOTE`"), "{error}");
        run(app.root(), &["fetch", "-q", "--unshallow"]);
        assert!(again().is_err());
        run(app.root(), &["fetch", "-q", "--unshallow", "other"]);
        assert_eq!(again(), Ok("notes/app".into()));
    }

    #[test]
    fn a_cut_history_is_never_taken_for_that_of_the_origin() {
        let home = Home::new();
        let origin = home.project("origin");
        let root = commit(origin.root(), "a", "1");
        let fork = home.clone(&origin, "fork", &[]);
        let marker = commit(fork.root(), "private", "1");
        for n in 0..4 {
            commit(fork.root(), "private", format!("x{n}"));
        }
        merge(&fork, &origin_with_news(&home, &origin));
        let cut = home.clone(&fork, "cut", &["--depth=4"]);
        // The origin's side of the merge is short enough to be complete.
        let seen = cut.roots(&cut.head().unwrap().unwrap()).unwrap();
        assert!(cut.is_shallow() && seen.contains(&root), "{seen:?}");
        home.memory("public", &[("origin", member(&[&root], None))]);
        home.memory("private", &[("fork", member(&[&root], Some(&marker)))]);
        assert_eq!(home.notes(&fork), only("private/fork"));
        assert!(home.notes(&cut).is_err());
    }

    fn origin_with_news(home: &Home, origin: &Repo) -> Repo {
        let news = home.clone(origin, "news", &[]);
        commit(news.root(), "news", "1");
        news
    }

    #[test]
    fn a_memory_that_cannot_be_read_could_be_the_one() {
        let home = Home::new();
        let project = home.project("app");
        let root = commit(project.root(), "a", "1");
        home.memory("public", &[("origin", member(&[&root], None))]);
        assert_eq!(home.notes(&project), only("public/origin"));
        // The member that would win is there, but nobody can read it.
        let private = home.memory("private", &[]);
        for (path, content) in [
            ("members/fork.toml", "roots = 1"),
            ("members", "a file"),
            (FORMAT, "version = 2"),
        ] {
            let before = private.head().unwrap().unwrap();
            commit(private.root(), path, content);
            let error = home.notes(&project).unwrap_err();
            assert!(error.contains("forge memory verify private"), "{error}");
            // Without this memory a fork would count as its origin.
            assert!(error.contains("only if it never was a memory"), "{error}");
            run(private.root(), &["reset", "-q", "--hard", &before]);
            assert_eq!(home.notes(&project), only("public/origin"));
        }
        // Its entries are still there and tell that the member is lost.
        let mut files = Files(BTreeMap::new());
        files.add_for("fork", 1, entry("Private.", &[], &[]));
        save(&private, &files.0);
        assert!(home.notes(&project).is_err());
        run(private.root(), &["reset", "-q", "--hard", "HEAD^"]);
        assert_eq!(home.notes(&project), only("public/origin"));
        fs::remove_dir_all(private.root().join(".git")).unwrap();
        assert!(home.notes(&project).is_err());
        // Not even that nobody knows a project can be told.
        let foreign = home.project("foreign");
        commit(foreign.root(), "b", "1");
        assert!(home.notes(&foreign).is_err());
    }

    #[test]
    fn a_member_in_the_wrong_place_is_not_overlooked() {
        let home = Home::new();
        let project = home.project("fork");
        let root = commit(project.root(), "a", "1");
        let marker = commit(project.root(), "private", "1");
        let fork = member(&[&root], Some(&marker));
        home.memory("public", &[("origin", member(&[&root], None))]);
        let private = home.memory("private", &[]);
        let before = private.head().unwrap().unwrap();
        for path in [
            "Members/fork.toml",
            "member/fork.toml",
            "members.toml",
            "links/fork.toml",
            "memory/members/fork.toml",
        ] {
            commit(private.root(), path, fork.to_bytes().unwrap());
            let error = home.notes(&project).expect_err(path);
            assert!(error.contains("forge memory verify private"), "{error}");
            run(private.root(), &["reset", "-q", "--hard", &before]);
        }
        assert_eq!(home.notes(&project), only("public/origin"));
        // In its place it wins, and has no entries yet.
        commit(
            private.root(),
            &Member::path("fork").unwrap(),
            fork.to_bytes().unwrap(),
        );
        assert_eq!(home.notes(&project), none());
    }

    #[test]
    fn damaged_entries_only_stop_the_projects_of_that_memory() {
        let home = Home::new();
        let (one, two) = (home.project("one"), home.project("two"));
        let root = commit(one.root(), "a", "1");
        let marker = commit(one.root(), "a", "2");
        let other = commit(two.root(), "b", "1");
        home.memory("good", &[("two", member(&[&other], None))]);
        home.memory("fallback", &[("one", member(&[&root], None))]);
        let bad = home.memory(
            "bad",
            &[
                ("one", member(&[&root], Some(&marker))),
                ("three", member(&[ONE], None)),
            ],
        );
        assert_eq!(home.notes(&one), only("bad/one"));
        commit(bad.root(), &Address::of(b"").path(), "damaged");
        commit(bad.root(), "entries/new.toml", "");
        assert_eq!(home.notes(&two), only("good/two"));
        let error = home.notes(&one).unwrap_err();
        assert!(error.starts_with("memory bad is damaged"), "{error}");
    }
}
