//! `init`, `join`, `add` and `retract`, with a small stand-in for FORGE.
#![cfg(unix)]

mod common;

use common::{Sandbox, fact, record, retraction, shown};
use forge_memory::entry::{Address, Content, Record};
use forge_memory::store::MAX_RECORDS;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// What the stand-in takes for a secret.
const SECRET: &str = "hunter2";
const PREVIEW: &str = "Nothing was written. Repeat the command with --apply.";

/// Answers `secrets check --file FILE --json` as FORGE does, and notes what it
/// was given. `during` runs in the middle of the scan; `answer` replaces what it
/// prints, and `code` the exit code.
const STAND_IN: &str = r#"#!/bin/sh
here=$(dirname "$0")
[ "$#" = 5 ] && [ "$1 $2 $3 $5" = "secrets check --file --json" ] || exit 2
seen="$here/seen/$$"
mkdir -p "$seen"
pwd > "$seen/dir"
ls -A "$TMPDIR" > "$seen/tmp"
cat "$4" > "$seen/text"
echo "what FORGE says about hunter2" >&2
if [ -f "$here/during" ]; then sh "$here/during" > /dev/null 2>&1; fi
if [ -f "$here/answer" ]; then cat "$here/answer"; exit "$(cat "$here/code")"; fi
found=$(awk -v file="$4" 'index($0, "hunter2") {
    printf "%s{\"place\":\"%s:%d\",\"rule\":\"test-secret\"}", sep, file, NR; sep = ","
}' "$seen/text")
echo "{\"findings\":[$found],\"excepted\":[],\"unscanned\":[]}"
[ -z "$found" ]
"#;

struct World {
    s: Sandbox,
    /// The folder of the stand-in, which is called `forge`.
    tools: PathBuf,
    /// Where the program puts its temporary files.
    tmp: PathBuf,
}

/// Every file below a folder with its content, and every link with its target.
type Files = BTreeMap<PathBuf, Vec<u8>>;

impl World {
    fn new() -> Self {
        let s = Sandbox::new();
        let (tools, tmp) = (s.root.join("tools"), s.root.join("tmp"));
        fs::create_dir(&tools).unwrap();
        fs::create_dir(&tmp).unwrap();
        script(&tools.join("forge"), STAND_IN);
        Self { s, tools, tmp }
    }

    /// A world with the project `app`, which is a member of the memory `private`.
    fn with_app() -> (Self, PathBuf) {
        let w = Self::new();
        let app = w.s.project("app");
        w.s.new_memory("private");
        w.s.new_member("private", "app", &app, None);
        (w, app)
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = self.s.memory(dir, args);
        cmd.env("FORGE_BIN", self.tools.join("forge"))
            .env("TMPDIR", &self.tmp);
        cmd
    }

    /// Everything outside of `tools`, without the empty lock files.
    fn files(&self) -> Files {
        let mut files = Files::new();
        collect(&self.s.root, &mut files);
        files.retain(|path, _| {
            !path.starts_with(&self.tools) && !path.ends_with(".git/forge-memory.lock")
        });
        files
    }

