//! `list` and `verify` against memories that the helpers build.

mod common;

use common::{Sandbox, fact, record, retraction, shown};
use forge_memory::entry::{Address, Content, Entry, Kind, Record};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// A project that is the member `app` of the memory `notes`.
fn joined() -> (Sandbox, PathBuf) {
    let s = Sandbox::new();
    let project = s.project("project");
    s.new_memory("notes");
    s.new_member("notes", "app", &project, None);
    (s, project)
}

/// The text of a command and its exit code. Nothing may be on stderr.
fn text(s: &Sandbox, dir: &Path, args: &[&str]) -> (String, i32) {
    let out = s.memory(dir, args).output().unwrap();
    assert!(out.stderr.is_empty(), "{args:?}: {}", shown(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    (text, out.status.code().unwrap())
}

fn good(s: &Sandbox, dir: &Path, args: &[&str]) -> String {
    let (text, code) = text(s, dir, args);
    assert_eq!(code, 0, "{args:?}: {text}");
    text
}

fn error(s: &Sandbox, dir: &Path, args: &[&str]) -> String {
    let (value, code) = s.json(dir, args);
    assert_eq!(code, 1, "{args:?}: {value}");
    value["error"].as_str().unwrap().to_owned()
}

/// The texts of the entries that `list` shows, in order.
fn texts(s: &Sandbox, dir: &Path, args: &[&str]) -> Vec<String> {
    let (value, code) = s.json(dir, &[&["list"], args].concat());
    assert_eq!(code, 0, "{args:?}: {value}");
    let entries = value["entries"].as_array().unwrap().iter();
    let text = |one: &Value| one["note"]["text"].as_str().unwrap().to_owned();
    entries.map(text).collect()
}

fn redaction(redacts: Address, reason: &str) -> Content {
    let reason = reason.into();
    Content::Redaction { redacts, reason }
}

// list

#[test]
fn list_shows_only_the_current_entries_of_this_project() {
    let (s, project) = joined();
    let library = s.project("library");
    s.new_member("notes", "lib", &library, None);
    let old = s.new_records("notes", &[record("app", 1, fact("Old.", &[], &[]))])[0];
    let new = s.new_records(
        "notes",
        &[
            record("app", 2, fact("New.", &[], &[old])),
            record("app", 3, fact("Parser.", &["src/parser", "docs"], &[])),
            record("lib", 4, fact("Library.", &[], &[])),
        ],
    );
    let expected = format!(
        "app in memory notes: 2 current entries\n\n\
         {}  fact  2026-01-03  src/parser, docs\n  Parser.\n\n\
         {}  fact  2026-01-02  whole project\n  New.\n",
        new[1].short(),
        new[0].short(),
    );
    assert_eq!(good(&s, &project, &["list"]), expected);
    assert!(good(&s, &library, &["list"]).starts_with("lib in memory notes: 1 current entry\n"));
}

#[test]
fn list_json_has_the_full_address_and_the_note_as_delivered() {
    let (s, project) = joined();
    let entry = Entry {
        kind: Kind::Gotcha,
        text: "Mind the gap.".into(),
        paths: vec!["src/parser".into()],
        session: Some("spring".into()),
        task: Some("T1".into()),
        supersedes: vec![],
    };
    let records = [
        record("app", 2, Content::Entry(entry)),
        record("app", 1, fact("Plain.", &[], &[])),
    ];
    let addresses = s.new_records("notes", &records);
    let (value, code) = s.json(&project, &["list"]);
    let expected = json!({
        "memory": "notes",
        "member": "app",
        "shallow": false,
        "entries": [
            {
                "address": addresses[0].to_string(),
                "state": "current",
                "contested": false,
                "note": records[0].note(),
                "session": "spring",
                "task": "T1",
            },
            {
                "address": addresses[1].to_string(),
                "state": "current",
                "contested": false,
                "note": records[1].note(),
            },
        ],
    });
    assert_eq!(code, 0);
    // As text, because a note's fingerprint depends on the order of its keys.
    assert_eq!(value.to_string(), expected.to_string());
}

#[test]
fn a_path_finds_what_concerns_it_the_closest_first() {
    let (s, project) = joined();
    s.new_records(
        "notes",
        &[
            record("app", 1, fact("file", &["src/parser/line.rs"], &[])),
            record("app", 2, fact("folder", &["src/parser"], &[])),
            record("app", 3, fact("docs", &["docs"], &[])),
            record("app", 4, fact("project", &[], &[])),
        ],
    );
    let list = |args: &[&str]| texts(&s, &project, args);
    let all = ["project", "docs", "folder", "file"];
    assert_eq!(list(&[]), all);
    let file = ["--path", "src/parser/line.rs"];
    assert_eq!(list(&file), ["file", "folder", "project"]);
    // A folder also finds what is below it, with or without the slash that a
    // shell adds.
    for folder in ["src/parser", "src/parser/"] {
        let found = list(&["--path", folder]);
        assert_eq!(found, ["folder", "file", "project"], "{folder}");
    }
    assert_eq!(list(&["--path", "src/par"]), ["project"]);
    let two = ["--path", "docs", "--path", "src/parser/line.rs"];
    assert_eq!(list(&two), ["file", "folder", "docs", "project"]);

    let text = good(&s, &project, &["list", "--path", "docs/", "--path", "src"]);
    let title = "app in memory notes: 4 current entries for docs, src\n";
    assert!(text.starts_with(title), "{text}");
}

#[test]
fn a_path_starts_at_the_projects_root_also_in_a_subfolder() {
    let (s, project) = joined();
    s.commit(&project, "src/parser/line.rs", "");
    let entry = record("app", 1, fact("folder", &["src/parser"], &[]));
    s.new_records("notes", &[entry]);
    let below = project.join("src");
    assert_eq!(texts(&s, &below, &["--path", "src/parser"]), ["folder"]);
    assert!(texts(&s, &below, &["--path", "parser"]).is_empty());
}

#[test]
fn a_path_that_could_find_nothing_is_an_error() {
    let s = Sandbox::new();
    // Also without a memory: the same call would fail as soon as there is one.
    let project = s.project("project");
    for path in ["src//", "/", "", "./src", "../src", "/src", "src/*.rs"] {
        let message = error(&s, &project, &["list", "--path", path]);
        let start = format!("--path '{path}': expected a literal path");
        assert!(message.starts_with(&start), "{message}");
    }
}

#[test]
fn all_adds_ended_entries_with_their_state_and_reason() {
    let (s, project) = joined();
    let old = s.new_records(
        "notes",
        &[
            record("app", 1, fact("replaced", &["src"], &[])),
            record("app", 2, fact("withdrawn", &["src"], &[])),
            record("app", 3, fact("both", &["src"], &[])),
            record("app", 4, fact("elsewhere", &["docs"], &[])),
        ],
    );
    let ends = s.new_records(
        "notes",
        &[
            record("app", 5, fact("current", &["src"], &[old[0], old[2]])),
            record("app", 6, retraction(old[1], "It was wrong.")),
            record("app", 7, retraction(old[2], "So was this.")),
        ],
    );
    assert_eq!(texts(&s, &project, &["--path", "src"]), ["current"]);

    let args = ["list", "--all", "--path", "src"];
    let (value, _) = s.json(&project, &args);
    let entries = value["entries"].as_array().unwrap();
    let shown = |index: usize| {
        let one = &entries[index];
        let text = one["note"]["text"].as_str().unwrap();
        (text, one["state"].as_str().unwrap(), &one["ended_by"])
    };
    assert_eq!(entries.len(), 4);
    assert_eq!(shown(0), ("current", "current", &Value::Null));
    assert!(entries[0].get("ended_by").is_none());
    let replaced = json!({"address": ends[0].to_string()});
    let withdrawn = json!({"address": ends[1].to_string(), "reason": "It was wrong."});
    let both = json!({"address": ends[2].to_string(), "reason": "So was this."});
    // Withdrawn says more than replaced, but both are there.
    let mut two = [(ends[0], replaced.clone()), (ends[2], both)];
    two.sort_by_key(|(address, _)| *address);
    let two = json!(two.map(|(_, end)| end));
    assert_eq!(shown(1), ("both", "retracted", &two));
    assert_eq!(shown(2), ("withdrawn", "retracted", &json!([withdrawn])));
    assert_eq!(shown(3), ("replaced", "replaced", &json!([replaced])));

    let text = good(&s, &project, &args);
    let title = "app in memory notes: 4 entries (1 current) for src\n";
    assert!(text.starts_with(title), "{text}");
    for block in [
        format!(
            "\n{}  retracted  fact  2026-01-02  src\n  withdrawn\n  retracted by {}: It was wrong.\n",
            old[1].short(),
            ends[1].short()
        ),
        format!(
            "\n{}  replaced  fact  2026-01-01  src\n  replaced\n  replaced by {}\n",
            old[0].short(),
            ends[0].short()
        ),
    ] {
        assert!(text.contains(&block), "{block}\n{text}");
    }
}

#[test]
fn the_text_of_a_redacted_entry_does_not_come_out() {
    let (s, project) = joined();
    let entry = Entry {
        kind: Kind::Fact,
        text: "Leaked.".into(),
        paths: vec!["src/leaked".into()],
        session: Some("spring".into()),
        task: Some("T1".into()),
        supersedes: vec![],
    };
    let old = s.new_records("notes", &[record("app", 1, Content::Entry(entry))])[0];
    // Also when a retraction comes from another clone.
    let mut ends = s.new_records(
        "notes",
        &[
            record("app", 2, redaction(old, "A name.")),
            record("app", 3, retraction(old, "Wrong.")),
        ],
    );
    let redacted_by = ends[0];

    ends.sort();

    // Not even a path or the kind, which JSON has only in the note.
    let ended = ends.iter().map(|address| {
        let (how, reason) = if *address == redacted_by {
            ("redacted", "A name.")
        } else {
            ("retracted", "Wrong.")
        };
        format!("  {how} by {}: {reason}\n", address.short())
    });
    let expected = format!(
        "app in memory notes: 1 entry (0 current)\n\n{}  redacted\n{}",
        old.short(),
        ended.collect::<String>()
    );
    assert_eq!(good(&s, &project, &["list", "--all"]), expected);

    let ended_by = ends.iter().map(|address| {
        let reason = if *address == redacted_by {
            "A name."
        } else {
            "Wrong."
        };
        json!({"address": address.to_string(), "reason": reason})
    });
    let expected = json!([{
        "address": old.to_string(),
        "state": "redacted",
        "contested": false,
        "note": null,
        "session": "spring",
        "task": "T1",
        "ended_by": ended_by.collect::<Vec<_>>(),
    }]);
    for args in [
        vec!["list", "--all"],
        vec!["list", "--all", "--path", "src"],
    ] {
        let (value, code) = s.json(&project, &args);
        assert_eq!((code, &value["entries"]), (0, &expected));
    }
    let (value, _) = s.json(&project, &["verify"]);
    assert_eq!(value["ok"], true);
    assert!(!value.to_string().contains("Leaked."), "{value}");
}

#[test]
fn competing_replacements_are_marked_until_one_entry_replaces_both() {
    let (s, project) = joined();
    let old = s.new_records("notes", &[record("app", 1, fact("old", &[], &[]))])[0];
    let rivals = s.new_records(
        "notes",
        &[
            record("app", 2, fact("one", &["src"], &[old])),
            record("app", 3, fact("two", &["docs"], &[old])),
            record("app", 4, fact("other", &[], &[])),
        ],
    );
    let marks = |args: &[&str]| {
        let (value, _) = s.json(&project, args);
        let entries = value["entries"].as_array().unwrap().iter();
        let mark = |one: &Value| (one["note"]["text"].clone(), one["contested"].clone());
        entries.map(mark).collect::<Vec<_>>()
    };
    let expected = [("other", false), ("two", true), ("one", true)];
    assert_eq!(
        marks(&["list"]),
        expected.map(|(a, b)| (a.into(), b.into()))
    );
    // The mark stays when the path leaves the other one out.
    let args = ["list", "--path", "src"];
    assert_eq!(marks(&args)[0], ("one".into(), true.into()));
    let text = good(&s, &project, &args);
    let head = format!("{}  contested  fact  2026-01-02  src\n", rivals[0].short());
    assert!(text.contains(&head), "{text}");
    assert!(
        text.contains("\n\ncontested: another current entry"),
        "{text}"
    );
    assert!(text.contains("`forge memory list --all`"), "{text}");
    assert!(text.contains("with `--supersedes` for each"), "{text}");

    let both = fact("settled", &[], &[rivals[0], rivals[1]]);
    s.new_records("notes", &[record("app", 5, both)]);
    let text = good(&s, &project, &["list", "--all"]);
    assert!(!text.contains("contested"), "{text}");
}

#[test]
fn separate_contests_can_be_told_apart_with_all() {
    let (s, project) = joined();
    let old = s.new_records(
        "notes",
        &[
            record("app", 1, fact("first", &[], &[])),
            record("app", 2, fact("second", &[], &[])),
        ],
    );
    let new = [(3, old[0]), (4, old[0]), (5, old[1]), (6, old[1])]
        .map(|(day, old)| record("app", day, fact("new", &[], &[old])));
    let mut new = s.new_records("notes", &new);
    let text = good(&s, &project, &["list"]);
    assert_eq!(text.matches("  contested  fact").count(), 4, "{text}");
    // One entry must not replace all four.
    assert!(text.contains("the current ones among them"), "{text}");

    let text = good(&s, &project, &["list", "--all"]);
    new[..2].sort();
    new[2..].sort();
    for (name, pair) in [("first", &new[..2]), ("second", &new[2..])] {
        let [one, two] = [pair[0].short(), pair[1].short()];
        let ended = format!("\n  {name}\n  replaced by {one}\n  replaced by {two}\n");
        assert!(text.contains(&ended), "{text}");
    }
}

#[test]
fn a_text_never_has_the_double_spaces_of_a_head() {
    let (s, project) = joined();
    let head = "0123456789ab  fact  2026-01-04  whole project";
    let gap = " ".repeat(70);
    let other = head.replace("  ", "\u{3000}");
    let texts = [format!("Text.{gap}{head}"), format!("Text.{gap}{other}")];
    let path = format!("src{gap}{head}");
    let old = s.new_records(
        "notes",
        &[
            record("app", 1, fact(&texts[0], &[&path], &[])),
            record("app", 2, fact(&texts[1], &[], &[])),
        ],
    );
    let end = record("app", 3, retraction(old[0], &texts[0]));
    let end = s.new_records("notes", &[end])[0];
    let plain = "0123456789ab fact 2026-01-04 whole project";
    // The number tells that blanks are missing.
    let all = |text: &str| format!("[characters: {}]", text.chars().count());
    let (long, src) = (all(&texts[0]), all(&path));
    let expected = [
        "app in memory notes: 2 entries (1 current)".into(),
        String::new(),
        format!("{}  fact  2026-01-02  whole project", old[1].short()),
        format!(
            "  Text. {plain} {}",
            all(&texts[1]).replace(']', ", unusual blanks: 3]")
        ),
        String::new(),
        format!(
            "{}  retracted  fact  2026-01-01  src {plain} {src}",
            old[0].short()
        ),
        format!("  Text. {plain} {long}"),
        format!("  retracted by {}: Text. {plain} {long}\n", end.short()),
    ];
    assert_eq!(good(&s, &project, &["list", "--all"]), expected.join("\n"));
    // Programs get them as they are.
    let (value, _) = s.json(&project, &["list", "--all"]);
    let entry = &value["entries"][1];
    assert_eq!(entry["note"]["text"], texts[0]);
    assert_eq!(entry["note"]["paths"][0], path);
    assert_eq!(entry["ended_by"][0]["reason"], texts[0]);
}

#[test]
fn characters_that_show_nothing_stay_inside_a_word() {
    let (s, project) = joined();
    let text = "👩\u{200d}💻 ❤\u{fe0f} می\u{200c}خواهم";
    s.new_records("notes", &[record("app", 1, fact(text, &[], &[]))]);
    let shown = good(&s, &project, &["list"]);
    let count = text.chars().count();
    let expected = format!("\n  {text} [characters: {count}]\n");
    assert!(shown.ends_with(&expected), "{shown}");
}

#[test]
fn a_text_with_hidden_words_is_damage_wherever_it_comes_from() {
    let (s, project) = joined();
    let entry = record("app", 1, fact("Lines count from 1.", &[], &[]));
    let file = entry.to_bytes().unwrap();
    // Somebody who can push to a shared memory does not need `add`.
    let file = String::from_utf8(file).unwrap();
    let file = file.replace("from 1.", "from 1.\u{e0159}\u{e0157}\u{e015e}");
    let path = Address::of(file.as_bytes()).path();
    s.commit(&s.memory_dir("notes"), &path, &file);
    let (value, code) = s.json(&project, &["verify"]);
    let damage = &value["memories"][0]["damage"];
    assert_eq!((code, &damage[0]["file"]), (1, &json!(path)), "{value}");
    let reason = damage[0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("character 20, U+E0159, is invisible"),
        "{value}"
    );
    let (value, code) = s.json(&project, &["list"]);
    assert_eq!(code, 1, "{value}");
    // A file name can hide words too, and only `verify` shows it.
    s.commit(&s.memory_dir("notes"), "entries/a\u{e0159}\u{fe0f}", "");
    let (shown, _) = text(&s, &project, &["verify"]);
    assert!(shown.contains("entries/a\\u{e0159}\\u{fe0f}: "), "{shown}");
}

#[test]
fn texts_from_a_memory_cannot_steer_the_terminal() {
    let (s, project) = joined();
    let texts = ["a\u{202e}b", "src/\u{2066}x", "c\u{200f}d"];
    let entry = record("app", 1, fact(texts[0], &[texts[1]], &[]));
    let old = s.new_records("notes", &[entry])[0];
    s.new_records("notes", &[record("app", 2, retraction(old, texts[2]))]);
    let args = ["list", "--all", "--path", texts[1]];
    let shown = good(&s, &project, &args);
    for text in texts {
        assert!(!shown.contains(text), "{shown}");
        assert!(
            shown.contains(&forge_memory::output::printable(text)),
            "{shown}"
        );
    }
    assert_eq!(shown.matches("src/\\u{2066}x").count(), 2, "{shown}");
    // Programs get them as they are.
    let (value, _) = s.json(&project, &args);
    let entry = &value["entries"][0];
    assert_eq!(entry["note"]["text"], texts[0]);
    assert_eq!(entry["note"]["paths"][0], texts[1]);
    assert_eq!(entry["ended_by"][0]["reason"], texts[2]);
}

#[test]
fn a_member_without_entries_has_none() {
    let (s, project) = joined();
    let none = "app in memory notes: no current entries\n";
    assert_eq!(good(&s, &project, &["list"]), none);
    let none = "app in memory notes: no entries for src\n";
    assert_eq!(
        good(&s, &project, &["list", "--all", "--path", "src"]),
        none
    );
    let expected = json!({"memory": "notes", "member": "app", "shallow": false, "entries": []});
    assert_eq!(s.json(&project, &["list"]), (expected, 0));
}

#[test]
fn a_project_without_a_memory_is_no_error() {
    let s = Sandbox::new();
    let project = s.project("project");
    let empty = s.root.join("empty");
    fs::create_dir(&empty).unwrap();
    s.git(&empty, &["init", "-q", "-b", "main"]);
    let check = || {
        for dir in [&project, &empty] {
            let expected = json!({"memory": null, "member": null, "shallow": false, "entries": []});
            assert_eq!(s.json(dir, &["list"]), (expected, 0));
            assert_eq!(good(&s, dir, &["list"]), "No memory knows this project.\n");
        }
    };
    check();
    s.new_memory("notes");
    s.new_member("notes", "lib", &s.project("library"), None);
    s.new_records("notes", &[record("lib", 1, fact("Theirs.", &[], &[]))]);
    check();
}

#[test]
fn a_shallow_clone_that_no_memory_knows_hears_that_its_history_is_cut_off() {
    let (s, project) = joined();
    s.commit(&project, "file", "second commit");
    let from = format!("file://{}", project.display());
    s.git(&s.root, &["clone", "-q", "--depth", "1", &from, "shallow"]);
    let shallow = s.root.join("shallow");
    let text = good(&s, &shallow, &["list"]);
    assert!(text.starts_with("No memory knows this project. "), "{text}");
    assert!(text.contains("history is cut off"), "{text}");
    assert!(text.contains("git fetch --unshallow REMOTE"), "{text}");
    let expected = json!({"memory": null, "member": null, "shallow": true, "entries": []});
    assert_eq!(s.json(&shallow, &["list"]), (expected.clone(), 0));

    // Without any memory the whole history would not help.
    fs::remove_dir_all(s.memory_dir("notes")).unwrap();
    let text = good(&s, &shallow, &["list"]);
    assert_eq!(text, "No memory knows this project.\n");
    assert_eq!(s.json(&shallow, &["list"]), (expected, 0));
}

#[test]
fn list_shows_nothing_of_a_damaged_memory_and_points_to_verify() {
    let (s, project) = joined();
    s.new_records("notes", &[record("app", 1, fact("Fine.", &[], &[]))]);
    s.commit(&s.memory_dir("notes"), "entries/odd", "");
    let message = error(&s, &project, &["list"]);
    assert!(
        message.contains("run `forge memory verify notes`"),
        "{message}"
    );
}

#[test]
fn list_needs_a_checkout() {
    let s = Sandbox::new();
    let message = error(&s, &s.root, &["list"]);
    assert!(message.contains("is not in a Git checkout"), "{message}");
}

// verify

#[test]
fn verify_without_a_memory_says_so() {
    let s = Sandbox::new();
    let expected = json!({"ok": true, "memories": []});
    assert_eq!(s.json(&s.root, &["verify"]), (expected, 0));
    let folder = s.home.join(".forge/memory");
    let expected = format!("There is no memory in {}.\n", folder.display());
    assert_eq!(good(&s, &s.root, &["verify"]), expected);
}

#[test]
fn verify_counts_what_a_sound_memory_holds() {
    let (s, _) = joined();
    let old = s.new_records("notes", &[record("app", 1, fact("Old.", &[], &[]))])[0];
    s.new_records("notes", &[record("app", 2, retraction(old, "Wrong."))]);
    s.new_memory("empty");
    let memories = json!([
        {"name": "empty", "members": 0, "records": 0, "damage": []},
        {"name": "notes", "members": 1, "records": 2, "damage": []},
    ]);
    // No project is needed.
    let expected = json!({"ok": true, "memories": memories});
    assert_eq!(s.json(&s.root, &["verify"]), (expected, 0));
    let expected = "empty: sound, 0 members, 0 records\nnotes: sound, 1 member, 2 records\n";
    assert_eq!(good(&s, &s.root, &["verify"]), expected);
}

/// A memory with a different damage in each of several files. Returns path and
/// a part of the reason, in the order of the paths.
fn damaged(s: &Sandbox) -> Vec<(String, &'static str)> {
    let dir = s.memory_dir("notes");
    let record = |member: &str, content| record(member, 1, content);
    let bytes = |record: Record| record.to_bytes().unwrap();
    let missing = Address::of(b"never written");
    let addresses = s.new_records(
        "notes",
        &[
            record("app", fact("Sound.", &[], &[])),
            record("nobody", fact("Unknown member.", &[], &[])),
            record("app", fact("Missing reference.", &[], &[missing])),
        ],
    );
    let wrong = Address::of(b"another content").path();
    let changed = String::from_utf8(bytes(record("app", fact("Changed.", &[], &[])))).unwrap();
    s.commit(&dir, &wrong, &changed);
    let broken = Address::of(b"kind = ").path();
    s.commit(&dir, &broken, "kind = ");
    s.commit(&dir, "members/old.toml", "roots = []\n");
    s.commit(&dir, "notes\u{202e}.txt", "");
    let mut damage = vec![
        (addresses[1].path(), "`member` has no file"),
        (
            addresses[2].path(),
            "`supersedes`, number 1: names a missing",
        ),
        (wrong, "does not have the hash"),
        (broken, "not valid TOML in line 1"),
        ("members/old.toml".into(), "`roots`: expected a list"),
        ("notes\u{202e}.txt".into(), "a memory has no such file"),
    ];
    damage.sort();
    damage
}

#[test]
fn verify_lists_every_damage_with_its_place() {
    let (s, _) = joined();
    let expected = damaged(&s);
    let (value, code) = s.json(&s.root, &["verify"]);
    assert_eq!((code, &value["ok"]), (1, &json!(false)));
    let memory = &value["memories"][0];
    assert_eq!(
        (&memory["members"], &memory["records"]),
        (&json!(1), &json!(4))
    );
    let damage = memory["damage"].as_array().unwrap();
    assert_eq!(damage.len(), expected.len(), "{damage:?}");
    for (one, (file, reason)) in damage.iter().zip(&expected) {
        assert_eq!(one["file"], *file);
        let found = one["reason"].as_str().unwrap();
        assert!(found.contains(reason), "{file}: {found}");
    }

    let (text, code) = text(&s, &s.root, &["verify"]);
    assert_eq!(code, 1);
    let title = format!(
        "notes: damaged, 1 member and 4 records could be read, in {}\n",
        s.memory_dir("notes").display()
    );
    assert!(text.starts_with(&title), "{text}");
    let lines: Vec<_> = text.lines().skip(1).collect();
    for (line, one) in lines.iter().zip(damage) {
        let file = one["file"]
            .as_str()
            .unwrap()
            .replace('\u{202e}', "\\u{202e}");
        assert_eq!(
            *line,
            format!("  {file}: {}", one["reason"].as_str().unwrap())
        );
    }
    assert!(!text.contains('\u{202e}'), "{text}");
}

#[test]
fn verify_checks_one_memory_or_all() {
    let (s, _) = joined();
    damaged(&s);
    s.new_memory("sound");
    let names = |args: &[&str]| {
        let (value, code) = s.json(&s.root, args);
        let memories = value["memories"].as_array().unwrap().iter();
        let names: Vec<_> = memories.map(|one| one["name"].clone()).collect();
        (names, value["ok"].clone(), code)
    };
    let both = vec!["notes".into(), "sound".into()];
    assert_eq!(names(&["verify"]), (both, false.into(), 1));
    // The damage of another memory does not count.
    let one = (vec!["sound".into()], true.into(), 0);
    assert_eq!(names(&["verify", "sound"]), one);
    let one = (vec!["notes".into()], false.into(), 1);
    assert_eq!(names(&["verify", "notes"]), one);
}

#[test]
fn verify_of_an_unknown_name_is_an_error() {
    let s = Sandbox::new();
    let expected = "there is no memory with this name";
    assert_eq!(error(&s, &s.root, &["verify", "other"]), expected);
    s.new_memory("notes");
    assert_eq!(error(&s, &s.root, &["verify", "other"]), expected);
}

#[test]
fn verify_works_on_folders_that_are_no_memory() {
    let s = Sandbox::new();
    s.new_memory("notes");
    fs::create_dir(s.memory_dir("plain")).unwrap();
    fs::create_dir(s.memory_dir("bad name")).unwrap();
    let unborn = s.memory_dir("unborn");
    fs::create_dir(&unborn).unwrap();
    s.git(&unborn, &["init", "-q"]);
    let foreign = s.memory_dir("foreign");
    fs::create_dir(&foreign).unwrap();
    s.git(&foreign, &["init", "-q"]);
    s.commit(&foreign, "README.md", "");

    let (value, code) = s.json(&s.root, &["verify"]);
    assert_eq!(code, 1);
    let mut found = Vec::new();
    for memory in value["memories"].as_array().unwrap() {
        for one in memory["damage"].as_array().unwrap() {
            let reason = one["reason"].as_str().unwrap();
            found.push((memory["name"].as_str().unwrap(), &one["file"], reason));
        }
    }
    let expected = [
        ("bad name", Value::Null, "the name of the folder"),
        ("foreign", "memory.toml".into(), "the file is missing"),
        ("plain", Value::Null, "is not in a Git checkout"),
        ("unborn", Value::Null, "no commit at HEAD"),
    ];
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (found, expected) in found.iter().zip(&expected) {
        assert_eq!((found.0, found.1), (expected.0, &expected.1));
        assert!(found.2.contains(expected.2), "{found:?}");
    }
    let (text, _) = text(&s, &s.root, &["verify", "unborn"]);
    let line = "\n  the memory as a whole: the repository has no commit at HEAD\n";
    assert!(text.ends_with(line), "{text}");
}

#[cfg(unix)]
#[test]
fn verify_names_git_show_only_where_a_commit_has_the_file() {
    let s = Sandbox::new();
    s.new_memory("notes");
    fs::create_dir(s.memory_dir("plain")).unwrap();
    let bare = s.memory_dir("bare");
    s.git(&s.root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    std::os::unix::fs::symlink(s.root.join("gone"), s.memory_dir("link")).unwrap();
    let advice = |args: &[&str]| {
        let (text, code) = text(&s, &s.root, args);
        assert_eq!(code, 1, "{args:?}: {text}");
        text.contains("git show")
    };
    for name in ["plain", "bare", "link"] {
        assert!(!advice(&["verify", name]), "{name}");
    }
    assert!(!advice(&["verify"]));
    s.commit(&s.memory_dir("notes"), "entries/odd", "");
    assert!(advice(&["verify", "notes"]));
    assert!(advice(&["verify"]));
}

#[test]
fn a_repair_counts_once_it_is_committed_and_verify_says_so() {
    let (s, _) = joined();
    let dir = s.memory_dir("notes");
    s.commit(&dir, "members/app.toml", "roots = []\n");
    s.git(&dir, &["checkout", "-q", "HEAD~", "--", "members/app.toml"]);
    let (text, code) = text(&s, &s.root, &["verify", "notes"]);
    assert_eq!(code, 1);
    assert!(text.contains("members/app.toml: `roots`"), "{text}");
    assert!(
        text.contains("Only the last commit of a memory counts"),
        "{text}"
    );
    // What the text tells the user to run shows the damage.
    let shown = s.git(&dir, &["show", "HEAD:members/app.toml"]);
    assert_eq!(shown, "roots = []");
    s.git(&dir, &["commit", "-q", "-m", "repair"]);
    let text = good(&s, &s.root, &["verify", "notes"]);
    assert_eq!(text, "notes: sound, 1 member, 0 records\n");
}
