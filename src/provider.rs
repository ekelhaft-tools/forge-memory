//! `context`: the answer to a request of FORGE for notes.
//!
//! FORGE takes an answer as a whole or not at all, and what it receives can end
//! up in session records that are public. So nothing here names a memory, a
//! member, an address or a local path, neither in an answer nor in an error.

use crate::cli::Context;
use crate::git::Repo;
use crate::store::{Store, select};
use crate::{Env, Result};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;

/// The whole answer with its line break is shorter than this. FORGE drops the
/// notes of all tasks if it is longer than 256 KiB.
const SPACE: usize = 240 * 1024;

// Why there is no answer. An error of the store or of Git names what must stay
// private, so each line only says which command tells more. FORGE's inbox cuts
// the line after some 46 characters and packets after about 160, so the reason
// and the command come first. They say `forge` like the commands in the inbox.
const NO_STORE: &str = "unreadable memories; run `forge memory verify`";
const NO_MEMORY: &str = "memory not found; run `forge memory verify`, and `forge plugins` for the \
                         name that this provider is registered with";
const DAMAGED: &str = "damaged memory; run `forge memory verify`";
const NO_PROJECT: &str = "unreadable project; run `forge memory list` in its checkout";
const UNCLEAR: &str = "unclear project; run `forge memory list` in its checkout to see why it is \
                       not certain which notes it gets";
const OTHER_PROTOCOL: &str = "unknown protocol; update forge-memory, `forge memory --version` \
                              shows the release that got the request";
/// Only a person sees this one.
const NO_REQUEST: &str =
    "expected a request of FORGE on standard input; `forge plugins --check` sends one";

/// A request of protocol 1. What this release does not know is an error, as it is
/// for FORGE in an answer: a new field could limit what may be delivered.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(rename = "protocol")]
    _protocol: u64,
    command: Purpose,
    /// The project's checkout.
    repo: PathBuf,
    head: String,
    tasks: Vec<Task>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    Check,
    Execute,
    Handoff,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    session: String,
    task: String,
    /// Both get the same notes: a reviewer has to know what the implementer was
    /// told.
    #[serde(rename = "role")]
    _role: Role,
    /// Any text. FORGE's rule for these names is not the one for the paths of an
    /// entry, and one odd name must not cost all tasks their notes.
    owns: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Implementer,
    Reviewer,
}

/// Answer the protocol 1 request on `input` with the notes of one memory. An
/// error is always one of the fixed lines above.
pub fn context(env: &Env, args: &Context, input: impl Read) -> Result<Value> {
    let request = Request::read(input)?;
    let store = Store::load(env).or(Err(NO_STORE))?;
    // Damage is an error even if the project has no notes here. FORGE drops what
    // a successful call prints on stderr, so nobody would hear of it.
    let memory = store.memory(&args.name).or(Err(NO_MEMORY))?;
    memory.sound().or(Err(DAMAGED))?;

    let project = Repo::open(&request.repo).or(Err(NO_PROJECT))?;
    let head = project.commit(&request.head).or(Err(NO_PROJECT))?;
    // For a check too. If it passed where the next packet fails, it would take
    // that failure out of FORGE's inbox.
    let membership = store.membership(&project, Some(&head)).or(Err(UNCLEAR))?;

    let mut tasks = Map::new();
    if let Some(membership) = membership
        && membership.memory().name == args.name
        && request.command != Purpose::Check
    {
        let current = membership.current();
        let notes: BTreeMap<_, _> = current
            .iter()
            .filter_map(|listed| Some((listed.address, Note::new(listed.record.note()?))))
            .collect();
        let lists = request.files().into_iter().map(|(key, files)| {
            let found = select(&current, |entry| entry.covers(&files));
            let found = found.iter().filter_map(|listed| notes.get(&listed.address));
            (key, found.collect())
        });
        let frame = answer(Map::new()).to_string().len() + "\n".len();
        tasks = divide(SPACE - frame, lists);
    }
    Ok(answer(tasks))
}

