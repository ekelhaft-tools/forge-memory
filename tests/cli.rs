//! The command line: how a command is asked for JSON, and how it fails.

mod common;

use common::{Sandbox, shown};
use serde_json::Value;
use std::process::Output;

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// One line on stderr, nothing on stdout, exit code 1.
fn line(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{}", shown(out));
    assert!(out.stdout.is_empty(), "{}", shown(out));
    let stderr = text(&out.stderr);
    assert_eq!(stderr.lines().count(), 1, "{}", shown(out));
    stderr
        .trim_end()
        .strip_prefix("forge memory: ")
        .unwrap()
        .to_owned()
}

/// `{"error": …}` on stdout, nothing on stderr, exit code 1.
fn object(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{}", shown(out));
    assert!(out.stderr.is_empty(), "{}", shown(out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 1);
    value["error"].as_str().unwrap().to_owned()
}

#[test]
fn unknown_commands_options_and_values_are_one_line() {
    let s = Sandbox::new();
    for (args, part) in [
        (
            vec!["nope"],
            "expected one of init, join, add, retract, list",
        ),
        (vec!["list", "--nope"], "'--nope'"),
        (
            vec!["skill", "nope"],
            "'[HARNESSES]...' [possible values: opencode, claude",
        ),
        (vec!["add", "--kind"], "a value is required for '--kind"),
        (
            vec!["add", "--kind", "nope", "--text", "x"],
            "possible values: decision, gotcha, convention, fact",
        ),
        (vec!["join", "notes"], "--as <MEMBER>"),
        (vec!["skill", "--check", "--apply"], "cannot be used with"),
        (
            vec!["add", "--kind", "fact", "--text", "x", "--task", "T1"],
            "--session <SESSION>",
        ),
        (vec![], "name a command"),
    ] {
        let message = line(&s.memory(&s.root, &args).output().unwrap());
        assert!(message.contains(part), "{args:?}: {message}");
        assert!(message.ends_with("see `forge memory --help`"), "{message}");
        let same = object(&s.memory(&s.root, &args).arg("--json").output().unwrap());
        assert_eq!(same, message, "{args:?}");
    }
}

#[test]
fn no_usage_error_repeats_a_value() {
    let s = Sandbox::new();
    for args in [
        // What FORGE runs for a provider that is registered without `context`.
        &["secret"][..],
        &["--", "secret"],
        &["help", "secret"],
        &["context", "notes", "secret"],
        &["list", "secret"],
        &["list", "--", "--secret"],
        &["list", "--json=secret"],
        &["list", "--nope=secret"],
        &["list", "--secret words"],
        &["list", "-xsecret"],
        &["list", "--\u{202e}secret"],
        &["skill", "secret"],
        &["add", "--kind", "secret", "--text", "x"],
        &["add", "--kind", "fact", "--text", "a", "secret"],
        &["add", "--kind", "fact", "--text", "--secret"],
        &["add", "--text", "secret", "--text", "secret"],
        &["add", "--text=secret"],
        &["retract", "secret", "--reason", "-secret"],
    ] {
        let message = line(&s.memory(&s.root, args).output().unwrap());
        assert!(!message.contains("secret"), "{args:?}: {message}");
        assert!(message.contains("--help"), "{args:?}: {message}");
        let mut cmd = s.memory(&s.root, args);
        let same = object(&cmd.env("FORGE_JSON", "1").output().unwrap());
        assert_eq!(same, message, "{args:?}");
    }
}

#[test]
fn a_text_that_starts_with_a_dash_can_be_given() {
    let s = Sandbox::new();
    for (args, option) in [
        (
            &["add", "--kind", "fact", "--text", "--json is global"][..],
            "--text=VALUE",
        ),
        (&["retract", "12345678", "--reason", "-1"], "--reason=VALUE"),
    ] {
        let message = line(&s.memory(&s.root, args).output().unwrap());
        assert!(message.contains(option), "{message}");
    }
    let args = ["add", "--kind", "fact", "--text=--json is global"];
    let message = line(&s.memory(&s.root, &args).output().unwrap());
    assert!(!message.contains("unexpected argument"), "{message}");
}

#[test]
fn an_unknown_option_that_is_no_value_gets_no_advice_about_dashes() {
    let s = Sandbox::new();
    for args in [
        &["list", "--nope"][..],
        &["list", "--text", "-x"],
        &["add", "--kind", "fact", "--text", "x", "--nope"],
        // This one begins like the text before it.
        &["add", "--kind", "fact", "--text", "words", "word"],
        &["add", "--nope", "--kind", "fact", "--text=-x"],
    ] {
        let message = line(&s.memory(&s.root, args).output().unwrap());
        assert!(message.contains("unexpected argument"), "{message}");
        assert!(!message.contains("VALUE"), "{message}");
    }
}

#[test]
fn the_help_says_what_a_text_a_reason_and_a_marker_need() {
    let s = Sandbox::new();
    let word = "at least one letter or digit";
    for (command, option, need) in [
        ("add", "--text <TEXT>", word),
        ("retract", "--reason <REASON>", word),
        // A branch without the marker counts as the origin.
        (
            "join",
            "--marker <COMMIT>",
            "its first own commit on the main branch",
        ),
    ] {
        let help = s.memory(&s.root, &[command, "-h"]).output().unwrap();
        let shown = text(&help.stdout);
        let mut lines = shown.lines().map(str::trim_start);
        let about = lines.find(|line| line.starts_with(option)).unwrap();
        assert!(about.contains(need), "{about}");
    }
}

#[test]
fn a_closed_stderr_does_not_change_the_exit_code() {
    let s = Sandbox::new();
    let mut child = s
        .memory(&s.root, &["nope"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
}

#[test]
fn json_is_asked_for_after_the_command_or_by_forge() {
    let s = Sandbox::new();
    let args = ["init", "bad name"];
    let message = line(&s.memory(&s.root, &args).output().unwrap());
    let forge = |value: &str| {
        let mut cmd = s.memory(&s.root, &args);
        cmd.env("FORGE_JSON", value).output().unwrap()
    };
    assert_eq!(object(&forge("1")), message);
    assert_eq!(line(&forge("0")), message);
    let (value, code) = s.json(&s.root, &args);
    assert_eq!((value["error"].as_str(), code), (Some(&*message), 1));
}

#[test]
fn the_provider_fails_on_stderr_in_every_form() {
    let s = Sandbox::new();
    let mut cmd = s.memory(&s.root, &["context", "notes", "--json"]);
    let out = cmd.env("FORGE_JSON", "1").output().unwrap();
    line(&out);
}

#[test]
fn help_and_version_are_results() {
    let s = Sandbox::new();
    let help = s.memory(&s.root, &["--help"]).output().unwrap();
    assert!(help.status.success());
    for name in [
        "init", "join", "add", "retract", "list", "verify", "context", "skill",
    ] {
        assert!(
            text(&help.stdout).contains(&format!("\n  {name} ")),
            "{name}"
        );
    }
    let version = s.memory(&s.root, &["--version"]).output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        text(&version.stdout).trim(),
        format!("forge-memory {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_missing_home_is_an_error() {
    let s = Sandbox::new();
    let mut cmd = s.memory(&s.root, &["verify"]);
    let out = cmd
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .output()
        .unwrap();
    assert_eq!(line(&out), "no user home directory");
}

#[test]
fn a_relative_home_is_an_error() {
    let s = Sandbox::new();
    let project = s.root.join("project");
    std::fs::create_dir(&project).unwrap();
    for name in ["HOME", "USERPROFILE"] {
        let mut cmd = s.memory(&project, &["skill", "claude", "--apply"]);
        cmd.env_remove("HOME")
            .env("FORGE_BIN", "/opt/tools/bin/forge");
        let out = cmd.env(name, "home").output().unwrap();
        assert_eq!(line(&out), format!("{name} is not an absolute path"));
    }
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
}
