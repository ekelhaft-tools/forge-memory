//! `context`: what FORGE gets for a request of protocol 1.

mod common;

use common::{Sandbox, fact, record, retraction, shown};
use forge_memory::entry::Record;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Output;

/// Names that no output may contain. The same goes for the word "planted" and the
/// place of the sandbox.
const MEMORY: &str = "secretive";
const MEMBER: &str = "clandestine";

/// A project that is a member of a memory, and a memory without a project.
struct Fixture {
    s: Sandbox,
    project: PathBuf,
    head: String,
}

impl Fixture {
    fn new() -> Self {
        let s = Sandbox::new();
        let project = s.project("project");
        let head = s.git(&project, &["rev-parse", "HEAD"]);
        s.new_memory(MEMORY);
        s.new_member(MEMORY, MEMBER, &project, None);
        Self { s, project, head }
    }

    /// Commit records of the member and return them.
    fn add(&self, records: Vec<Record>) -> Vec<Record> {
        self.s.new_records(MEMORY, &records);
        records
    }

    fn request(&self, command: &str, tasks: Value) -> Value {
        json!({"protocol": 1, "command": command, "repo": self.project, "head": self.head,
               "tasks": tasks})
    }

    /// Call the provider like FORGE, with the input in a file.
    fn call(&self, memory: &str, input: &[u8], dir: &Path) -> Output {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(input).unwrap();
        file.rewind().unwrap();
        let mut cmd = self.s.memory(dir, &["context", memory]);
        cmd.stdin(file).output().unwrap()
    }

    /// The bytes of an answer that FORGE accepts.
    fn bytes(&self, memory: &str, request: &Value) -> Vec<u8> {
        let input = format!("{request}\n");
        let out = self.call(memory, input.as_bytes(), &self.project);
        assert!(out.status.success(), "{}", shown(&out));
        assert!(out.stderr.is_empty(), "{}", shown(&out));
        accepted(request, &out.stdout);
        self.discreet(&out);
        out.stdout
    }

    fn tasks(&self, memory: &str, request: &Value) -> Value {
        let answer: Value = serde_json::from_slice(&self.bytes(memory, request)).unwrap();
        answer["tasks"].clone()
    }

    /// The notes for one task that owns `files`.
    fn notes(&self, files: &[&str]) -> Value {
        let request = self.request("handoff", json!([task("T1", "implementer", files)]));
        self.tasks(MEMORY, &request)["demo/T1"].clone()
    }

    /// The line for a request that has no answer.
    fn refused(&self, memory: &str, input: impl AsRef<[u8]>) -> String {
        let out = self.call(memory, input.as_ref(), &self.project);
        assert_eq!(out.status.code(), Some(1), "{}", shown(&out));
        assert!(out.stdout.is_empty(), "{}", shown(&out));
        self.discreet(&out);
        let line = String::from_utf8(out.stderr).unwrap();
        assert_eq!(line.lines().count(), 1, "{line}");
        // FORGE cuts its message there.
        let message = format!("exit code 1 (stderr: {})", line.trim_end());
        assert!(message.chars().count() <= 200, "{message}");
        let line = line.trim_end().strip_prefix("forge memory: ").unwrap();
        line.to_owned()
    }

    fn discreet(&self, out: &Output) {
        let all = [&out.stdout[..], &out.stderr[..]].concat();
        let all = String::from_utf8(all).unwrap();
        for private in [MEMORY, MEMBER, self.s.root.to_str().unwrap(), "planted"] {
            assert!(!all.contains(private), "{private} in {}", shown(out));
        }
    }
}

fn task(id: &str, role: &str, files: &[&str]) -> Value {
    json!({"session": "demo", "task": id, "role": role, "owns": files})
}

/// FORGE's own rules for an answer. One that breaks any of them is lost as a
/// whole.
fn accepted(request: &Value, raw: &[u8]) {
    assert!(raw.len() < 240 * 1024, "{} bytes", raw.len());
    let answer: Value = serde_json::from_slice(raw).unwrap();
    let keys = answer.as_object().unwrap().keys();
    let keys: BTreeSet<_> = keys.map(String::as_str).collect();
    assert_eq!(keys, ["protocol", "tasks", "version"].into());
    assert_eq!(answer["protocol"].as_u64(), Some(1));
    let version = answer["version"].as_str().unwrap();
    assert!((1..=64).contains(&version.len()) && !version.contains(char::is_control));
    let asked = request["tasks"].as_array().unwrap().iter();
    let asked: BTreeSet<_> = asked
        .map(|task| [&task["session"], &task["task"]].map(|name| name.as_str().unwrap()))
        .map(|names| names.join("/"))
        .collect();
    for (key, notes) in answer["tasks"].as_object().unwrap() {
        assert!(asked.contains(key), "{key}");
        assert!(notes.is_array(), "{notes}");
    }
}