    /// The object of a command that succeeds.
    fn ok(&self, dir: &Path, args: &[&str]) -> Value {
        let out = self.command(dir, args).arg("--json").output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", shown(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// The text of a command that succeeds.
    fn text(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.command(dir, args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", shown(&out));
        assert!(out.stderr.is_empty(), "{}", shown(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    /// Object and text of a command without `--apply`. It changes nothing.
    fn preview(&self, dir: &Path, args: &[&str]) -> (Value, String) {
        let before = self.files();
        let (value, text) = (self.ok(dir, args), self.text(dir, args));
        assert_eq!(value["applied"], false);
        assert_eq!(text.lines().last(), Some(PREVIEW), "{text}");
        assert!(self.files() == before, "{args:?} changed something");
        (value, text)
    }

    /// The error of a command. It changes nothing either, with `--apply` or not.
    fn refused(&self, dir: &Path, args: &[&str]) -> String {
        let preview = self.fails(&mut self.command(dir, args));
        let applied = self.fails(self.command(dir, args).arg("--apply"));
        assert_eq!(preview, applied);
        applied
    }

    fn fails(&self, cmd: &mut Command) -> String {
        let before = self.files();
        let error = error(&cmd.arg("--json").output().unwrap());
        assert!(self.files() == before, "{cmd:?} changed something");
        error
    }

    /// The texts that the stand-in was given, with the folder it ran in.
    fn seen(&self) -> BTreeSet<(PathBuf, String)> {
        let Ok(runs) = fs::read_dir(self.tools.join("seen")) else {
            return BTreeSet::new();
        };
        runs.map(|run| {
            let run = run.unwrap().path();
            let read = |name: &str| fs::read_to_string(run.join(name)).unwrap();
            assert_eq!(read("tmp"), "", "a text lay in a file with a name");
            (read("dir").trim_end().into(), read("text"))
        })
        .collect()
    }

    /// Replace what the stand-in answers.
    fn answers(&self, code: i32, answer: &str) {
        fs::write(self.tools.join("answer"), answer).unwrap();
        fs::write(self.tools.join("code"), code.to_string()).unwrap();
    }

    /// Take back the last commit of this memory. It comes again in the middle of
    /// the next scan, as if someone else had written it just then.
    fn comes_during_the_scan(&self, memory: &str) {
        let dir = self.s.memory_dir(memory);
        self.s.git(&dir, &["branch", "later"]);
        self.s.git(&dir, &["reset", "-q", "--hard", "HEAD~1"]);
        let during = format!("git -C '{}' merge -q --ff-only later", dir.display());
        fs::write(self.tools.join("during"), during).unwrap();
    }

    fn log(&self, memory: &str) -> Vec<String> {
        let dir = self.s.memory_dir(memory);
        let log = self.s.git(&dir, &["log", "--format=%B%x00"]);
        let messages = log.split('\0').map(str::trim);
        messages
            .filter(|one| !one.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The file at `HEAD` of a memory.
    fn committed(&self, memory: &str, path: &str) -> String {
        let args = ["cat-file", "blob", &format!("HEAD:{path}")];
        let dir = self.s.memory_dir(memory);
        let out = self.s.command("git", &dir).args(args).output().unwrap();
        assert!(out.status.success(), "{path}: {}", shown(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn head(&self, dir: &Path) -> String {
        self.s.git(dir, &["rev-parse", "HEAD"])
    }

    fn root(&self, dir: &Path) -> String {
        self.s.git(dir, &["rev-list", "--max-parents=0", "HEAD"])
    }

    /// A clone of a project with a commit of its own. Returns that too.
    fn fork(&self, origin: &Path, name: &str) -> (PathBuf, String) {
        let fork = self.s.root.join(name);
        let (from, to) = (origin.to_str().unwrap(), fork.to_str().unwrap());
        self.s.git(&self.s.root, &["clone", "-q", from, to]);
        let own = self.s.commit(&fork, "own.md", name);
        (fork, own)
    }

    /// Merge the history of another project.
    fn merge(&self, into: &Path, from: &Path) {
        let from = from.to_str().unwrap();
        self.s.git(into, &["fetch", "-q", from, "HEAD"]);
        let args = ["merge", "-q", "--allow-unrelated-histories", "-m", "merge"];
        let args = [&args[..], &["-X", "ours", "FETCH_HEAD"]].concat();
        self.s.git(into, &args);
    }
}

fn script(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn collect(dir: &Path, files: &mut Files) {
    for item in fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        let kind = path.symlink_metadata().unwrap().file_type();
        if kind.is_dir() {
            collect(&path, files);
        } else if kind.is_symlink() {
            let target = fs::read_link(&path).unwrap();
            files.insert(path, target.into_os_string().into_encoded_bytes());
        } else {
            let content = fs::read(&path).unwrap();
            files.insert(path, content);
        }
    }
}

/// The error in the object of a command that failed.
fn error(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{}", shown(out));
    assert!(out.stderr.is_empty(), "{}", shown(out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    let error = value["error"].as_str().unwrap_or_else(|| panic!("{value}"));
    assert!(!error.contains('\n'), "{error}");
    error.to_owned()
}

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

/// `error` contains `part`, or the test ends.
#[track_caller]
fn says(error: &str, part: &str) {
    assert!(error.contains(part), "{error}");
}

/// `text` contains all parts, one after the other.
#[track_caller]
fn in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let found = rest.split_once(part);
        rest = found
            .unwrap_or_else(|| panic!("{part:?} is not there: {text}"))
            .1;
    }
}

/// What `join` says when a project leaves its member.
fn until_now(member: &str, memory: &str) -> String {
    format!(
        "Until now this project was member {member} of memory {memory}; it no longer gets those \
         notes."
    )
}

fn say<'a>(text: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    [&["add", "--kind", "fact", "--text", text], more].concat()
}

/// Settings for Git from outside, such as those of the user.
fn git_config(cmd: &mut Command, settings: &[(&str, &str)]) {
    cmd.env("GIT_CONFIG_COUNT", settings.len().to_string());
    for (n, (key, value)) in settings.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{n}"), key)
            .env(format!("GIT_CONFIG_VALUE_{n}"), value);
    }
}

const NO_SIGNATURE: [(&str, &str); 2] = [("commit.gpgsign", "true"), ("gpg.program", "false")];

// init

#[test]
fn init_makes_a_sound_memory_without_forge() {
    let w = World::new();
    let dir = w.s.memory_dir("private");
    let expected = json!({"applied": false, "memory": "private", "path": dir});
    let (value, text) = w.preview(&w.s.root, &["init", "private"]);
    assert_eq!(value, expected);
    says(&text, dir.to_str().unwrap());

    let mut cmd = w.s.memory(&w.s.root, &["init", "private", "--apply"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", shown(&out));
    assert!(!shown(&out).contains(PREVIEW));
    assert_eq!(w.log("private"), ["memory: init"]);
    assert_eq!(w.committed("private", "memory.toml"), "version = 1\n");
    assert_eq!(w.committed("private", ".gitattributes"), "* -text\n");
    assert_eq!(w.s.git(&dir, &["status", "--porcelain"]), "");
    let others = fs::read_dir(dir.parent().unwrap()).unwrap().count();
    assert_eq!(others, 1, "something else is left in the folder");
    // Nothing is damaged: a project can join.
    let app = w.s.project("app");
    w.ok(&app, &["join", "private", "--as", "app", "--apply"]);
}

#[test]
fn init_leaves_alone_what_is_there() {
    let w = World::new();
    fs::create_dir_all(w.s.memory_dir("folder")).unwrap();
    fs::write(w.s.memory_dir("folder").join("mine"), "x").unwrap();
    fs::write(w.s.memory_dir("file"), "x").unwrap();
    symlink("nowhere", w.s.memory_dir("link")).unwrap();
    for name in ["folder", "file", "link"] {
        says(&w.refused(&w.s.root, &["init", name]), "already exists");
    }
    for name in ["", "../up", ".hidden", "a b", "a/b"] {
        says(&w.refused(&w.s.root, &["init", name]), "the memory's name");
    }
}

#[test]
fn init_that_fails_leaves_nothing_behind() {
    let w = World::new();
    w.s.new_memory("other");
    let mut cmd = w.command(&w.s.root, &["init", "private", "--apply"]);
    git_config(&mut cmd, &NO_SIGNATURE);
    says(&w.fails(&mut cmd), "git commit");
    let left = fs::read_dir(w.s.home.join(".forge/memory")).unwrap();
    let left: Vec<_> = left.map(|item| item.unwrap().file_name()).collect();
    assert_eq!(left, ["other"]);
}

#[test]
fn a_new_memory_is_in_nobodys_way_before_it_is_complete() {
    let (w, app) = World::with_app();
    let hooks = w.s.root.join("hooks");
    fs::create_dir(&hooks).unwrap();
    // The hook runs where the commit could wait for a passphrase.
    let args = "add --kind fact --text x";
    let hook = format!(
        "#!/bin/sh\nunset GIT_DIR GIT_INDEX_FILE GIT_CONFIG_COUNT\ncd '{}' && '{}' {args} > '{}'\n",
        app.display(),
        env!("CARGO_BIN_EXE_forge-memory"),
        w.tools.join("said").display()
    );
    script(&hooks.join("pre-commit"), &hook);
    let mut cmd = w.command(&w.s.root, &["init", "second", "--apply"]);
    git_config(&mut cmd, &[("core.hooksPath", hooks.to_str().unwrap())]);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", shown(&out));
    says(
        &fs::read_to_string(w.tools.join("said")).unwrap(),
        "member app of memory private",
    );
}

// join

#[test]
fn join_shows_the_member_and_then_writes_it() {
    let w = World::new();
    let app = w.s.project("app");
    w.s.new_memory("private");
    let root = w.root(&app);
    let program = Path::new(env!("CARGO_BIN_EXE_forge-memory"))
        .canonicalize()
        .unwrap();
    let registry = format!(
        "[context.notes]\ncommand = [\"{}\", \"context\", \"private\"]\nrepos = [\"{root}\"]\n",
        program.display()
    );

    let args = ["join", "private", "--as", "app"];
    let (value, text) = w.preview(&app, &args);
    let mut expected = json!({
        "applied": false,
        "memory": "private",
        "member": "app",
        "roots": [root],
        "marker": null,
        "registry": registry,
    });
    assert_eq!(value, expected);
    assert_eq!(keys(&value), keys(&expected));
    for part in [
        &format!("{} joins memory private", app.display()),
        "new member app",
        root.as_str(),
        "Every clone and fork with these roots gets the notes of app.",
        "~/.forge/plugins.toml",
        "only add the missing roots to its `repos`",
        &registry,
    ] {
        says(&text, part);
    }

    expected["applied"] = json!(true);
    fs::create_dir(app.join("below")).unwrap();
    let below = app.join("below");
    assert_eq!(w.ok(&below, &[&args[..], &["--apply"]].concat()), expected);
    assert_eq!(w.log("private")[0], "memory: join");
    let file = w.committed("private", "members/app.toml");
    assert_eq!(file, format!("roots = [\"{root}\"]\n"));
    // The name is only in the path, so it is scanned besides the file.
    let text = format!("{file}app\n");
    assert_eq!(w.seen(), [(app.clone(), text)].into());
    assert!(!w.s.home.join(".forge/plugins.toml").exists());
    w.preview(&app, &say("One.", &[]));
}

#[test]
fn joining_again_without_a_change_shows_the_lines_for_forge() {
    let (w, app) = World::with_app();
    let args = ["join", "private", "--as", "app"];
    says(&w.preview(&app, &args).1, "nothing changes");
    let before = w.files();
    let value = w.ok(&app, &[&args[..], &["--apply"]].concat());
    says(value["registry"].as_str().unwrap(), "[context.notes]");
    assert!(w.files() == before);
}

/// `join` by a copy of the program at another path.
fn join_by(w: &World, program: &Path, dir: &Path, more: &[&str]) -> Output {
    let mut cmd = w.s.command(program, dir);
    cmd.args(["join", "private", "--as", "app"])
        .args(more)
        .env("FORGE_BIN", w.tools.join("forge"))
        .env("TMPDIR", &w.tmp);
    cmd.output().unwrap()
}

/// A copy of the program in a new folder with this name.
fn program_in(w: &World, folder: &str) -> PathBuf {
    let dir = w.s.root.join(folder);
    fs::create_dir(&dir).unwrap();
    let program = dir.join("program");
    fs::copy(env!("CARGO_BIN_EXE_forge-memory"), &program).unwrap();
    program
}

#[test]
fn the_lines_for_forge_are_right_for_odd_paths_and_name_the_real_program() {
    let (w, app) = World::with_app();
    let real = program_in(&w, "it's \"odd\" \\ [x] = é '''#");
    let link = w.s.root.join("link");
    symlink(&real, &link).unwrap();
    for program in [&real, &link] {
        let out = join_by(&w, program, &app, &["--json"]);
        assert!(out.status.success(), "{}", shown(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let lines = value["registry"].as_str().unwrap();
        let registry: toml::Table = toml::from_str(lines).unwrap();
        let provider = &registry["context"]["notes"];
        let command = provider["command"].as_array().unwrap();
        let command: Vec<_> = command.iter().map(|part| part.as_str().unwrap()).collect();
        assert_eq!(command, [real.to_str().unwrap(), "context", "private"]);
        assert_eq!(provider["repos"][0].as_str(), Some(&*w.root(&app)));
        // The text is what people copy.
        let out = join_by(&w, program, &app, &[]);
        says(&String::from_utf8(out.stdout).unwrap(), lines);
    }
}

#[test]
fn a_program_path_that_cannot_be_shown_is_refused() {
    // Escaped, it would be wrong in the lines for FORGE. As it is, it could
    // steer the terminal.
    let w = World::new();
    let app = w.s.project("app");
    w.s.new_memory("private");
    for folder in ["a\u{1b}[31mb", "a\nb", "a\u{202e}b", "a\u{9b}b"] {
        let program = program_in(&w, folder);
        let before = w.files();
        for more in [&["--json"][..], &["--json", "--apply"]] {
            let error = error(&join_by(&w, &program, &app, more));
            says(&error, "cannot be shown as it is");
            assert!(!error.contains(folder), "{error}");
        }
        assert!(w.files() == before);
    }
}

#[test]
fn joining_again_after_a_merge_adds_the_new_root() {
    let (w, app) = World::with_app();
    let lib = w.s.project("lib");
    let before = w.head(&app);
    w.merge(&app, &lib);
    let args = ["join", "private", "--as", "app"];
    let (value, text) = w.preview(&app, &args);
    let mut roots = [w.root(&lib), value["roots"][0].as_str().unwrap().into()];
    roots[1] = w.s.git(&app, &["rev-list", "--max-parents=0", &before]);
    says(&text, &format!("root {}, new", roots[0]));
    assert!(!text.contains(&format!("root {}, new", roots[1])));
    says(
        &text,
        "Checkouts without what is new here no longer get the notes of app.",
    );
    roots.sort();
    assert_eq!(value["roots"], json!(roots));
    w.ok(&app, &[&args[..], &["--apply"]].concat());

    // A branch from before the merge would take the root away again.
    w.s.git(&app, &["switch", "-q", "-c", "old", &before]);
    let error = w.refused(&app, &args);
    says(&error, "not in this history");
    says(&error, "such as a fork or its origin, choose another name");
}

#[test]
fn join_refuses_what_is_not_this_project() {
    let (w, app) = World::with_app();
    let other = w.s.project("other");
    let join = |dir: &Path, args: &[&str]| w.refused(dir, &[&["join"], args].concat());
    says(
        &join(&other, &["private", "--as", "app"]),
        "a root commit that is not in this history",
    );
    let error = join(&other, &["private", "--as", "App"]);
    says(&error, "capital letters");
    says(&error, "never for a fork or its origin");
    says(
        &join(&other, &["private", "--as", "../app"]),
        "the member's name",
    );
    says(
        &join(&other, &["unknown", "--as", "app"]),
        "no memory with this name",
    );
    says(
        &join(&w.s.root, &["private", "--as", "app"]),
        "not in a Git checkout",
    );
    let empty = w.s.root.join("empty");
    w.s.git(&w.s.root, &["init", "-q", empty.to_str().unwrap()]);
    says(
        &join(&empty, &["private", "--as", "empty"]),
        "no commit yet",
    );

    w.s.commit(&app, "more.md", "x");
    let (url, cut) = (format!("file://{}", app.display()), w.s.root.join("cut"));
    let args = ["clone", "-q", "--depth", "1", &url, cut.to_str().unwrap()];
    w.s.git(&w.s.root, &args);
    says(
        &join(&cut, &["private", "--as", "app"]),
        "--unshallow REMOTE`",
    );
    says(&w.refused(&cut, &say("One.", &[])), "is cut off");

    w.s.commit(&w.s.memory_dir("private"), "entries/odd", "x");
    says(&join(&other, &["private", "--as", "other"]), "is damaged");
}

#[test]
fn a_tie_is_refused_before_it_is_written() {
    let (w, app) = World::with_app();
    w.s.new_memory("second");
    for args in [
        ["join", "private", "--as", "twin"],
        ["join", "second", "--as", "app"],
    ] {
        says(&w.refused(&app, &args), "not certain which member");
    }
}

#[test]
fn a_fork_joins_with_a_marker_and_its_origin_stays_apart() {
    let (w, app) = World::with_app();
    let (fork, own) = w.fork(&app, "fork");
    let args = ["join", "private", "--as", "fork"];
    says(&w.refused(&fork, &args), "`--marker`");

    let args = [&args[..], &["--marker", "HEAD"]].concat();
    let (value, text) = w.preview(&fork, &args);
    assert_eq!(value["marker"], json!(own));
    says(&text, &format!("marker {own}\n"));
    says(&text, "If the origin has it too, it passes for fork.");
    says(&text, "After a rebase on the origin, join again");
    says(&text, &until_now("app", "private"));
    assert!(!text.contains("with these roots gets"));
    w.ok(&fork, &[&args[..], &["--apply"]].concat());
    let file = w.committed("private", "members/fork.toml");
    says(&file, &format!("marker = \"{own}\"\n"));
    assert_eq!(w.preview(&fork, &say("One.", &[])).0["member"], "fork");
    assert_eq!(w.preview(&app, &say("One.", &[])).0["member"], "app");

    // Under the name of its origin it must not get the advice to take that place.
    let text = w.preview(&app, &["join", "private", "--as", "app"]).1;
    says(&text, "join under a name of its own, with --marker");
    let args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    // The rest of this error is about joining again in another way.
    says(
        &w.refused(&fork, &args),
        "this project is already member fork of memory private; if that is its own member, there \
         is nothing to do; if that is another project,",
    );
    let (second, _) = w.fork(&app, "second");
    let text = w.preview(&second, &args).1;
    says(&text, "If app is another project, such as the origin");
}

#[test]
fn a_member_that_another_marker_beats_is_refused_without_bad_advice() {
    let (w, app) = World::with_app();
    let (fork, own) = w.fork(&app, "fork");
    w.s.new_member("private", "fork", &fork, Some(&own));
    let args = ["join", "private", "--as", "again"];
    let error = w.refused(&fork, &args);
    says(&error, "would still be member fork of memory private");
    says(&error, "if that is its own member, there is nothing to do");
    says(&error, "never join under the name of another project");

    // For the origin of a fork the advice leads to two members that stay apart.
    let w = World::new();
    let app = w.s.project("app");
    w.s.new_memory("private");
    let (fork, own) = w.fork(&app, "fork");
    w.s.new_member("private", "fork", &fork, Some(&own));
    w.s.git(&app, &["pull", "-q", "--ff-only", "../fork", "HEAD"]);
    let args = ["join", "private", "--as", "app", "--apply"];
    let error = w.fails(&mut w.command(&app, &args));
    says(&error, "would still be member fork of memory private");
    says(&error, "join the fork again from its own checkout");
    w.s.commit(&fork, "own.md", "later");
    let again = ["join", "private", "--as", "fork", "--marker", "HEAD"];
    w.ok(&fork, &[&again[..], &["--apply"]].concat());
    w.ok(&app, &args);
    assert_eq!(w.preview(&fork, &say("One.", &[])).0["member"], "fork");
    assert_eq!(w.preview(&app, &say("One.", &[])).0["member"], "app");
}

#[test]
fn a_project_that_leaves_its_member_is_told_so() {
    let args = |memory: &'static str, member: &'static str| ["join", memory, "--as", member];
    let applied = |w: &World, dir: &Path, args: &[&str]| {
        let line = until_now("app", "private");
        says(&w.preview(dir, args).1, &line);
        says(&w.text(dir, &[args, &["--apply"]].concat()), &line);
    };

    // A slip of the pen after a merge makes a new member that wins.
    let (w, app) = World::with_app();
    w.merge(&app, &w.s.project("lib"));
    let text = w.preview(&app, &args("private", "app")).1;
    assert!(!text.contains("Until now"), "{text}");
    applied(&w, &app, &args("private", "ap"));

    // The same name in another memory is another member.
    let (w, app) = World::with_app();
    w.s.new_memory("second");
    w.s.commit(&app, "own.md", "x");
    let marked = [&args("second", "app")[..], &["--marker", "HEAD"]].concat();
    applied(&w, &app, &marked);

    // A project that nothing knows leaves nothing.
    let text = w.preview(&w.s.project("new"), &args("private", "new")).1;
    assert!(!text.contains("Until now"), "{text}");
}

#[test]
fn joining_is_the_way_out_when_the_member_is_not_certain() {
    let (w, app) = World::with_app();
    let lib = w.s.project("lib");
    let marker = w.s.commit(&lib, "own.md", "x");
    w.s.new_member("private", "lib", &lib, Some(&marker));
    w.merge(&app, &lib);
    says(
        &w.refused(&app, &say("One.", &[])),
        "not certain which member",
    );
    let args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    let text = w.preview(&app, &args).1;
    assert!(!text.contains("Until now"), "{text}");
    w.ok(&app, &[&args[..], &["--apply"]].concat());
    assert_eq!(w.preview(&app, &say("One.", &[])).0["member"], "app");
}

#[test]
fn a_marker_has_to_be_a_commit_of_this_project() {
    let (w, app) = World::with_app();
    let (_, own) = w.fork(&app, "fork");
    let mut args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    says(&w.refused(&app, &args), "make one there if it has none yet");
    args[5] = &own;
    says(&w.refused(&app, &args), "is no commit in");
    w.s.git(&app, &["fetch", "-q", "../fork", "HEAD"]);
    says(&w.refused(&app, &args), "not in the history of HEAD");
}

#[test]
fn a_marker_is_kept_until_another_one_replaces_it() {
    let w = World::new();
    let origin = w.s.project("origin");
    w.s.new_memory("private");
    let (fork, first) = w.fork(&origin, "fork");
    w.s.new_member("private", "fork", &fork, Some(&first));
    let args = ["join", "private", "--as", "fork"];
    let (value, text) = w.preview(&fork, &args);
    assert_eq!(value["marker"], json!(first));
    says(&text, &format!("marker {first}, kept from before"));

    let second = w.s.commit(&fork, "more.md", "x");
    let marked = [&args[..], &["--marker", "HEAD"]].concat();
    let text = w.preview(&fork, &marked).1;
    says(&text, &format!("marker {second}, replaces {first}"));
    assert!(!text.contains("The earlier marker is not in this history"));

    // The origin does not have the marker.
    says(&w.refused(&origin, &args), "choose another name");
    w.s.commit(&origin, "news.md", "x");
    let text = w.preview(&origin, &marked).1;
    says(&text, "The earlier marker is not in this history");

    // After a rebase the fork does not have it either, and counts as its origin.
    // Whoever took that name now would write the fork's notes to the origin.
    w.s.new_member("private", "origin", &origin, None);
    w.s.git(&fork, &["pull", "-q", "--rebase", "../origin", "HEAD"]);
    assert_eq!(w.preview(&fork, &say("One.", &[])).0["member"], "origin");
    let error = w.refused(&fork, &args);
    says(&error, "join under the same name with `--marker`");
    assert!(!error.contains("member origin"), "{error}");
    let text = w.preview(&fork, &marked).1;
    says(&text, &until_now("origin", "private"));
    w.ok(&fork, &[&marked[..], &["--apply"]].concat());
    assert_eq!(w.preview(&fork, &say("One.", &[])).0["member"], "fork");
    assert_eq!(w.preview(&origin, &say("One.", &[])).0["member"], "origin");
}

#[test]
fn a_branch_without_the_marker_is_not_taken_for_another_project() {
    for origin_is_a_member in [false, true] {
        let w = World::new();
        let origin = w.s.project("origin");
        w.s.new_memory("private");
        let (fork, own) = w.fork(&origin, "fork");
        w.s.new_member("private", "fork", &fork, Some(&own));
        if origin_is_a_member {
            w.s.new_member("private", "origin", &origin, None);
        }
        // All that this branch has is in the origin too.
        let news = w.s.commit(&origin, "news.md", "x");
        w.s.git(&fork, &["fetch", "-q", "../origin", "HEAD"]);
        w.s.git(&fork, &["switch", "-q", "-c", "mirror", "FETCH_HEAD"]);

        // The harmless case comes first. A new name or a new marker from here
        // would give the notes of the fork to the origin.
        let args = ["join", "private", "--as", "fork"];
        let error = w.refused(&fork, &args);
        in_order(
            &error,
            &[
                &format!("marker {own} is not in this history"),
                "if only this branch lacks it, such as a mirror of the origin, join from another",
                "or a rebase has replaced it",
                "if this is another project",
            ],
        );
        let marked = [&args[..], &["--marker", "HEAD"]].concat();
        let (value, text) = w.preview(&fork, &marked);
        assert_eq!(value["marker"], json!(news));
        in_order(
            &text,
            &[
                "The earlier marker is not in this history.",
                "If only this branch lacks it, such as a mirror of the origin, join from another",
                "a commit of the origin, which would then pass for fork",
                "or a rebase has replaced it",
                "If fork is another project",
                "A branch that only mirrors the origin has no such commit",
            ],
        );

        w.s.git(&fork, &["switch", "-q", "main"]);
        says(&w.preview(&fork, &args).1, "nothing changes");
        assert_eq!(w.preview(&fork, &say("One.", &[])).0["member"], "fork");
    }
}

#[test]
fn a_marker_from_a_topic_branch_leaves_the_main_branch_behind() {
    let (w, app) = World::with_app();
    let (fork, shared) = w.fork(&app, "fork");
    let counts_as = |dir: &Path, branch: &str| {
        w.s.git(dir, &["switch", "-q", branch]);
        w.preview(dir, &say("One.", &[])).0["member"].clone()
    };
    w.s.git(&fork, &["switch", "-q", "-c", "topic"]);
    w.s.commit(&fork, "topic.md", "x");
    let args = ["join", "private", "--as", "fork"];
    let marked = [&args[..], &["--marker", "HEAD"]].concat();
    in_order(
        &w.text(&fork, &[&marked[..], &["--apply"]].concat()),
        &[
            "the marker must be a commit that all its branches have and the origin does not",
            "Branches without it do not get these notes and can count as the origin.",
        ],
    );
    assert_eq!(counts_as(&fork, "topic"), "fork");
    assert_eq!(counts_as(&fork, "main"), "app");

    // The way out is a marker that both branches have, and the texts name it.
    says(
        &w.refused(&fork, &args),
        "if it never came to the main branch, or a rebase has replaced it, join under the same \
         name with `--marker` and a commit that all its branches have",
    );
    let (value, text) = w.preview(&fork, &marked);
    assert_eq!(value["marker"], json!(shared));
    says(&text, "If it never came to the main branch");
    w.ok(&fork, &[&marked[..], &["--apply"]].concat());
    assert_eq!(counts_as(&fork, "main"), "fork");
    assert_eq!(counts_as(&fork, "topic"), "fork");
    assert_eq!(counts_as(&app, "main"), "app");
}

#[test]
fn an_unrelated_branch_is_not_taken_for_another_project() {
    let (w, app) = World::with_app();
    w.s.git(&app, &["switch", "-q", "--orphan", "pages"]);
    w.s.commit(&app, "index.html", "x");
    in_order(
        &w.refused(&app, &["join", "private", "--as", "app"]),
        &["if this is the same project, join from", "another one"],
    );
}

#[test]
fn a_marker_brings_a_project_back_from_a_wrong_name() {
    // No text says so: for a fork that types the name of its origin everything
    // looks the same, and the origin would lose its notes.
    let (w, app) = World::with_app();
    w.ok(&app, &say("One.", &["--apply"]));
    w.merge(&app, &w.s.project("lib"));
    w.ok(&app, &["join", "private", "--as", "ap", "--apply"]);
    let args = ["join", "private", "--as", "app"];
    let error = w.refused(&app, &args);
    says(&error, "already member ap of memory private");
    w.ok(
        &app,
        &[&args[..], &["--marker", "HEAD", "--apply"]].concat(),
    );
    says(&w.refused(&app, &say("One.", &[])), "already says this");
}

#[test]
fn a_member_that_gets_a_marker_leaves_the_others_behind() {
    let (w, app) = World::with_app();
    w.s.commit(&app, "more.md", "x");
    let args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    let text = w.preview(&app, &args).1;
    says(&text, &format!("marker {}, new\n", w.head(&app)));
    says(
        &text,
        "Checkouts without what is new here no longer get the notes of app.",
    );
}

// add

#[test]
fn add_shows_the_note_and_then_writes_it() {
    let (w, app) = World::with_app();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/parser"), "").unwrap();
    // The file has more backslashes than this, and they can hide a secret.
    let text = "Parse errors \u{202e}carry no line, not in \'\'\' and \\\" either.";
    let args = ["--path", "src/parser", "--session", "s1", "--task", "T3"];
    let args = say(text, &args);
    let (value, shown) = w.preview(&app, &args);
    let date = value["note"]["date"].clone();
    let mut expected = json!({
        "applied": false,
        "memory": "private",
        "member": "app",
        "address": null,
        "note": {"kind": "fact", "text": text, "paths": ["src/parser"], "date": date},
        "supersedes": [],
    });
    assert_eq!(value, expected);
    assert_eq!(keys(&value), keys(&expected));
    for part in [
        "member app of memory private",
        "fact about src/parser: Parse errors \\u{202e}carry no line, not in",
        "From session s1, task T3",
    ] {
        says(&shown, part);
    }
    assert!(!shown.contains("Check the spelling"));

    let value = w.ok(&app, &[&args[..], &["--apply"]].concat());
    let address = Address::parse(value["address"].as_str().unwrap()).unwrap();
    expected["applied"] = json!(true);
    expected["address"] = value["address"].clone();
    expected["note"]["date"] = value["note"]["date"].clone();
    assert_eq!(value, expected);
    let file = w.committed("private", &address.path());
    assert_eq!(Address::of(file.as_bytes()), address);
    let record = Record::parse(file.as_bytes()).unwrap();
    assert_eq!(record.note(), Some(value["note"].clone()));
    assert_eq!(record.member, "app");
    let entry = record.entry().unwrap();
    assert_eq!(entry.session.as_deref(), Some("s1"));
    assert_eq!(entry.task.as_deref(), Some("T3"));
    let message = format!("memory: add {}", address.short());
    assert_eq!(w.log("private")[0], message);
    // The very bytes that were committed have been scanned, in the project, and
    // the text as it was typed.
    assert!(!file.contains(text), "{file}");
    assert!(w.seen().contains(&(app, format!("{file}{text}\n"))));
}

#[test]
fn a_preview_says_how_many_characters_a_text_has_if_some_may_hide() {
    let (w, app) = World::with_app();
    let path = ["--path", "src/👩"];
    let args = say("One   👩.", &path);
    let shown = w.preview(&app, &args).1;
    let note = "about src/👩 [characters: 5]: One 👩. [characters: 8]";
    says(&shown, note);
    let value = w.ok(&app, &[&args[..], &["--apply"]].concat());
    let address = value["address"].as_str().unwrap();
    let args = ["retract", address, "--reason", "Gone 👩."];
    let shown = w.preview(&app, &args).1;
    says(&shown, note);
    says(&shown, "Reason: Gone 👩. [characters: 7]");
}

#[test]
fn a_path_that_does_not_exist_gets_a_hint() {
    let (w, app) = World::with_app();
    let hint = "Check the spelling: this checkout has no";
    // Also where the file system does not tell them apart.
    for path in ["src/parsr", "readme.md"] {
        let text = w.preview(&app, &say("One.", &["--path", path])).1;
        says(&text, &format!("{hint} {path}."));
    }
    let text = w.text(&app, &say("One.", &["--path", "src/parsr", "--apply"]));
    says(&text, hint);
}

#[test]
fn a_field_that_breaks_its_rule_is_refused() {
    let (w, app) = World::with_app();
    let refused = |more: &[&str]| w.refused(&app, &say("One.", more));
    says(&refused(&["--path", "src/"]), "`paths`, number 1: expected");
    // What `list` would not show and an agent would get.
    let hidden = "src/\u{e0159}\u{e0157}";
    says(
        &refused(&["--path", hidden]),
        "`paths`, number 1: character 5, ",
    );
    let error = w.refused(&app, &say(&format!("One.{hidden}"), &[]));
    says(&error, "`text`: character 9, U+E0159, is invisible");
    let error = w.refused(&app, &say("One\u{2003}two.", &[]));
    says(&error, "`text`: character 4, U+2003, is an unusual blank");
    says(
        &refused(&["--path", "a", "--path", "../b"]),
        "`paths`, number 2: expected",
    );
    says(&refused(&["--path", "a", "--path", "a"]), "again");
    says(&refused(&["--session", "a b"]), "`session`: expected");
    says(&w.refused(&app, &say("a\nb", &[])), "`text`: expected");
    says(&w.refused(&app, &say("", &[])), "`text`: expected");
}

#[test]
fn the_same_text_about_the_same_paths_is_refused() {
    let (w, app) = World::with_app();
    let [old] = w.s.new_records(
        "private",
        &[record("app", 1, fact("One.", &["a", "b"], &[]))],
    )[..] else {
        panic!()
    };
    let same = ["--path", "b", "--path", "a"];
    let error = w.refused(&app, &say("One.", &same));
    says(&error, &format!("entry {} already says this", old.short()));
    assert!(!error.contains("One."), "{error}");
    w.preview(&app, &say("One.", &["--path", "a"]));
    w.preview(&app, &say("Two.", &same));
    // It may replace the other one, for example to change the kind.
    let digits = old.to_string();
    let replaces = [&same[..], &["--supersedes", &digits]].concat();
    w.ok(&app, &say("One.", &[&replaces[..], &["--apply"]].concat()));
}

#[test]
fn a_replacement_names_current_entries_of_the_same_member() {
    let (w, app) = World::with_app();
    let lib = w.s.project("lib");
    w.s.new_member("private", "lib", &lib, None);
    let texts = [("app", "Old."), ("app", "Older."), ("lib", "Foreign.")];
    let records = texts.map(|(member, text)| record(member, 1, fact(text, &[], &[])));
    let addresses = w.s.new_records("private", &records);
    let [old, older, foreign] = addresses[..] else {
        panic!()
    };
    let full = older.to_string();
    let args = ["--supersedes", &old.to_string()[..8], "--supersedes", &full];
    let args = say("New.", &args);
    let (value, text) = w.preview(&app, &args);
    assert_eq!(value["supersedes"], json!([old.to_string(), full]));
    says(
        &text,
        &format!("{}  fact about the whole project: Old.", old.short()),
    );
    says(&text, "Older.");
    let value = w.ok(&app, &[&args[..], &["--apply"]].concat());
    let new = value["address"].as_str().unwrap();

    let by = |digits: &str| w.refused(&app, &say("Newer.", &["--supersedes", digits]));
    says(
        &by(&full),
        &format!("not current any more: replaced by {}", &new[..12]),
    );
    says(&by(&foreign.to_string()), "no entry with this address");
    says(&by(&new[..7]), "at least its first 8 digits");
    says(&by(&new.to_uppercase()), "in lowercase");
    let twice = ["--supersedes", new, "--supersedes", &new[..9]];
    says(&w.refused(&app, &say("Newer.", &twice)), "again");
}

#[test]
fn a_project_without_a_memory_cannot_add() {
    let w = World::new();
    let app = w.s.project("app");
    says(&w.refused(&app, &say("One.", &[])), "forge memory join");
    w.s.new_memory("private");
    says(&w.refused(&app, &say("One.", &[])), "forge memory join");
}

#[test]
fn a_full_memory_takes_no_more_records() {
    let (w, app) = World::with_app();
    let dir = w.s.memory_dir("private");
    // All but one of them. As files they would take a minute.
    let mut import = String::from(
        "commit refs/heads/main\ncommitter Test <test@example.invalid> 0 +0000\ndata 0\n\
         from refs/heads/main^0\n",
    );
    for n in 1..MAX_RECORDS {
        let record = record("app", 1, fact(&format!("Entry {n}."), &[], &[]));
        let bytes = record.to_bytes().unwrap();
        let path = Address::of(&bytes).path();
        let content = String::from_utf8(bytes).unwrap();
        import += &format!("M 644 inline {path}\ndata {}\n{content}\n", content.len());
    }
    let input = w.tools.join("import");
    fs::write(&input, import).unwrap();
    let mut cmd = w.s.command("git", &dir);
    cmd.args(["fast-import", "--quiet", "--force"]);
    let out = cmd.stdin(fs::File::open(&input).unwrap()).output().unwrap();
    assert!(out.status.success(), "{}", shown(&out));
    w.s.git(&dir, &["reset", "-q"]);

    w.ok(&app, &say("The last one.", &["--apply"]));
    says(&w.refused(&app, &say("Too much.", &[])), "is full");
}

// retract

#[test]
fn retract_shows_the_entry_and_then_withdraws_it() {
    let (w, app) = World::with_app();
    let content = fact("Old \u{202e}news.", &["src"], &[]);
    let old = record("app", 1, content);
    let other = record("app", 2, fact("Other.", &[], &[]));
    let address = w.s.new_records("private", std::slice::from_ref(&old))[0];
    let digits = &address.to_string()[..8];
    let args = ["retract", digits, "--reason", "It is\u{200f} gone."];
    let (value, text) = w.preview(&app, &args);
    let mut expected = json!({
        "applied": false,
        "memory": "private",
        "member": "app",
        "address": null,
        "retracts": address.to_string(),
        "note": old.note(),
        "reason": "It is\u{200f} gone.",
    });
    assert_eq!(value, expected);
    assert_eq!(keys(&value), keys(&expected));
    for part in [
        "To be retracted from member app of memory private:",
        &address.short(),
        "fact about src: Old \\u{202e}news.",
        "Reason: It is\\u{200f} gone.",
    ] {
        says(&text, part);
    }

    let value = w.ok(&app, &[&args[..], &["--apply"]].concat());
    let new = Address::parse(value["address"].as_str().unwrap()).unwrap();
    expected["applied"] = json!(true);
    expected["address"] = value["address"].clone();
    assert_eq!(value, expected);
    let file = w.committed("private", &new.path());
    let record = Record::parse(file.as_bytes()).unwrap();
    assert_eq!(record.content, retraction(address, "It is\u{200f} gone."));
    let message = format!("memory: retract {}", address.short());
    assert_eq!(w.log("private")[0], message);
    let text = format!("{file}It is\u{200f} gone.\n");
    assert!(w.seen().contains(&(app.clone(), text)));

    says(
        &w.refused(&app, &args),
        &format!("retracted by {}", new.short()),
    );
    let args = ["retract", "0123456", "--reason", "x"];
    says(&w.refused(&app, &args), "at least its first 8 digits");
    let args = ["retract", digits, "--reason", ""];
    says(&w.refused(&app, &args), "not current");

    let digits = w.s.new_records("private", &[other])[0].to_string();
    let text = w.text(&app, &["retract", &digits, "--reason", "x", "--apply"]);
    says(&text, "Retracted from member app of memory private:");
}

#[test]
fn a_reason_has_to_say_something() {
    let (w, app) = World::with_app();
    let old =
        w.s.new_records("private", &[record("app", 1, fact("One.", &[], &[]))]);
    let args = ["retract", &old[0].to_string(), "--reason", " "];
    says(&w.refused(&app, &args), "`reason`: expected");
}

#[test]
fn the_text_of_a_redacted_entry_does_not_come_out() {
    let (w, app) = World::with_app();
    let text = "Leaked words.";
    let old =
        w.s.new_records("private", &[record("app", 1, fact(text, &[], &[]))])[0];
    // Its file is still there.
    let redaction = Content::Redaction {
        redacts: old,
        reason: "Leaked reason.".into(),
    };
    let by = w.s.new_records("private", &[record("app", 2, redaction)])[0];
    let digits = old.to_string();
    for args in [
        vec!["retract", &digits, "--reason", "x"],
        say("New.", &["--supersedes", &digits]),
    ] {
        let error = w.refused(&app, &args);
        says(&error, &format!("redacted by {}", by.short()));
        assert!(!error.contains("Leaked"), "{error}");
    }
}

// The secret scan

/// All commands that scan, with a secret in one field and its name in the error.
fn with_a_secret(address: &str) -> Vec<(Vec<String>, &'static str)> {
    let text = format!("It is {SECRET}, I think.");
    let path = format!("src/{SECRET}");
    [
        (say(&text, &[]), "text (test-secret)"),
        (say("One.", &["--path", &path]), "paths (test-secret)"),
        (say("One.", &["--session", SECRET]), "session (test-secret)"),
        (
            say("One.", &["--session", "s1", "--task", SECRET]),
            "task (test-secret)",
        ),
        (
            say(&text, &["--path", &path]),
            "text (test-secret), paths (test-secret)",
        ),
        (
            vec!["retract", address, "--reason", &text],
            "reason (test-secret)",
        ),
        (
            vec!["join", "private", "--as", SECRET],
            "the member's name (test-secret)",
        ),
    ]
    .map(|(args, place)| (args.into_iter().map(str::to_owned).collect(), place))
    .into()
}

#[test]
fn a_finding_names_field_and_rule_and_the_secret_is_nowhere() {
    let (w, app) = World::with_app();
    let old =
        w.s.new_records("private", &[record("app", 1, fact("One, too.", &[], &[]))]);
    for (args, place) in with_a_secret(&old[0].to_string()) {
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        // `refused` compares every file, those for temporary files included.
        let error = w.refused(&app, &args);
        says(&error, &format!("nothing was written: {place};"));
        assert!(!error.contains(SECRET), "{error}");
        for apply in [&[][..], &["--apply"]] {
            let out = w.command(&app, &args).args(apply).output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{}", shown(&out));
            assert!(!shown(&out).contains(SECRET), "{}", shown(&out));
        }
    }
    assert!(!w.seen().is_empty());
}

#[test]
fn nothing_is_written_without_forge() {
    let (w, app) = World::with_app();
    let old =
        w.s.new_records("private", &[record("app", 1, fact("One, too.", &[], &[]))]);
    let (digits, lib) = (old[0].to_string(), w.s.project("lib"));
    // A `forge` on PATH is somebody else's program.
    let path = format!("{}:{}", w.tools.display(), std::env::var("PATH").unwrap());
    for forge in [None, Some(""), Some("forge"), Some("tools/forge")] {
        for (dir, args) in [
            (&app, say("One.", &[])),
            (&app, vec!["retract", &digits, "--reason", "x"]),
            (&lib, vec!["join", "private", "--as", "lib"]),
        ] {
            for apply in [&[][..], &["--apply"]] {
                let mut cmd = w.command(dir, &args);
                cmd.args(apply).env("PATH", &path).env_remove("FORGE_BIN");
                if let Some(forge) = forge {
                    cmd.env("FORGE_BIN", forge);
                }
                says(&w.fails(&mut cmd), "FORGE_BIN is not");
            }
        }
    }
    assert_eq!(w.seen(), BTreeSet::new());
    let mut cmd = w.command(&app, &say("One.", &["--apply"]));
    cmd.env("FORGE_BIN", w.s.root.join("missing"));
    says(&w.fails(&mut cmd), "cannot be started");
}

#[test]
fn only_the_expected_answer_lets_a_text_pass() {
    let (w, app) = World::with_app();
    let place = r#"{"place":"x:5","rule":"test-secret"}"#;
    let clean = r#"{"findings":[],"excepted":[],"unscanned":[]}"#;
    for (code, answer) in [
        (0, String::new()),
        (0, "No findings".into()),
        (0, "{}".into()),
        (0, r#"{"findings":[]}"#.into()),
        (0, format!("{clean}{clean}")),
        (
            0,
            clean.replace("[]}", r#"[{"place":"x","reason":"binary"}]}"#),
        ),
        (
            0,
            clean.replace("\"excepted\":[]", &format!("\"excepted\":[{place}]")),
        ),
        (
            0,
            clean.replace("\"findings\":[]", &format!("\"findings\":[{place}]")),
        ),
        (1, clean.into()),
        (2, clean.into()),
        (1, String::new()),
        (1, format!(r#"{{"error":"no list for {SECRET}"}}"#)),
        (
            1,
            clean.replace(
                "\"findings\":[]",
                &format!(r#""findings":[{{"place":"x:5","rule":"found {SECRET}"}}]"#),
            ),
        ),
    ] {
        w.answers(code, &answer);
        let error = w.refused(&app, &say("One.", &[]));
        says(&error, "could not do the secret scan");
        assert!(!error.contains(SECRET), "{error}");
    }
    // A place that nobody can read still leaves the rule.
    let place = place.replace("x:5", SECRET);
    let answer = clean.replace("\"findings\":[]", &format!("\"findings\":[{place}]"));
    w.answers(1, &answer);
    let error = w.refused(&app, &say("One.", &[]));
    says(&error, "nothing was written: test-secret;");
    assert!(!error.contains(SECRET), "{error}");
    w.answers(0, clean);
    w.ok(&app, &say("One.", &["--apply"]));
}

// Others who write at the same time

#[test]
fn of_several_writers_with_the_same_text_one_succeeds() {
    let (w, app) = World::with_app();
    let children: Vec<_> = (0..6)
        .map(|_| {
            let mut cmd = w.command(&app, &say("One.", &["--apply", "--json"]));
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            cmd.spawn().unwrap()
        })
        .collect();
    let outs = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap());
    let (good, bad): (Vec<_>, Vec<_>) = outs.partition(|out| out.status.success());
    assert_eq!((good.len(), bad.len()), (1, 5));
    for out in &bad {
        let error = error(out);
        // On a busy computer one can wait for the others until its time is up.
        let late = error.contains("another command has been writing to");
        assert!(late || error.contains("already says this"), "{error}");
    }
    assert_eq!(w.log("private").len(), 3);
}

#[test]
fn what_has_changed_during_the_scan_is_checked_again() {
    let run = |w: &World, dir: &Path, args: &[&str]| {
        let mut cmd = w.command(dir, args);
        let out = cmd.args(["--apply", "--json"]).output().unwrap();
        // The last commit is still one of those that the test has made.
        assert_eq!(w.log("private")[0], "fixture");
        let status =
            w.s.git(&w.s.memory_dir("private"), &["status", "--porcelain"]);
        assert_eq!(status, "");
        error(&out)
    };
    // The same text.
    let (w, app) = World::with_app();
    w.s.new_records("private", &[record("app", 1, fact("One.", &[], &[]))]);
    w.comes_during_the_scan("private");
    says(&run(&w, &app, &say("One.", &[])), "already says this");

    // The entry to withdraw or to replace.
    for retract in [true, false] {
        let (w, app) = World::with_app();
        let old =
            w.s.new_records("private", &[record("app", 1, fact("One.", &[], &[]))])[0];
        w.s.new_records("private", &[record("app", 2, retraction(old, "Gone."))]);
        w.comes_during_the_scan("private");
        let digits = old.to_string();
        let args = if retract {
            vec!["retract", &digits, "--reason", "x"]
        } else {
            say("New.", &["--supersedes", &digits])
        };
        let error = run(&w, &app, &args);
        says(&error, "not current any more: retracted");
    }

    // The project itself, which now belongs to another memory.
    let (w, app) = World::with_app();
    let own = w.s.commit(&app, "own.md", "x");
    w.s.new_memory("second");
    w.s.new_member("second", "fork", &app, Some(&own));
    w.comes_during_the_scan("second");
    let error = run(&w, &app, &say("One.", &[]));
    says(&error, "has changed the memory in the meantime");
}

#[test]
fn a_member_that_has_changed_during_the_scan_is_not_replaced() {
    // The preview has not shown the marker that this join would replace.
    let (w, app) = World::with_app();
    let first = w.s.commit(&app, "own.md", "x");
    w.s.commit(&app, "own.md", "y");
    w.s.new_member("private", "app", &app, Some(&first));
    w.comes_during_the_scan("private");
    let args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    let mut cmd = w.command(&app, &args);
    let out = cmd.args(["--apply", "--json"]).output().unwrap();
    says(&error(&out), "has changed the memory in the meantime");
    says(&w.committed("private", "members/app.toml"), &first);

    // Another memory has taken the project.
    let w = World::new();
    let app = w.s.project("app");
    w.s.new_memory("private");
    w.s.new_memory("second");
    w.s.new_member("second", "app", &app, None);
    w.comes_during_the_scan("second");
    let args = ["join", "private", "--as", "app", "--apply", "--json"];
    let out = w.command(&app, &args).output().unwrap();
    says(&error(&out), "has changed the memory in the meantime");
    assert_eq!(w.log("private").len(), 1);

    // The marker would win over the other memory, but the user would not know.
    let w = World::new();
    let app = w.s.project("app");
    w.s.commit(&app, "own.md", "x");
    w.s.new_memory("private");
    w.s.new_memory("second");
    w.s.new_member("second", "app", &app, None);
    w.comes_during_the_scan("second");
    let args = ["join", "private", "--as", "app", "--marker", "HEAD"];
    let mut cmd = w.command(&app, &args);
    let out = cmd.args(["--apply", "--json"]).output().unwrap();
    says(&error(&out), "has changed the memory in the meantime");
    assert_eq!(w.log("private").len(), 1);

    // Another project has taken a name that would be the same file on macOS.
    let w = World::new();
    let (app, other) = (w.s.project("app"), w.s.project("other"));
    w.s.new_memory("private");
    w.s.new_member("private", "App", &other, None);
    w.comes_during_the_scan("private");
    let args = ["join", "private", "--as", "app", "--apply", "--json"];
    let out = w.command(&app, &args).output().unwrap();
    says(&error(&out), "capital letters");
    assert_eq!(w.log("private").len(), 2);

    // A merged library has got a marker that is newer than the one for the project,
    // whose member is not certain before and after.
    let (w, app) = World::with_app();
    let lib = w.s.project("lib");
    let first = w.s.commit(&lib, "own.md", "1");
    w.s.new_member("private", "lib", &lib, Some(&first));
    w.merge(&app, &lib);
    let marker = w.head(&app);
    let second = w.s.commit(&lib, "own.md", "2");
    w.merge(&app, &lib);
    let args = ["join", "private", "--as", "app", "--marker", &marker];
    w.preview(&app, &args);
    w.s.new_member("private", "lib", &lib, Some(&second));
    w.comes_during_the_scan("private");
    let before = w.log("private").len();
    let mut cmd = w.command(&app, &args);
    let out = cmd.args(["--apply", "--json"]).output().unwrap();
    says(&error(&out), "not certain which member");
    assert_eq!(w.log("private").len(), before + 1);
}

#[test]
fn a_commit_that_fails_leaves_the_memory_as_it_was() {
    let (w, app) = World::with_app();
    let old =
        w.s.new_records("private", &[record("app", 1, fact("One.", &[], &[]))])[0];
    let digits = old.to_string();
    let dir = w.s.memory_dir("private");
    w.s.commit(&app, "own.md", "x");
    let state = || {
        let status = ["status", "--porcelain", "--untracked-files=all"];
        (w.head(&dir), w.s.git(&dir, &status))
    };
    let before = state();
    for args in [
        say("Two.", &[]),
        vec!["retract", &digits, "--reason", "x"],
        vec!["join", "private", "--as", "app", "--marker", "HEAD"],
    ] {
        let mut cmd = w.command(&app, &args);
        git_config(&mut cmd, &NO_SIGNATURE);
        let out = cmd.args(["--apply", "--json"]).output().unwrap();
        says(&error(&out), "git commit");
        assert_eq!(state(), before);
    }
    assert_eq!(before.1, "");
}

#[test]
fn two_clones_that_join_and_add_merge_without_a_conflict() {
    let here = World::new();
    here.ok(&here.s.root, &["init", "private", "--apply"]);
    let there = World::new();
    let (ours, theirs) = (here.s.memory_dir("private"), there.s.memory_dir("private"));
    fs::create_dir_all(theirs.parent().unwrap()).unwrap();
    let args = ["clone", "-q", ours.to_str().unwrap()];
    let args = [&args[..], &[theirs.to_str().unwrap()]].concat();
    there.s.git(&there.s.root, &args);

    // Both know `shared`; `app` and `lib` are only in one place each.
    let (app, shared) = (here.s.project("app"), here.s.project("shared"));
    let lib = there.s.project("lib");
    let copy = there.s.root.join("shared");
    let args = [
        "clone",
        "-q",
        shared.to_str().unwrap(),
        copy.to_str().unwrap(),
    ];
    there.s.git(&there.s.root, &args);
    for (w, dir, member) in [
        (&here, &app, "app"),
        (&here, &shared, "shared"),
        (&there, &lib, "lib"),
        (&there, &copy, "shared"),
    ] {
        w.ok(dir, &["join", "private", "--as", member, "--apply"]);
        let text = format!(
            "{member} from {}.",
            if w.tools == here.tools {
                "here"
            } else {
                "there"
            }
        );
        w.ok(dir, &say(&text, &["--apply"]));
    }
    here.s.git(
        &ours,
        &["pull", "-q", "--no-rebase", theirs.to_str().unwrap()],
    );

    let known = |dir: &Path, text: &str| {
        let error = here.refused(dir, &say(text, &[]));
        says(&error, "already says this");
    };
    known(&app, "app from here.");
    known(&shared, "shared from here.");
    known(&shared, "shared from there.");
    let (fork, _) = here.fork(&lib, "lib");
    known(&fork, "lib from there.");
    let mut messages = here.log("private");
    messages.retain(|message| !message.starts_with("Merge"));
    for message in &messages {
        let words: Vec<_> = message.split(' ').collect();
        let good = match words[..] {
            ["memory:", "init" | "join"] => true,
            ["memory:", "add", digits] => digits.len() == 12,
            _ => false,
        };
        assert!(good, "{message}");
    }
    assert_eq!(messages.len(), 9);
}
