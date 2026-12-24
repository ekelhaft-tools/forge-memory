//! `skill`: the file for agents in the user's harnesses.
#![cfg(unix)]

mod common;

use clap::Parser;
use common::{Sandbox, shown};
use forge_memory::cli::Cli;
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

const FORGE: &str = "/opt/tools/bin/forge";
const ALL: [(&str, &str); 8] = [
    ("opencode", ".config/opencode"),
    ("claude", ".claude"),
    ("codex", ".agents"),
    ("cursor", ".cursor"),
    ("gemini", ".gemini"),
    ("antigravity", ".gemini/config"),
    ("copilot", ".copilot"),
    ("kiro", ".kiro"),
];

/// `skill` with `args`, called by the FORGE at `forge`.
fn command(s: &Sandbox, forge: &str, args: &[&str]) -> Command {
    let mut cmd = s.memory(&s.root, &["skill"]);
    cmd.args(args).env("FORGE_BIN", forge);
    cmd
}

/// The object and the exit code.
fn run(cmd: &mut Command) -> (Value, i32) {
    let out = cmd.arg("--json").output().unwrap();
    let value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", shown(&out)));
    (value, out.status.code().unwrap())
}

fn skill(s: &Sandbox, args: &[&str]) -> (Value, i32) {
    run(&mut command(s, FORGE, args))
}

/// Each harness with its state, in the order of the output.
fn states(value: &Value) -> Vec<(&str, &str)> {
    let files = value["files"]
        .as_array()
        .unwrap_or_else(|| panic!("{value}"));
    files
        .iter()
        .map(|f| (f["harness"].as_str().unwrap(), f["state"].as_str().unwrap()))
        .collect()
}

fn file(base: &Path) -> PathBuf {
    base.join("skills/forge-memory/SKILL.md")
}

/// The file for Claude, installed.
fn installed(s: &Sandbox) -> PathBuf {
    let (value, code) = skill(s, &["claude", "--apply"]);
    assert_eq!((states(&value), code), (vec![("claude", "current")], 0));
    file(&s.home.join(".claude"))
}

/// Every file and link below `dir`.
fn found(dir: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.symlink_metadata().unwrap().is_dir() {
            all.extend(found(&path));
        } else {
            all.push(path);
        }
    }
    all.sort();
    all
}

#[test]
fn all_harnesses_get_the_same_file_and_nothing_else_is_written() {
    let s = Sandbox::new();
    let mut args = ALL.map(|(name, _)| name).to_vec();
    args.push("--apply");
    let (value, code) = skill(&s, &args);
    let files: Vec<Value> = ALL
        .iter()
        .map(|(name, base)| {
            json!({"harness": name, "path": file(&s.home.join(base)), "state": "current"})
        })
        .collect();
    let expected = json!({"applied": true, "ready": true, "files": files});
    assert_eq!((value, code), (expected, 0));

    let mut paths = ALL.map(|(_, base)| file(&s.home.join(base)));
    paths.sort();
    assert_eq!(found(&s.root), paths);
    let first = fs::read(&paths[0]).unwrap();
    assert!(paths.iter().all(|path| fs::read(path).unwrap() == first));
}

#[test]
fn opencode_follows_xdg_config_home() {
    let s = Sandbox::new();
    let args = ["opencode", "--apply"];
    let other = s.root.join("my settings");
    let (value, code) = run(command(&s, FORGE, &args).env("XDG_CONFIG_HOME", &other));
    let path = file(&other.join("opencode"));
    assert_eq!(
        (value["files"][0]["path"].as_str(), code),
        (path.to_str(), 0)
    );
    assert_eq!(found(&s.root), std::slice::from_ref(&path));

    fs::remove_file(path).unwrap();
    let (_, code) = run(command(&s, FORGE, &args).env_remove("XDG_CONFIG_HOME"));
    assert_eq!(code, 0);
    assert_eq!(found(&s.root), [file(&s.home.join(".config/opencode"))]);
}