fn texts(notes: &Value) -> Vec<&str> {
    let notes = notes.as_array().into_iter().flatten();
    notes.map(|note| note["text"].as_str().unwrap()).collect()
}

// Answers

#[test]
fn an_answer_has_exactly_the_form_that_forge_reads() {
    let f = Fixture::new();
    f.add(vec![
        record(MEMBER, 2, fact("Say \"no\" to it.", &["src"], &[])),
        record(MEMBER, 1, fact("Grüße.", &[], &[])),
    ]);
    let tasks = json!([
        task("T2", "reviewer", &["docs/a.md"]),
        task("T1", "implementer", &["src/a.rs", "src/b.rs"]),
    ]);
    let whole = r#"{"kind":"fact","text":"Grüße.","paths":[],"date":"2026-01-01T09:00:00Z"}"#;
    let src = r#"{"kind":"fact","text":"Say \"no\" to it.","paths":["src"],"date":"2026-01-02T09:00:00Z"}"#;
    let version = env!("CARGO_PKG_VERSION");
    let expected = format!(
        "{{\"protocol\":1,\"version\":\"{version}\",\"tasks\":{{\
         \"demo/T1\":[{src},{whole}],\"demo/T2\":[{whole}]}}}}\n"
    );
    for command in ["execute", "handoff"] {
        let answer = f.bytes(MEMORY, &f.request(command, tasks.clone()));
        assert_eq!(String::from_utf8(answer).unwrap(), expected, "{command}");
    }
}

#[test]
fn both_roles_get_the_notes_exactly_as_the_record_makes_them() {
    let f = Fixture::new();
    let records = f.add(vec![record(MEMBER, 1, fact("One.", &["src"], &[]))]);
    for role in ["implementer", "reviewer"] {
        let request = f.request("handoff", json!([task("T1", role, &["src/a.rs"])]));
        let tasks = f.tasks(MEMORY, &request);
        assert_eq!(tasks, json!({"demo/T1": [records[0].note()]}), "{role}");
    }
}

#[test]
fn the_closest_note_comes_first_then_the_newest() {
    let f = Fixture::new();
    f.add(vec![
        record(MEMBER, 1, fact("file", &["src/a.rs"], &[])),
        record(MEMBER, 2, fact("folder", &["src"], &[])),
        record(MEMBER, 3, fact("project, old", &[], &[])),
        record(MEMBER, 4, fact("project, new", &[], &[])),
        record(MEMBER, 5, fact("elsewhere", &["docs", "src/a"], &[])),
    ]);
    let all = f.notes(&["src/a.rs"]);
    assert_eq!(
        texts(&all),
        ["file", "folder", "project, new", "project, old"]
    );
    assert_eq!(texts(&f.notes(&[])), ["project, new", "project, old"]);
}

#[test]
fn a_task_without_notes_is_left_out() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &["src"], &[]))]);
    let tasks = json!([
        task("T1", "implementer", &["docs/a.md"]),
        task("T2", "implementer", &["src/a.rs"]),
    ]);
    let answer = f.tasks(MEMORY, &f.request("execute", tasks));
    assert!(answer.as_object().unwrap().keys().eq(["demo/T2"]));
}

#[test]
fn a_task_that_is_there_twice_gets_the_notes_for_all_its_files() {
    let f = Fixture::new();
    f.add(vec![
        record(MEMBER, 1, fact("src", &["src"], &[])),
        record(MEMBER, 2, fact("docs", &["docs"], &[])),
    ]);
    let tasks = json!([
        task("T1", "implementer", &["docs/a.md"]),
        task("T1", "reviewer", &["src/a.rs"]),
    ]);
    let answer = f.tasks(MEMORY, &f.request("execute", tasks));
    assert_eq!(texts(&answer["demo/T1"]), ["docs", "src"]);
}