impl Request {
    /// The errors of the JSON parser quote the request, so they stay out.
    fn read(mut input: impl Read) -> Result<Self> {
        let mut raw = Vec::new();
        input.read_to_end(&mut raw).or(Err(NO_REQUEST))?;
        let value: Value = serde_json::from_slice(&raw).or(Err(NO_REQUEST))?;
        if *value.get("protocol").ok_or(NO_REQUEST)? != 1 {
            return Err(OTHER_PROTOCOL.into());
        }
        // From the bytes again: `value` hides that a key was there twice.
        serde_json::from_slice(&raw)
            .ok()
            // A relative path would mean the project around the working directory.
            .filter(|request: &Self| request.repo.is_absolute())
            .ok_or_else(|| OTHER_PROTOCOL.into())
    }

    /// The files of each task, by its key in the answer. An answer holds a key
    /// only once, so a task that is there twice has the files of both.
    fn files(&self) -> BTreeMap<String, Vec<&str>> {
        let mut files: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for task in &self.tasks {
            files
                .entry(format!("{}/{}", task.session, task.task))
                .or_default()
                .extend(task.owns.iter().map(String::as_str));
        }
        files
    }
}

/// The version is only the number: FORGE commits it with the session, and the
/// name of this program does not belong there.
fn answer(tasks: Map<String, Value>) -> Value {
    json!({"protocol": 1, "version": env!("CARGO_PKG_VERSION"), "tasks": tasks})
}

/// A note and the space that it takes in the answer.
struct Note {
    value: Value,
    size: usize,
}

impl Note {
    fn new(value: Value) -> Self {
        // With a comma, which the last one of a list does not need.
        let size = value.to_string().len() + ",".len();
        Self { value, size }
    }

    /// The end of a list that lacks `count` notes. It is a plain string, so that
    /// nobody takes it for an entry. An agent reads it, and the first `forge` on
    /// `PATH` can be another program.
    fn missing(count: usize) -> Self {
        Self::new(json!(format!(
            "Notes left out for lack of space: {count}. \
             `memory list --path FILE` of this session's FORGE shows all."
        )))
    }
}

fn size(notes: &[&Note]) -> usize {
    notes.iter().map(|note| note.size).sum()
}

fn values(notes: &[&Note]) -> Vec<Value> {
    notes.iter().map(|note| note.value.clone()).collect()
}

/// The notes of each task in their order, together in at most `space` bytes. Every
/// list has an equal share, and what one does not use goes to those after it. The
/// smallest comes first, so that none is shortened if all fit together. A task
/// without notes is left out.
fn divide<'a>(
    mut space: usize,
    lists: impl IntoIterator<Item = (String, Vec<&'a Note>)>,
) -> Map<String, Value> {
    let mut lists: Vec<_> = lists
        .into_iter()
        .map(|(key, notes)| {
            let frame = json!(key).to_string().len() + ":[],".len();
            (frame + size(&notes), key, frame, notes)
        })
        .collect();
    // By key if the size is the same, so that the answer is always the same.
    lists.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut tasks = BTreeMap::new();
    let mut left = lists.len();
    for (_, key, frame, notes) in lists {
        let share = space / left;
        left -= 1;
        let (shown, size) = shorten(&notes, share.saturating_sub(frame));
        if !shown.is_empty() {
            space -= frame + size;
            tasks.insert(key, Value::Array(shown));
        }
    }
    tasks.into_iter().collect()
}