#[test]
fn a_relative_xdg_config_home_is_refused_where_it_is_used() {
    let s = Sandbox::new();
    let run = |args: &[&str]| run(command(&s, FORGE, args).env("XDG_CONFIG_HOME", "settings"));
    for args in [&["claude", "opencode", "--apply"][..], &["--check"]] {
        let (value, code) = run(args);
        let error = "XDG_CONFIG_HOME is not an absolute path";
        assert_eq!((value["error"].as_str(), code), (Some(error), 1));
    }
    assert!(found(&s.root).is_empty());
    let (_, code) = run(&["claude", "--apply"]);
    assert_eq!(code, 0);
    assert_eq!(found(&s.root), [file(&s.home.join(".claude"))]);
}

#[test]
fn a_preview_writes_nothing() {
    let s = Sandbox::new();
    let (value, code) = skill(&s, &["claude"]);
    assert_eq!((states(&value), code), (vec![("claude", "missing")], 0));
    assert_eq!(
        (&value["applied"], &value["ready"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(fs::read_dir(&s.home).unwrap().count(), 0);
}

#[test]
fn text_output_has_one_line_per_file_and_says_what_happened() {
    let s = Sandbox::new();
    let text = |forge: &str, args: &[&str]| {
        let out = command(&s, forge, args).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let path = file(&s.home.join(".claude"));
    let path = path.display();
    let hint =
        "Nothing was written. --apply installs what is missing and updates what is outdated.";
    assert_eq!(
        text(FORGE, &["claude"]),
        format!("claude: missing: {path}\n{hint}\n")
    );
    assert_eq!(
        text(FORGE, &["claude", "--check"]),
        format!("claude: missing: {path}\n")
    );
    assert_eq!(
        text(FORGE, &["claude", "--apply"]),
        format!("claude: installed: {path}\n")
    );
    assert_eq!(
        text(FORGE, &["claude"]),
        format!("claude: current: {path}\n")
    );
    assert_eq!(
        text("/new/forge", &["--apply"]),
        format!("claude: updated: {path}\n")
    );
}

#[test]
fn a_path_cannot_write_to_the_terminal() {
    let s = Sandbox::new();
    let mut cmd = command(&s, FORGE, &["opencode"]);
    cmd.env("XDG_CONFIG_HOME", s.root.join("a\u{1b}[2Jb"));
    let out = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
    assert!(out.contains("a\\u{1b}[2Jb"), "{out:?}");
}

#[test]
fn a_name_given_twice_counts_once() {
    let s = Sandbox::new();
    let (value, code) = skill(&s, &["codex", "claude", "claude-code", "codex", "--apply"]);
    let both = vec![("claude", "current"), ("codex", "current")];
    assert_eq!((states(&value), code), (both, 0));
}

#[test]
fn a_file_for_another_forge_is_updated() {
    let s = Sandbox::new();
    let path = installed(&s);
    let new = "/opt/new/forge";
    let (value, code) = run(&mut command(&s, new, &["claude"]));
    assert_eq!((states(&value), code), (vec![("claude", "outdated")], 0));
    assert!(fs::read_to_string(&path).unwrap().contains(FORGE));

    let (value, code) = run(&mut command(&s, new, &["claude", "--apply"]));
    assert_eq!((states(&value), code), (vec![("claude", "current")], 0));
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(new) && !text.contains(FORGE), "{text}");
}

#[test]
fn a_file_of_an_earlier_release_is_recognised() {
    let s = Sandbox::new();
    let path = installed(&s);
    // The digest is written out, because released files keep this form.
    let old = "---\nname: forge-memory\n---\n\nAn earlier text.\n\
        <!-- forge-memory-skill:1 ca3a4eafc6a615293ea406706d64bf60385457993621541680aad7687ecc5dbb -->\n";
    fs::write(&path, old).unwrap();
    let (value, _) = skill(&s, &["claude"]);
    assert_eq!(states(&value), [("claude", "outdated")]);
}

#[test]
fn an_edited_file_is_left_alone_and_the_others_are_written() {
    let s = Sandbox::new();
    let path = installed(&s);
    let original = fs::read_to_string(&path).unwrap();
    for text in [
        original.replacen("## Read", "## Read this", 1),
        format!("{original}\nMy own rule.\n"),
        original.lines().take(20).collect::<Vec<_>>().join("\n"),
        "My own skill.\n".to_owned(),
        String::new(),
    ] {
        fs::write(&path, &text).unwrap();
        let (value, code) = skill(&s, &["claude"]);
        assert_eq!((states(&value), code), (vec![("claude", "conflict")], 1));

        let (value, code) = skill(&s, &["claude", "codex", "--apply"]);
        let both = vec![("claude", "conflict"), ("codex", "current")];
        assert_eq!((states(&value), code), (both, 1));
        assert_eq!(value["ready"], false);
        let reason = value["files"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("edited"), "{reason}");
        assert_eq!(value["files"][1].get("reason"), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        fs::remove_file(file(&s.home.join(".agents"))).unwrap();
    }
    // Not UTF-8 either.
    fs::write(&path, b"\xff\n").unwrap();
    assert_eq!(states(&skill(&s, &["claude"]).0), [("claude", "conflict")]);
}

#[test]
fn other_line_endings_are_no_edit() {
    let s = Sandbox::new();
    let path = installed(&s);
    let text = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(&path, text).unwrap();
    let (value, code) = skill(&s, &["claude", "--check"]);
    assert_eq!((states(&value), code), (vec![("claude", "current")], 0));
    let (value, _) = run(&mut command(&s, "/new/forge", &["claude"]));
    assert_eq!(states(&value), [("claude", "outdated")]);
}

#[test]
fn a_linked_file_or_skill_folder_is_refused() {
    let s = Sandbox::new();
    let path = installed(&s);
    let folder = path.parent().unwrap();
    let elsewhere = s.root.join("elsewhere");
    fs::rename(folder, &elsewhere).unwrap();
    let kept = fs::read(file_in(&elsewhere)).unwrap();
    let refused = |forge: &str| {
        let (value, code) = run(&mut command(&s, forge, &["claude", "--apply"]));
        assert_eq!((states(&value), code), (vec![("claude", "conflict")], 1));
        let reason = value["files"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("symbolic link"), "{reason}");
        assert_eq!(fs::read(file_in(&elsewhere)).unwrap(), kept);
    };
    // Whether the text behind the link is current or outdated.
    symlink(&elsewhere, folder).unwrap();
    refused(FORGE);
    refused("/new/forge");

    fs::remove_file(folder).unwrap();
    fs::create_dir(folder).unwrap();
    symlink(file_in(&elsewhere), &path).unwrap();
    refused(FORGE);
    refused("/new/forge");

    // A link that leads nowhere must not create a file there.
    fs::remove_file(&path).unwrap();
    symlink(s.root.join("nowhere"), &path).unwrap();
    refused(FORGE);
    assert!(!s.root.join("nowhere").exists());
}

fn file_in(folder: &Path) -> PathBuf {
    folder.join("SKILL.md")
}

#[test]
fn a_harness_or_skills_folder_kept_elsewhere_is_used() {
    let s = Sandbox::new();
    let dotfiles = s.root.join("dotfiles");
    fs::create_dir_all(dotfiles.join("claude")).unwrap();
    fs::create_dir_all(dotfiles.join("skills")).unwrap();
    fs::create_dir(s.home.join(".cursor")).unwrap();
    symlink(dotfiles.join("claude"), s.home.join(".claude")).unwrap();
    symlink(dotfiles.join("skills"), s.home.join(".cursor/skills")).unwrap();
    // The preview already says where the files would go.
    let real = dotfiles.canonicalize().unwrap();
    let (value, _) = skill(&s, &["claude", "cursor", "codex"]);
    let target = |index: usize| value["files"][index]["target"].as_str().map(Path::new);
    assert_eq!(target(0), Some(file(&real.join("claude")).as_path()));
    assert_eq!(target(1), None, "codex is not linked");
    let cursor = file_in(&real.join("skills/forge-memory"));
    assert_eq!(target(2), Some(cursor.as_path()));
    let out = command(&s, FORGE, &["cursor"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(&format!(" -> {}", cursor.display())),
        "{text}"
    );

    let (value, code) = skill(&s, &["claude", "cursor", "--apply"]);
    let both = vec![("claude", "current"), ("cursor", "current")];
    assert_eq!((states(&value), code), (both, 0));
    assert!(file(&dotfiles.join("claude")).is_file());
    assert!(dotfiles.join("skills/forge-memory/SKILL.md").is_file());
    assert!(s.home.join(".claude").is_symlink());
}

#[test]
fn a_linked_folder_in_xdg_config_home_is_shown() {
    let s = Sandbox::new();
    let (settings, dotfiles) = (s.root.join("settings"), s.root.join("dotfiles"));
    fs::create_dir_all(settings.join("opencode")).unwrap();
    fs::create_dir(&dotfiles).unwrap();
    let target = |config: &Path| {
        let mut cmd = command(&s, FORGE, &["opencode"]);
        let (value, _) = run(cmd.env("XDG_CONFIG_HOME", config));
        value["files"][0]["target"].as_str().map(PathBuf::from)
    };
    assert_eq!(target(&settings), None);
    symlink(&dotfiles, settings.join("opencode/skills")).unwrap();
    let real = file_in(&dotfiles.join("forge-memory"));
    assert_eq!(target(&settings).as_ref(), Some(&real));
    // Also if the folder of the settings is the link.
    symlink(&settings, s.root.join("link")).unwrap();
    assert_eq!(target(&s.root.join("link")), Some(real));
}

#[test]
fn a_home_directory_that_is_a_link_is_used_and_not_shown() {
    let s = Sandbox::new();
    let (home, dotfiles) = (s.root.join("link"), s.root.join("dotfiles"));
    symlink(&s.home, &home).unwrap();
    fs::create_dir(&dotfiles).unwrap();
    symlink(&dotfiles, s.home.join(".cursor")).unwrap();
    let mut cmd = command(&s, FORGE, &["opencode", "claude", "cursor", "--apply"]);
    cmd.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
    let (value, code) = run(&mut cmd);
    assert_eq!(code, 0, "{value}");
    let target = |index: usize| value["files"][index]["target"].as_str().map(Path::new);
    assert_eq!((target(0), target(1)), (None, None));
    assert_eq!(target(2), Some(file(&dotfiles).as_path()));
    let path = value["files"][1]["path"].as_str().map(Path::new);
    assert_eq!(path, Some(file(&home.join(".claude")).as_path()));
    assert!(file(&s.home.join(".claude")).is_file());
}

#[test]
fn two_harnesses_that_share_a_folder_share_the_file() {
    let s = Sandbox::new();
    fs::create_dir_all(s.home.join(".agents/skills")).unwrap();
    fs::create_dir(s.home.join(".claude")).unwrap();
    symlink("../.agents/skills", s.home.join(".claude/skills")).unwrap();
    let out = command(&s, FORGE, &["claude", "codex", "--apply"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", shown(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("claude: installed: "), "{text}");
    assert!(text.contains("\ncodex: current: "), "{text}");
    let (value, code) = skill(&s, &["--check"]);
    let both = vec![("claude", "current"), ("codex", "current")];
    assert_eq!((states(&value), code), (both, 0));
}

#[test]
fn something_else_in_the_way_is_a_conflict_of_that_harness_only() {
    let s = Sandbox::new();
    fs::write(s.home.join(".claude"), "a file").unwrap();
    fs::create_dir_all(file(&s.home.join(".cursor"))).unwrap();
    symlink(s.root.join("nowhere"), s.home.join(".kiro")).unwrap();
    let (value, code) = skill(&s, &["claude", "codex", "cursor", "kiro", "--apply"]);
    let expected = vec![
        ("claude", "conflict"),
        ("codex", "current"),
        ("cursor", "conflict"),
        ("kiro", "conflict"),
    ];
    assert_eq!((states(&value), code), (expected, 1));
    for (index, part) in [
        (0, "not a folder"),
        (2, "not a regular file"),
        (3, "not a folder"),
    ] {
        let reason = value["files"][index]["reason"].as_str().unwrap();
        assert!(reason.contains(part), "{reason}");
    }
    assert!(!s.root.join("nowhere").exists());
}

#[test]
fn a_failed_write_is_reported_with_the_state_that_remains() {
    let s = Sandbox::new();
    // No folder can be made at a link that leads nowhere, not even by root.
    let config = s.root.join("settings");
    symlink(s.root.join("nowhere"), &config).unwrap();
    let mut cmd = command(&s, FORGE, &["opencode", "claude", "--apply"]);
    let (value, code) = run(cmd.env("XDG_CONFIG_HOME", &config));
    let both = vec![("opencode", "missing"), ("claude", "current")];
    assert_eq!((states(&value), code), (both, 1));
    assert!(value["files"][0]["reason"].is_string(), "{value}");
    assert!(!s.root.join("nowhere").exists());
}

#[test]
fn an_update_replaces_the_file_in_one_step_and_keeps_its_mode() {
    let s = Sandbox::new();
    let path = installed(&s);
    let ordinary = s.root.join("ordinary");
    fs::write(&ordinary, "").unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), mode(&ordinary));

    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let before = fs::read_to_string(&path).unwrap();
    // A harness that has the file open still reads all of the earlier text.
    let mut open = fs::File::open(&path).unwrap();
    let (_, code) = run(&mut command(&s, "/new/forge", &["claude", "--apply"]));
    assert_eq!(code, 0);
    let mut seen = String::new();
    open.read_to_string(&mut seen).unwrap();
    assert_eq!(seen, before);
    assert_ne!(fs::read_to_string(&path).unwrap(), before);
    assert_eq!(mode(&path), 0o640);
    assert_eq!(found(path.parent().unwrap()), [path]);
}

#[test]
fn check_fails_unless_every_file_is_current_and_writes_nothing() {
    let s = Sandbox::new();
    let path = installed(&s);
    let check = |forge: &str, args: &[&str]| {
        let mut cmd = command(&s, forge, args);
        let (value, code) = run(cmd.arg("--check"));
        assert_eq!(value["applied"], false);
        assert_eq!(value["ready"], code == 0);
        (states(&value)[0].1.to_owned(), code)
    };
    assert_eq!(check(FORGE, &["claude"]), ("current".into(), 0));
    assert_eq!(check("/new/forge", &["claude"]), ("outdated".into(), 1));
    assert_eq!(check(FORGE, &["codex"]), ("missing".into(), 1));
    fs::write(&path, "mine\n").unwrap();
    assert_eq!(check(FORGE, &["claude"]), ("conflict".into(), 1));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine\n");
    assert_eq!(found(&s.root), [path]);
}

#[test]
fn without_a_name_the_harnesses_that_have_the_file_are_taken() {
    let s = Sandbox::new();
    for option in ["--apply", "--check"] {
        let (value, code) = skill(&s, &[option]);
        let error = value["error"].as_str().unwrap();
        assert!(error.contains("name one") && code == 1, "{error}");
    }
    assert_eq!(fs::read_dir(&s.home).unwrap().count(), 0);

    skill(&s, &["codex", "kiro", "--apply"]);
    fs::create_dir(s.home.join(".claude")).unwrap();
    fs::write(s.home.join(".gemini"), "a file").unwrap();
    fs::write(file(&s.home.join(".kiro")), "mine\n").unwrap();
    // A folder that leads back to itself cannot be looked into.
    fs::create_dir_all(s.home.join(".cursor/skills")).unwrap();
    symlink("forge-memory", s.home.join(".cursor/skills/forge-memory")).unwrap();
    let (value, code) = run(&mut command(&s, "/new/forge", &["--apply"]));
    let expected = vec![
        ("codex", "current"),
        ("cursor", "conflict"),
        ("kiro", "conflict"),
    ];
    assert_eq!((states(&value), code), (expected, 1));
}

#[test]
fn a_forge_that_the_skill_cannot_name_is_refused() {
    let s = Sandbox::new();
    let refused = |cmd: &mut Command, part: &str| {
        let (value, code) = run(cmd);
        let error = value["error"].as_str().unwrap_or_else(|| panic!("{value}"));
        assert!(error.contains(part) && code == 1, "{error}");
    };
    for option in ["--apply", "--check"] {
        let mut cmd = command(&s, FORGE, &["claude", option]);
        refused(cmd.env_remove("FORGE_BIN"), "FORGE_BIN is not set");
    }
    refused(
        &mut command(&s, "bin/forge", &["claude", "--apply"]),
        "absolute",
    );
    for path in [
        "/a'b/forge",
        "/a`b/forge",
        "/$HOME/forge",
        "/a\nb/forge",
        "/a\u{202e}b/forge",
    ] {
        refused(
            &mut command(&s, path, &["claude", "--apply"]),
            "cannot quote",
        );
    }
    assert_eq!(fs::read_dir(&s.home).unwrap().count(), 0);
}

/// The commands in the skill's code blocks.
fn commands(text: &str) -> Vec<&str> {
    let mut inside = false;
    text.lines()
        .filter(|line| {
            let fence = line.starts_with("```");
            inside ^= fence;
            inside && !fence
        })
        .collect()
}

#[test]
fn a_shell_runs_the_skills_commands_as_they_stand() {
    let s = Sandbox::new();
    // Characters that a shell would act on outside of the quotes.
    let bin = s.root.join("my tools; (1) & \"two\" \\ *");
    fs::create_dir(&bin).unwrap();
    let forge = bin.join("forge");
    fs::write(&forge, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&forge, fs::Permissions::from_mode(0o755)).unwrap();
    let (_, code) = run(&mut command(
        &s,
        forge.to_str().unwrap(),
        &["claude", "--apply"],
    ));
    assert_eq!(code, 0);

    let text = fs::read_to_string(file(&s.home.join(".claude"))).unwrap();
    let commands = commands(&text);
    assert!(commands.len() >= 5, "{commands:?}");
    // One example has an apostrophe, so that agents see how to write it.
    assert!(commands.iter().any(|line| line.contains(r"'\''")));
    for line in commands {
        let out = s
            .command("/bin/sh", &s.root)
            .args(["-c", line])
            .output()
            .unwrap();
        assert!(out.status.success(), "{line}: {}", shown(&out));
        let args = String::from_utf8(out.stdout).unwrap();
        assert_eq!(args.lines().next(), Some("memory"), "{line}");
        // The command line knows them. `memory` stands for the program here.
        if let Err(e) = Cli::try_parse_from(args.lines()) {
            panic!("{line}: {e}");
        }
    }
}

#[test]
fn the_skill_explains_the_marks_in_the_output_of_list() {
    let s = Sandbox::new();
    let text = fs::read_to_string(installed(&s)).unwrap();
    for mark in ["`shallow`", "`contested`", "`replaced by`"] {
        assert!(text.contains(mark), "{mark}");
    }
}

#[test]
fn the_skill_has_a_header_and_names_no_bare_forge() {
    let s = Sandbox::new();
    let text = fs::read_to_string(installed(&s)).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("---"));
    assert_eq!(lines.next(), Some("name: forge-memory"));
    let description = lines.next().unwrap().strip_prefix("description: ").unwrap();
    // A colon or a hash would need quotes in YAML; harnesses cut at 1024.
    assert!(!description.contains(": ") && !description.contains(" #"));
    assert!(description.len() <= 1024);
    assert_eq!(lines.next(), Some("---"));
    assert!(!text.contains("{{"), "{text}");
    for command in ["memory", "secrets", "plugins"] {
        assert!(!text.contains(&format!("forge {command}")), "{command}");
    }
}