#[test]
fn any_file_name_that_a_task_owns_is_taken_as_it_is() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &["src"], &[]))]);
    // FORGE refuses most of these in a plan, but an older session can have them.
    for odd in [
        "src/a:b",
        "src/*.rs",
        "src/",
        "src/\u{2028}x",
        "src/a\nb",
        "src/../x",
    ] {
        assert_eq!(texts(&f.notes(&[odd])), ["One."], "{odd:?}");
    }
    for other in ["", "/", "..", "srcs/a", "SRC/a"] {
        assert_eq!(texts(&f.notes(&[other, "src/a"])), ["One."], "{other:?}");
        assert_eq!(f.notes(&[other]), Value::Null, "{other:?}");
    }
}

#[test]
fn only_current_and_committed_entries_of_the_member_are_delivered() {
    let f = Fixture::new();
    let other = f.s.project("other");
    f.s.new_member(MEMORY, "other", &other, None);
    let old = f.s.new_records(
        MEMORY,
        &[
            record(MEMBER, 1, fact("replaced", &[], &[])),
            record(MEMBER, 1, fact("withdrawn", &[], &[])),
        ],
    );
    f.add(vec![
        record(MEMBER, 2, fact("current", &[], &old[..1])),
        record(MEMBER, 2, retraction(old[1], "wrong")),
        record("other", 2, fact("of another member", &[], &[])),
    ]);
    let bytes = record(MEMBER, 3, fact("not committed", &[], &[]))
        .to_bytes()
        .unwrap();
    let path = forge_memory::entry::Address::of(&bytes).path();
    let dir = f.s.memory_dir(MEMORY);
    fs::create_dir_all(dir.join(&path).parent().unwrap()).unwrap();
    fs::write(dir.join(&path), bytes).unwrap();
    assert_eq!(texts(&f.notes(&["a"])), ["current"]);
    f.s.git(&dir, &["add", "--", &path]);
    assert_eq!(texts(&f.notes(&["a"])), ["current"]);
    f.s.git(&dir, &["commit", "-q", "-m", "fixture"]);
    assert_eq!(texts(&f.notes(&["a"])), ["not committed", "current"]);
}

#[test]
fn the_project_is_the_one_in_the_request_and_not_the_working_directory() {
    let f = Fixture::new();
    let other = f.s.project("other");
    f.s.new_member(MEMORY, "other", &other, None);
    f.add(vec![
        record(MEMBER, 1, fact("right", &[], &[])),
        record("other", 1, fact("wrong", &[], &[])),
    ]);
    let request = f.request("execute", json!([task("T1", "implementer", &["a"])]));
    for dir in [&other, &f.s.root] {
        let out = f.call(MEMORY, request.to_string().as_bytes(), dir);
        assert!(out.status.success(), "{}", shown(&out));
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(texts(&answer["tasks"]["demo/T1"]), ["right"]);
    }
}

#[test]
fn the_requested_revision_decides_and_not_the_checkout() {
    let f = Fixture::new();
    let fork = f.s.root.join("fork");
    f.s.git(
        &f.s.root,
        &["clone", "-q", f.project.to_str().unwrap(), "fork"],
    );
    let marker = f.s.commit(&fork, "own.txt", "own");
    let dir = f.s.memory_dir(MEMORY);
    f.s.git(&dir, &["rm", "-q", &format!("members/{MEMBER}.toml")]);
    f.s.new_member(MEMORY, MEMBER, &fork, Some(&marker));
    f.add(vec![record(MEMBER, 1, fact("of the fork", &[], &[]))]);
    let tasks = json!([task("T1", "implementer", &["a"])]);
    let at = |head: &str| {
        let request = json!({"protocol": 1, "command": "execute", "repo": fork, "head": head,
                             "tasks": tasks});
        f.tasks(MEMORY, &request)
    };
    assert_eq!(texts(&at(&marker)["demo/T1"]), ["of the fork"]);
    // The commit of the public origin, while the marker is checked out.
    assert_eq!(at(&f.head), json!({}));
    // The origin itself does not know the marker.
    assert_eq!(f.notes(&["a"]), Value::Null);
}

