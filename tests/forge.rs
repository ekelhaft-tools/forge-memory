//! The plugin with a real FORGE. FORGE finds the command on `PATH` and the
//! provider in `~/.forge/plugins.toml`, as on a user's computer.
//!
//! All tests here are ignored by default, because they need `FORGE_BIN`:
//!
//! ```sh
//! FORGE_BIN=/path/to/forge cargo test --locked --test forge -- --ignored
//! ```

mod common;

use common::{Sandbox, shown};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The only task owns `src/parser.rs`.
const PLAN: &str = r#"version = 1
title = "Report where an error is"
[[task]]
id = "T1"
title = "Carry the line"
kind = "docs"
owns = ["src/parser.rs"]
depends = []
verify = ["docs"]
"#;

/// Names that appear nowhere by chance.
const MEMORY: &str = "quiet-archive";
const MEMBER: &str = "tall-lantern";

struct World {
    s: Sandbox,
    forge: PathBuf,
    path: OsString,
}

impl World {
    fn new() -> Self {
        let forge = std::env::var_os("FORGE_BIN").map(PathBuf::from).expect(
            "these tests run a real FORGE: set FORGE_BIN to the absolute path of FORGE 0.5.1 or \
             later",
        );
        assert!(
            forge.is_absolute() && forge.is_file(),
            "FORGE_BIN is not the absolute path of a program: {}",
            forge.display()
        );
        // The built program comes first, before one that the user has installed.
        let built = Path::new(env!("CARGO_BIN_EXE_forge-memory"));
        let mut path = vec![built.parent().unwrap().to_owned()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        Self {
            s: Sandbox::new(),
            forge,
            path: std::env::join_paths(path).unwrap(),
        }
    }

    /// A world with a project that is a member of a memory and gets its notes.
    fn with_member() -> (Self, PathBuf) {
        let w = Self::new();
        let project = w.project("app");
        w.forge(&project, &["memory", "init", MEMORY, "--apply"]);
        w.join(&project, &[]);
        (w, project)
    }

    /// A project with the file that the task in [`PLAN`] owns.
    fn project(&self, name: &str) -> PathBuf {
        let dir = self.s.project(name);
        self.s.commit(&dir, "src/parser.rs", "// one\n");
        dir
    }

    /// Join the memory and register it with the lines that `join` prints for a
    /// person.
    fn join(&self, project: &Path, more: &[&str]) {
        let args = ["memory", "join", MEMORY, "--as", MEMBER, "--apply"];
        let text = self.forge(project, &[&args, more].concat());
        let start = text.find("[context.").expect("no lines for FORGE");
        fs::write(self.s.home.join(".forge/plugins.toml"), &text[start..]).unwrap();
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = self.s.command(&self.forge, dir);
        cmd.args(args).env("PATH", &self.path);
        cmd
    }

    fn run(&self, dir: &Path, args: &[&str]) -> Output {
        self.command(dir, args).output().unwrap()
    }

    /// The text of a command that succeeds.
    fn forge(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.run(dir, args);
        assert!(out.status.success(), "{args:?}: {}", shown(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The object of a command that succeeds.
    fn json(&self, dir: &Path, args: &[&str]) -> Value {
        let text = self.forge(dir, &[args, &["--json"]].concat());
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{args:?}: {e}: {text}"))
    }

    /// The object of a command that exits with 1.
    fn fails(&self, dir: &Path, args: &[&str]) -> Value {
        let out = self.run(dir, &[args, &["--json"]].concat());
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", shown(&out));
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    /// Put a name on the deny list. FORGE reads it from standard input.
    fn deny(&self, dir: &Path, name: &str, more: &[&str]) {
        let mut cmd = self.command(dir, &[&["secrets", "add"], more].concat());
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        // The end of this statement closes the pipe, which ends the list.
        writeln!(child.stdin.take().unwrap(), "{name}").unwrap();
        assert!(child.wait().unwrap().success());
    }

    fn add(&self, project: &Path, text: &str, more: &[&str]) -> Value {
        let args = ["memory", "add", "--kind", "gotcha", "--text", text];
        self.json(project, &[&args, more, &["--apply"]].concat())
    }

    /// The notes of `list`, in its order.
    fn listed(&self, project: &Path, more: &[&str]) -> Vec<Value> {
        let list = self.json(project, &[&["memory", "list"], more].concat());
        let entries = list["entries"].as_array().unwrap();
        entries.iter().map(|one| one["note"].clone()).collect()
    }

    /// Approve a session with [`PLAN`] and hand its task out. Returns the
    /// checkout of the session and the request for an implementer.
    fn session(&self, project: &Path) -> (PathBuf, Value) {
        let name = project.file_name().unwrap().to_str().unwrap();
        let dir = self.s.root.join(format!("{name}-session"));
        let branch = ["worktree", "add", "-q", "-b", "forge/demo/session"];
        let place = [dir.to_str().unwrap(), "HEAD"];
        self.s.git(project, &[&branch[..], &place].concat());
        self.forge(&dir, &["init", "demo"]);
        fs::write(dir.join(".forge/sessions/demo/plan.toml"), PLAN).unwrap();
        let checked = self.json(&dir, &["validate", "demo"]);
        let digest = checked["digest"].as_str().unwrap();
        self.forge(&dir, &["plan", "demo"]);
        let approve = ["approve", "demo", "--by", "owner", "--digest", digest];
        self.forge(&dir, &approve);
        self.s.git(&dir, &["add", "-A"]);
        self.s.git(&dir, &["commit", "-q", "-m", "approve"]);
        let request = self.execute(&dir, &[]);
        assert_eq!(request["request"], "implement", "{request}");
        (dir, request)
    }

    /// The one request that `execute` has next.
    fn execute(&self, session: &Path, more: &[&str]) -> Value {
        let args = ["execute", "demo", "--by", "worker", "--apply"];
        let answer = self.json(session, &[&args, more].concat());
        assert_eq!(answer["requests"].as_array().unwrap().len(), 1, "{answer}");
        answer["requests"][0].clone()
    }

    /// The same task as `forge handoff` hands it out.
    fn handoff(&self, session: &Path) -> Value {
        let args = ["handoff", "demo", "T1", "--role", "implementer"];
        self.json(session, &args)["tasks"][0].clone()
    }

    fn fingerprint(&self, project: &Path, note: &Value) -> String {
        let file = self.s.root.join("note.json");
        fs::write(&file, note.to_string()).unwrap();
        let args = ["plugins", "fingerprint", file.to_str().unwrap()];
        let answer = self.json(project, &args);
        answer["fingerprint"].as_str().unwrap().to_owned()
    }
}

/// Whether a packet has anything from a provider, an error included.
fn has_plugin_fields(packet: &Value) -> bool {
    let mut keys = packet.as_object().unwrap().keys();
    keys.any(|key| key.starts_with("plugin"))
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn forge_calls_the_memory_that_the_printed_lines_register() {
    let (w, project) = World::with_member();
    let check = w.json(&project, &["plugins", "--check"]);
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        check["checks"],
        json!([{"name": "notes", "ok": true, "version": version}])
    );
    assert_eq!(check["skipped"], json!([]));

    // Another project is none of its business.
    let other = w.project("other");
    let check = w.json(&other, &["plugins", "--check"]);
    assert_eq!(check["checks"], json!([]));

    // FORGE passes on where the command runs, the form of its output and the
    // exit code.
    let from = ["-C", project.to_str().unwrap(), "--json"];
    let text = w.forge(&other, &[&from[..], &["memory", "list"]].concat());
    let list: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (&list["memory"], &list["member"]),
        (&json!(MEMORY), &json!(MEMBER))
    );
    let error = w.fails(&project, &["memory", "init", MEMORY]);
    assert!(error["error"].as_str().unwrap().contains("already exists"));
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn what_the_secret_scan_finds_is_not_written() {
    let (w, project) = World::with_member();
    w.deny(&project, "blue-harbor", &[]);
    // The scan runs in the project, so a name passes that is allowed only there.
    w.deny(&project, "red-anchor", &["--except-here"]);
    let harmless = "Parse errors carry the line, also on red-anchor.";
    w.add(&project, harmless, &[]);
    let memory = w.s.memory_dir(MEMORY);
    let head = w.s.git(&memory, &["rev-parse", "HEAD"]);

    // Put together here, so that no scan finds them in this file.
    let random = "aB3dE5gH7jK9mN1p".repeat(3);
    let github = format!("ghp_{random}");
    // With both kinds of quotes in it, TOML escapes each double quote and each
    // backslash. FORGE does not see through that many: it passes such a file.
    let escaped = format!("''' \"\"\" token=\\\"{random}\\\"");
    for (text, secret, found) in [
        (&*format!("Use {github}."), &*random, "text (github-token)"),
        (&escaped, &random, "text (assigned-secret)"),
        ("It runs on Blue Harbor.", "Harbor", "text (private-name)"),
    ] {
        let args = ["memory", "add", "--kind", "fact", "--text", text];
        for args in [&args[..], &[&args[..], &["--apply"]].concat()] {
            let answer = w.fails(&project, args);
            let error = answer["error"].as_str().unwrap();
            assert!(error.contains(found), "{error}");
            assert!(!error.contains(secret), "{error}");
        }
    }
    assert_eq!(w.s.git(&memory, &["rev-parse", "HEAD"]), head);
    assert_eq!(w.s.git(&memory, &["status", "--porcelain"]), "");
    let notes = w.listed(&project, &[]);
    let texts: Vec<_> = notes.iter().map(|note| &note["text"]).collect();
    assert_eq!(texts, [harmless]);
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn a_packet_carries_the_notes_of_list_and_a_record_leads_back_to_them() {
    let (w, project) = World::with_member();
    // The closest note comes first, not the newest.
    let near = w.add(&project, "Tabs count as one column.", &["--path", "src"]);
    let everywhere = w.add(&project, "Lines count from 1.", &[]);
    let far = w.add(&project, "Examples are tested.", &["--path", "docs"]);

    let (session, request) = w.session(&project);
    let notes = &request["plugins"]["notes"];
    assert_eq!(*notes, json!([near["note"], everywhere["note"]]));
    assert_eq!(w.handoff(&session)["plugins"], request["plugins"]);
    // An agent sees the same in the checkout of its task.
    let worktree = PathBuf::from(request["worktree"].as_str().unwrap());
    let listed = json!(w.listed(&worktree, &["--path", "src/parser.rs"]));
    assert_eq!(listed, *notes);

    // Work goes on, and what the implementer was told gets into a commit.
    fs::write(worktree.join("src/parser.rs"), "// two\n").unwrap();
    let reply = w.s.root.join("reply.json");
    let done = json!({"request_id": request["request_id"], "result": "implemented"});
    fs::write(&reply, done.to_string()).unwrap();
    w.execute(&session, &["--reply", reply.to_str().unwrap()]);
    let history = w.s.git(&project, &["log", "--all", "-p", "--format=%B"]);
    let recorded = |note: &Value| history.contains(&w.fingerprint(&project, note));
    // The fingerprint depends on the order of the keys, which `==` ignores.
    for note in listed.as_array().unwrap() {
        assert!(recorded(note), "{note}");
    }
    assert!(!recorded(&far["note"]));

    // Nothing else of the memory is in the project, which may be public.
    for added in [&everywhere, &near, &far] {
        let address = &added["address"].as_str().unwrap()[..8];
        let text = added["note"]["text"].as_str().unwrap();
        for private in [MEMORY, MEMBER, address, text] {
            assert!(!history.contains(private), "{private}");
        }
    }
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn a_fork_with_a_marker_gets_the_notes_and_its_origin_does_not() {
    let w = World::new();
    let origin = w.project("origin");
    let fork = w.s.root.join("fork");
    let (from, to) = (origin.to_str().unwrap(), fork.to_str().unwrap());
    w.s.git(&w.s.root, &["clone", "-q", from, to]);
    w.s.commit(&fork, "own.md", "Only the fork has this.");
    w.forge(&fork, &["memory", "init", MEMORY, "--apply"]);
    w.join(&fork, &["--marker", "HEAD"]);
    let added = w.add(&fork, "Only the fork knows this.", &[]);

    let (session, request) = w.session(&fork);
    let expected = json!({"notes": [added["note"]]});
    assert_eq!(request["plugins"], expected);
    assert_eq!(w.handoff(&session)["plugins"], expected);

    // FORGE knows a project by its root commits and asks for the origin too.
    let check = w.json(&origin, &["plugins", "--check"]);
    assert_eq!(check["checks"][0]["ok"], true, "{check}");
    let (session, request) = w.session(&origin);
    assert!(!has_plugin_fields(&request), "{request}");
    let row = w.handoff(&session);
    assert!(!has_plugin_fields(&row), "{row}");
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn a_damaged_memory_waits_in_the_inbox_until_it_is_repaired() {
    let (w, project) = World::with_member();
    w.add(&project, "Lines count from 1.", &[]);
    let memory = w.s.memory_dir(MEMORY);
    let entry = w.s.git(&memory, &["ls-files", "entries"]);
    w.s.commit(&memory, &entry, "text = \"Someone was here.\"\n");

    let check = w.fails(&project, &["plugins", "--check"]);
    assert_eq!(check["checks"][0]["ok"], false, "{check}");
    let inbox = w.json(&project, &["inbox"]);
    let items = inbox["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{inbox}");
    assert_eq!(items[0]["kind"], "plugin");
    assert_eq!(items[0]["provider"], "notes");
    // FORGE cuts the line. The way out has to be in what is left.
    let text = w.forge(&project, &["inbox"]);
    let line = text.lines().next().unwrap();
    assert!(line.contains("damaged memory"), "{text}");
    assert!(line.contains("`forge memory verify`"), "{text}");
    let verify = w.fails(&project, &["memory", "verify"]);
    assert_eq!(verify["memories"][0]["damage"][0]["file"], json!(entry));

    w.s.git(&memory, &["revert", "--no-edit", "HEAD"]);
    w.json(&project, &["plugins", "--check"]);
    assert_eq!(w.json(&project, &["inbox"])["items"], json!([]));
}

#[test]
#[ignore = "needs a real FORGE in FORGE_BIN"]
fn the_skill_lies_beside_forges_own_in_every_harness() {
    let w = World::new();
    let dir = &w.s.root;
    let preview = w.json(dir, &["install", "--global", "--all", "--dry-run"]);
    let forges = skills(&preview["adapters"], "forge-workflow");
    // All that FORGE knows, so a harness that is new there is missed here.
    let harnesses: Vec<_> = forges.keys().map(String::as_str).collect();
    let skill = [&["memory", "skill"], &harnesses[..]].concat();
    let preview = w.json(dir, &skill);
    assert_eq!(skills(&preview["files"], "forge-memory"), forges);

    w.forge(dir, &["install", "--global", "--all"]);
    w.forge(dir, &[&skill[..], &["--apply"]].concat());
    // Each accepts the files of the other and still has its own.
    let check = w.json(dir, &["install", "--global", "--check"]);
    assert_eq!(check["status"], "ready", "{check}");
    assert_eq!(skills(&check["adapters"], "forge-workflow"), forges);
    let check = w.json(dir, &["memory", "skill", "--check"]);
    assert_eq!(skills(&check["files"], "forge-memory"), forges);

    // Both tell agents to run the same FORGE.
    for folder in forges.values() {
        let read = |name: &str| fs::read_to_string(folder.join(name).join("SKILL.md")).unwrap();
        let (own, forges) = (read("forge-memory"), read("forge-workflow"));
        let mut commands = own
            .lines()
            .filter_map(|line| line.split_once(" memory list "));
        let (program, _) = commands.next().unwrap();
        assert!(program.starts_with("'/"), "{program}");
        assert!(forges.contains(&format!("`{program}`")), "{program}");
    }
}

/// The skills folder of each harness in which one of these files is the skill
/// `name`.
fn skills(files: &Value, name: &str) -> BTreeMap<String, PathBuf> {
    let files = files.as_array().unwrap().iter();
    let folders = files.filter_map(|file| {
        let path = Path::new(file["path"].as_str().unwrap());
        let folder = path.parent()?;
        let harness = file["harness"].as_str().unwrap().to_owned();
        (path.ends_with("SKILL.md") && folder.ends_with(name))
            .then(|| (harness, folder.parent().unwrap().to_owned()))
    });
    folders.collect()
}