/// All notes if they fit into `space`, else the first ones and a last one that
/// says how many are missing; and the size of what is returned.
///
/// The first note that does not fit ends the list, even if a later one would fit:
/// the order says what matters most, and FORGE does the same with its budget.
/// Without space for the last one nothing is left. That takes hundreds of tasks.
/// FORGE sends at most 64 that can start, and those that wait for a review.
fn shorten(notes: &[&Note], space: usize) -> (Vec<Value>, usize) {
    let all = size(notes);
    if all <= space {
        return (values(notes), all);
    }
    let mut used = 0;
    let longest = notes
        .iter()
        .enumerate()
        .map_while(|(count, next)| {
            let end = Note::missing(notes.len() - count);
            let size = used + end.size;
            used += next.size;
            (size <= space).then_some((count, end, size))
        })
        .last();
    match longest {
        Some((count, end, size)) => {
            let mut shown = values(&notes[..count]);
            shown.push(end.value);
            (shown, size)
        }
        None => (vec![], 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes of different lengths, `count` of them.
    fn notes(count: usize) -> Vec<Note> {
        (0..count)
            .map(|n| Note::new(json!({"text": format!("{n} {}", "é\"".repeat(n % 7 * 5))})))
            .collect()
    }

    fn list<'a>(key: &str, notes: &'a [Note]) -> (String, Vec<&'a Note>) {
        (key.into(), notes.iter().collect())
    }

    /// The bytes of the lists in the answer. The answer counts them with the
    /// commas, and the last comma of each level is not there.
    fn bytes(tasks: &Map<String, Value>) -> usize {
        json!(tasks).to_string().len() - "{}".len()
    }

    /// How many notes a list shows and how many it says are missing.
    fn counts(notes: &[Note], shown: &Value) -> (usize, usize) {
        let shown = shown.as_array().unwrap();
        let missing = shown.last().unwrap().as_str().map(|end| {
            let end = end.strip_prefix("Notes left out for lack of space: ");
            let (count, command) = end.unwrap().split_once(". ").unwrap();
            let expected = "`memory list --path FILE` of this session's FORGE shows all.";
            assert_eq!(command, expected);
            count.parse().unwrap()
        });
        let kept = shown.len() - usize::from(missing.is_some());
        let first: Vec<_> = notes[..kept].iter().map(|note| &note.value).collect();
        assert_eq!(shown[..kept].iter().collect::<Vec<_>>(), first);
        (kept, missing.unwrap_or(0))
    }

    #[test]
    fn lists_that_fit_together_are_whole_whatever_their_sizes_are() {
        let (small, large) = (notes(1), notes(90));
        let lists = || {
            [
                list("s/T1", &large),
                list("s/T2", &small),
                list("s/T3", &[]),
            ]
        };
        let whole = divide(usize::MAX, lists());
        let keys: Vec<_> = whole.keys().collect();
        assert_eq!(keys, ["s/T1", "s/T2"]);
        assert_eq!(counts(&large, &whole["s/T1"]), (90, 0));
        assert_eq!(counts(&small, &whole["s/T2"]), (1, 0));
        // To the byte: three commas are counted that the text does not have.
        let need = bytes(&whole) + 3;
        assert_eq!(divide(need, lists()), whole);
        let less = divide(need - 1, lists());
        assert_eq!(counts(&small, &less["s/T2"]), (1, 0));
        assert!(counts(&large, &less["s/T1"]).1 > 0);
    }

    #[test]
    fn a_shortened_list_counts_what_is_missing_and_stays_in_its_space() {
        let notes = notes(120);
        let all: Vec<_> = notes.iter().collect();
        for space in (0..size(&all)).step_by(37) {
            let (shown, used) = shorten(&all, space);
            assert!(used <= space, "{used} in {space}");
            if shown.is_empty() {
                assert!(space < Note::missing(120).size);
                continue;
            }
            assert_eq!(json!(shown).to_string().len() + 1, used + "[]".len());
            let (kept, missing) = counts(&notes, &json!(shown));
            assert_eq!(kept + missing, 120);
            // One more would not have fitted.
            if missing > 1 {
                let more = size(&all[..=kept]) + Note::missing(missing - 1).size;
                assert!(more > space, "{kept} in {space}");
            }
        }
    }

    #[test]
    fn a_note_that_does_not_fit_ends_the_list() {
        let [small, large] = ["a", &"b".repeat(500)].map(|text| Note::new(json!(text)));
        let (shown, _) = shorten(&[&small, &large, &small, &small], 300);
        assert_eq!(shown, [small.value.clone(), Note::missing(3).value]);
        let (shown, _) = shorten(&[&large, &small], 300);
        assert_eq!(shown, [Note::missing(2).value]);
    }

    #[test]
    fn unused_space_goes_to_the_longer_lists() {
        let (small, large) = (notes(2), notes(400));
        let space = 8_000;
        let answer = divide(
            space,
            [list("a", &large), list("b", &small), list("c", &large)],
        );
        assert_eq!(counts(&small, &answer["b"]), (2, 0));
        let sizes = ["a", "c"].map(|key| answer[key].to_string().len());
        assert!(sizes.iter().all(|size| *size > space / 3), "{sizes:?}");
        let used = bytes(&answer);
        assert!(used <= space && used + 200 > space, "{used} of {space}");
    }

    #[test]
    fn no_number_of_tasks_exceeds_the_space() {
        let notes = notes(30);
        for count in [1, 2, 63, 64, 65, 500, 5_000] {
            let lists = (0..count).map(|n| list(&format!("s/T{n}"), &notes));
            assert!(bytes(&divide(20_000, lists)) <= 20_000, "{count}");
        }
    }
}