#[test]
fn sixty_four_tasks_share_the_space() {
    let f = Fixture::new();
    let mut records: Vec<_> = (0..500)
        .map(|n| {
            let text = format!("{n} {}", "\"é\" ".repeat(20 + n % 100));
            record(MEMBER, (n % 28 + 1) as u8, fact(&text, &["src"], &[]))
        })
        .collect();
    records.push(record(MEMBER, 1, fact("small", &["docs"], &[])));
    f.add(records);
    // One of them needs next to nothing.
    let mut tasks = vec![task("T0", "reviewer", &["docs/a.md"])];
    tasks.extend((1..64).map(|n| task(&format!("T{n}"), "implementer", &["src/a.rs"])));
    let request = f.request("execute", json!(tasks));
    let raw = f.bytes(MEMORY, &request);
    // Almost all of the space is used, and each list has its part.
    assert!(raw.len() > 235 * 1024, "{} bytes", raw.len());
    let answer: Value = serde_json::from_slice(&raw).unwrap();
    let answer = answer["tasks"].as_object().unwrap();
    assert_eq!(answer.len(), 64);
    assert_eq!(texts(&answer["demo/T0"]), ["small"]);

    // One task alone has space for many more, in the same order.
    let alone = f.notes(&["src/a.rs"]);
    let alone = alone.as_array().unwrap();
    for (key, notes) in answer.iter().filter(|(key, _)| *key != "demo/T0") {
        assert!(notes.to_string().len() > 2 * 1024, "{key}");
        let (end, kept) = notes.as_array().unwrap().split_last().unwrap();
        assert_eq!(kept, &alone[..kept.len()], "{key}");
        let missing = 500 - kept.len();
        let end = end.as_str().unwrap();
        assert!(end.contains(&format!(": {missing}.")), "{key}: {end}");
        assert!(end.contains("`memory list --path FILE`"), "{end}");
        // An agent would run whatever has that name on `PATH`.
        assert!(!end.contains("forge memory"), "{end}");
    }
    assert_eq!(f.bytes(MEMORY, &request), raw);
}

// No notes, and no error

#[test]
fn a_project_of_another_memory_or_of_none_gets_an_answer_without_notes() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &[], &[]))]);
    f.s.new_memory("other");
    let request = f.request("execute", json!([task("T1", "implementer", &["a"])]));
    // Another memory is the one of this project.
    assert_eq!(f.tasks("other", &request), json!({}));
    let stranger = f.s.project("stranger");
    let head = f.s.git(&stranger, &["rev-parse", "HEAD"]);
    let request = json!({"protocol": 1, "command": "handoff", "repo": stranger, "head": head,
                         "tasks": [task("T1", "reviewer", &["a"])]});
    assert_eq!(f.tasks(MEMORY, &request), json!({}));
}

#[test]
fn the_more_precise_member_of_another_memory_wins() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("of the origin", &[], &[]))]);
    let marker = f.s.commit(&f.project, "own.txt", "own");
    f.s.new_memory("fork");
    f.s.new_member("fork", "fork", &f.project, Some(&marker));
    let one = record("fork", 1, fact("of the fork", &[], &[]));
    f.s.new_records("fork", &[one]);
    let mut request = f.request("execute", json!([task("T1", "implementer", &["a"])]));
    let at_origin = f.tasks(MEMORY, &request);
    assert_eq!(texts(&at_origin["demo/T1"]), ["of the origin"]);
    request["head"] = json!(marker);
    assert_eq!(f.tasks(MEMORY, &request), json!({}));
    let of_fork = f.tasks("fork", &request);
    assert_eq!(texts(&of_fork["demo/T1"]), ["of the fork"]);
}

#[test]
fn a_check_answers_without_tasks() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &[], &[]))]);
    for tasks in [json!([]), json!([task("T1", "implementer", &["a"])])] {
        assert_eq!(f.tasks(MEMORY, &f.request("check", tasks)), json!({}));
    }
}

// Failures

/// What is left of a line in the text of `forge inbox`, which has at most 160
/// characters.
fn inbox(line: &str) -> String {
    let before = "failing since 2026-01-01T09:00:00.123456789Z, 10 failures in a row, last exit: \
                  exit code 1 (stderr: forge memory: ";
    line.chars().take(160 - before.len()).collect()
}

/// The line for an ordinary request and for a check, which must not say that
/// all is well.
fn fails(f: &Fixture, memory: &str) -> String {
    let tasks = json!([task("T1", "implementer", &["a"])]);
    let line = f.refused(memory, f.request("execute", tasks).to_string());
    let check = f.request("check", json!([])).to_string();
    assert_eq!(f.refused(memory, check), line);
    line
}

#[test]
fn a_damaged_memory_fails_without_a_word_from_it() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &[], &[]))]);
    let path = format!("entries/ab/{}.toml", "c".repeat(62));
    f.s.commit(&f.s.memory_dir(MEMORY), &path, "a planted text");
    let line = fails(&f, MEMORY);
    assert_eq!(inbox(&line), "damaged memory; run `forge memory verify`");
}

