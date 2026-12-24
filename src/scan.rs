//! FORGE's secret scan of a new file, before it becomes immutable.
//!
//! Nothing has looked at these texts yet, so any of them can be a secret. No
//! error here repeats one, and none passes on what the scanning program printed:
//! an error names the field and the rule.

use crate::{Env, Result};
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What FORGE prints. A missing part makes the answer unusable.
#[derive(Deserialize)]
struct Answer {
    findings: Vec<Finding>,
    /// A file has no exceptions, so anything here is an answer to something else.
    excepted: Vec<IgnoredAny>,
    /// What FORGE could not read. It exits with 0 all the same.
    unscanned: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct Finding {
    /// `FILE:LINE`
    place: String,
    rule: String,
}

/// Refuse a new file of a memory if FORGE finds something in it. FORGE runs in
/// `project`, because its deny list can allow a name there.
///
/// FORGE gets the exact bytes of the file and after them `typed`, one line with
/// what it is. Not everything that someone typed is in the file as it was: TOML
/// can put so many escapes into a text that no rule sees the secret any more, and
/// a member's name is only in the path.
pub fn check(env: &Env, project: &Path, file: &[u8], typed: (&'static str, &str)) -> Result<()> {
    let (name, value) = typed;
    let text = [file, value.as_bytes(), b"\n"].concat();
    let lines = file.iter().filter(|b| **b == b'\n').count();
    let name_at = |line| {
        if line > lines {
            Some(name)
        } else {
            field(file, line)
        }
    };
    let mut places = Vec::new();
    for Finding { place, rule } in scan(env, project, &text)? {
        let line = place.rsplit(':').next().and_then(|line| line.parse().ok());
        let place = match line.and_then(name_at) {
            Some(name) => format!("{name} ({rule})"),
            None => rule,
        };
        if !places.contains(&place) {
            places.push(place);
        }
    }
    if places.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the secret scan refuses this and nothing was written: {}; leave out the secret or the \
         private name, there is no exception",
        places.join(", ")
    ))
}

/// The field in this line of a file, counted from 1. Each has a line of its own.
fn field(file: &[u8], line: usize) -> Option<&'static str> {
    // Only a name from this list goes into an error, never a part of the file.
    const FIELDS: [&str; 12] = [
        "salt",
        "member",
        "kind",
        "text",
        "paths",
        "retracts",
        "reason",
        "session",
        "task",
        "supersedes",
        "roots",
        "marker",
    ];
    let line = file.split(|b| *b == b'\n').nth(line.checked_sub(1)?)?;
    let name = line.split(|b| *b == b' ').next()?;
    FIELDS.into_iter().find(|field| field.as_bytes() == name)
}

fn scan(env: &Env, project: &Path, text: &[u8]) -> Result<Vec<Finding>> {
    let forge = env.forge.as_deref().ok_or(
        "FORGE_BIN is not set, and nothing is written without FORGE's secret scan; \
         call this as `forge memory`",
    )?;
    // The system would look for a bare name on `PATH`.
    if !forge.is_absolute() {
        return Err("FORGE_BIN is not an absolute path".into());
    }
    let (input, path, _file) =
        hand_over(text).map_err(|e| format!("temporary file for the secret scan: {e}"))?;
    let out = Command::new(forge)
        .args(["secrets", "check", "--file"])
        .arg(path)
        .arg("--json")
        .current_dir(project)
        .stdin(input)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("the FORGE in FORGE_BIN cannot be started: {e}"))?;
    let answer = serde_json::from_slice(&out.stdout)
        .ok()
        .filter(|answer: &Answer| answer.excepted.is_empty() && answer.unscanned.is_empty())
        .filter(|answer| answer.findings.iter().all(|one| is_rule(&one.rule)));
    match (answer, out.status.code()) {
        (Some(answer), Some(0)) if answer.findings.is_empty() => Ok(vec![]),
        (Some(answer), Some(1)) if !answer.findings.is_empty() => Ok(answer.findings),
        _ => Err(
            "the FORGE in FORGE_BIN could not do the secret scan, so nothing was written; it \
             takes FORGE 0.5.0 or later, and `forge secrets` in this project shows what is wrong"
                .into(),
        ),
    }
}

/// The form of a rule's name. Anything else could be a text that was scanned.
fn is_rule(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The text as a file that only FORGE can read, and the path to it there.
///
/// It has no name in any folder. One with a name would stay behind, with a text
/// that nothing has scanned, if someone stops a command that hangs.
#[cfg(unix)]
fn hand_over(text: &[u8]) -> io::Result<(Stdio, PathBuf, impl Sized)> {
    use std::io::{Seek, Write};
    let mut file = tempfile::tempfile()?;
    file.write_all(text)?;
    file.rewind()?;
    Ok((file.into(), "/dev/stdin".into(), ()))
}

/// Elsewhere it needs a name. The file goes away with the last value.
#[cfg(not(unix))]
fn hand_over(text: &[u8]) -> io::Result<(Stdio, PathBuf, impl Sized)> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(text)?;
    Ok((Stdio::null(), file.path().to_owned(), file))
}