#[test]
fn damage_counts_even_if_the_project_has_no_notes_there() {
    let f = Fixture::new();
    let other = f.s.new_memory("other");
    f.s.commit(&other, "entries/x", "");
    assert!(fails(&f, "other").starts_with("damaged memory"));
    // The memory of the project is another one and not affected.
    let request = f.request("check", json!([]));
    f.bytes(MEMORY, &request);
}

#[test]
fn a_tie_fails_without_the_names_of_the_members() {
    let f = Fixture::new();
    f.add(vec![record(MEMBER, 1, fact("One.", &[], &[]))]);
    f.s.new_memory("other");
    f.s.new_member("other", "second", &f.project, None);
    for memory in [MEMORY, "other"] {
        let line = fails(&f, memory);
        let start = "unclear project; run `forge memory list`";
        assert!(inbox(&line).starts_with(start), "{line}");
        assert!(!line.contains("second"), "{line}");
    }
}

#[test]
fn another_memory_that_could_be_the_right_one_is_a_doubt() {
    let f = Fixture::new();
    let other = f.s.new_memory("other");
    f.s.commit(&other, "members/fork.toml", "a planted text");
    assert!(fails(&f, MEMORY).starts_with("unclear project"));
}

#[test]
fn a_memory_that_is_not_there_fails() {
    let f = Fixture::new();
    for name in ["nope", "../project", ""] {
        let line = fails(&f, name);
        let start = "memory not found; run `forge memory verify`";
        assert!(inbox(&line).starts_with(start), "{line}");
        assert!(line.contains("`forge plugins`"), "{line}");
    }
}

#[cfg(unix)]
#[test]
fn memories_out_of_reach_fail() {
    let f = Fixture::new();
    let folder = f.s.home.join(".forge/memory");
    fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(f.s.root.join("unplugged"), &folder).unwrap();
    let start = "unreadable memories; run `forge memory verify`";
    assert_eq!(inbox(&fails(&f, MEMORY)), start);
}

#[test]
fn a_project_or_revision_that_git_cannot_read_fails() {
    let f = Fixture::new();
    let plain = f.s.root.join("plain");
    fs::create_dir(&plain).unwrap();
    for (field, value) in [
        ("repo", json!(plain)),
        ("repo", json!(f.s.root.join("gone"))),
        ("head", json!("1".repeat(40))),
        ("head", json!("")),
        ("head", json!("--all")),
    ] {
        let mut request = f.request("check", json!([]));
        request[field] = value;
        let line = f.refused(MEMORY, request.to_string());
        let start = "unreadable project; run `forge memory list`";
        assert!(inbox(&line).starts_with(start), "{line}");
    }
}

#[test]
fn input_that_is_no_request_fails() {
    let f = Fixture::new();
    for input in ["", "a planted text", "{", "[]", "null", "{}", "\u{feff}{}"] {
        let line = f.refused(MEMORY, input);
        assert!(line.contains("expected a request of FORGE"), "{line}");
    }
    let line = f.refused(MEMORY, b"\xff\xfe");
    assert!(line.contains("expected a request of FORGE"), "{line}");
}

#[test]
fn a_request_that_is_not_quite_protocol_1_fails() {
    let f = Fixture::new();
    let good = f.request("execute", json!([task("T1", "implementer", &["a"])]));
    f.bytes(MEMORY, &good);
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut request = good.clone();
        change(&mut request);
        request.to_string()
    };
    let with = |field: &str, value: Value| changed(&|request| request[field] = value.clone());
    let task_with =
        |field: &str, value: Value| changed(&|request| request["tasks"][0][field] = value.clone());
    let without =
        |field: &str| changed(&|request| _ = request.as_object_mut().unwrap().shift_remove(field));
    for input in [
        with("protocol", json!(2)),
        with("protocol", json!("1")),
        with("protocol", json!(1.0)),
        with("protocol", json!(null)),
        with("command", json!("planted")),
        with("repo", json!("project")),
        with("repo", json!(".")),
        with("head", json!(null)),
        with("tasks", json!({})),
        // A field that says something this release does not understand.
        with("public", json!(true)),
        task_with("public", json!(true)),
        task_with("role", json!("planted")),
        task_with("owns", json!("a")),
        task_with("session", json!(1)),
        without("command"),
        without("repo"),
        without("head"),
        without("tasks"),
        good.to_string().replacen('{', "{\"head\":\"HEAD\",", 1),
    ] {
        let line = f.refused(MEMORY, &input);
        let start = "unknown protocol; update forge-memory";
        assert!(inbox(&line).starts_with(start), "{input}: {line}");
    }
}
