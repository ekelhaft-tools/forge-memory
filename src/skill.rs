//! `skill`: install the instructions for agents in the user's harnesses.

use crate::cli::Skill;
use crate::output::{Outcome, printable, unsafe_in_text};
use crate::{Env, Result};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// The skill, with `{{forge}}` where the path of the calling FORGE belongs.
const TEMPLATE: &str = include_str!("../skill/SKILL.md");

/// The harnesses FORGE knows, by the names `forge install` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, clap::ValueEnum)]
pub enum Harness {
    Opencode,
    #[value(alias = "claude-code")]
    Claude,
    Codex,
    Cursor,
    Gemini,
    #[value(alias = "agy")]
    Antigravity,
    Copilot,
    Kiro,
}

impl Harness {
    /// The harness's user-level folder, as `forge install --global` has it.
    fn base(self, env: &Env) -> PathBuf {
        let home = &env.home;
        match self {
            Self::Opencode => env
                .config
                .clone()
                .unwrap_or_else(|| home.join(".config"))
                .join("opencode"),
            Self::Claude => home.join(".claude"),
            Self::Codex => home.join(".agents"),
            Self::Cursor => home.join(".cursor"),
            Self::Gemini => home.join(".gemini"),
            Self::Antigravity => home.join(".gemini").join("config"),
            Self::Copilot => home.join(".copilot"),
            Self::Kiro => home.join(".kiro"),
        }
    }

    fn name(self) -> String {
        self.to_possible_value()
            .map(|value| value.get_name().to_owned())
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Missing,
    Current,
    /// Written by this command, with another text or another FORGE.
    Outdated,
    /// Anything else. The user has to look at it.
    Conflict,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Current => "current",
            Self::Outdated => "outdated",
            Self::Conflict => "conflict",
        }
    }
}

/// The skill's place in one harness, and what is there.
struct Place {
    harness: Harness,
    /// The two folders above the skill's own. The user may link them.
    base: PathBuf,
    skills: PathBuf,
    /// The skill's own folder and its file. Only this command makes them.
    folder: PathBuf,
    path: PathBuf,
    /// Where the file really lies, if a link leads elsewhere.
    target: Option<PathBuf>,
    state: State,
    /// Why it is a conflict, or why it could not be written.
    reason: Option<String>,
    /// What this call did, for a person.
    done: Option<&'static str>,
}

/// Install the skill, or show with `--check` or without `--apply` what is
/// there. One harness never keeps another from its file.
pub fn skill(env: &Env, args: &Skill) -> Result<Outcome> {
    let content = content(env.forge.as_deref())?;
    let mut harnesses = args.harnesses.clone();
    if harnesses.is_empty() {
        harnesses = Harness::value_variants().to_vec();
    }
    harnesses.sort();
    harnesses.dedup();
    // Taken from the working directory, it would be a folder in a project.
    let config = env.config.as_ref();
    if harnesses.contains(&Harness::Opencode) && config.is_some_and(|path| !path.is_absolute()) {
        return Err("XDG_CONFIG_HOME is not an absolute path".into());
    }
    let mut places: Vec<Place> = harnesses
        .into_iter()
        .map(|harness| Place::new(harness, env))
        .collect();
    if args.harnesses.is_empty() {
        places.retain(Place::has_file);
        if places.is_empty() {
            return Err(
                "no harness has the skill yet; name one, e.g. `forge memory skill claude`".into(),
            );
        }
    }
    // Two harnesses can lead to one file through a link. Each is looked at
    // after the one before it was written, so the second finds it current.
    for place in &mut places {
        place.look(&content);
        if args.apply {
            place.install(&content);
        }
    }
    let ready = places.iter().all(|p| p.state == State::Current);
    let files: Vec<Value> = places.iter().map(Place::json).collect();
    let mut lines: Vec<String> = places.iter().map(Place::line).collect();
    let preview = !args.apply && !args.check;
    if preview && places.iter().any(Place::writable) {
        lines.push(
            "Nothing was written. --apply installs what is missing and updates what is outdated."
                .into(),
        );
    }
    let mut outcome = Outcome::new(
        json!({"applied": args.apply, "ready": ready, "files": files}),
        lines.join("\n"),
    );
    // A preview may find work to do, but not work that --apply would refuse.
    outcome.ok = ready || (preview && places.iter().all(|p| p.state != State::Conflict));
    Ok(outcome)
}

impl Place {
    fn new(harness: Harness, env: &Env) -> Self {
        let base = harness.base(env);
        let skills = base.join("skills");
        let folder = skills.join("forge-memory");
        let path = folder.join("SKILL.md");
        Self {
            harness,
            target: target(&path, &env.home),
            path,
            base,
            skills,
            folder,
            state: State::Missing,
            reason: None,
            done: None,
        }
    }

    /// Whether something is at the file's place. If that cannot be told, it
    /// counts, so that a check without names does not pass over it.
    fn has_file(&self) -> bool {
        !self.path.symlink_metadata().is_err_and(|e| absent(&e))
    }

    fn writable(&self) -> bool {
        matches!(self.state, State::Missing | State::Outdated)
    }

    fn look(&mut self, content: &str) {
        (self.state, self.reason) = match self.inspect(content) {
            Ok(state) => (state, None),
            Err(reason) => (State::Conflict, Some(reason)),
        };
    }

    /// The state, or the reason for a conflict.
    ///
    /// People keep their harness or skills folder elsewhere, for example with
    /// their dotfiles, and link it. That link is their choice of a place. A
    /// link in place of the skill itself is not: this command never makes one,
    /// and writing through it would change a file that belongs elsewhere.
    fn inspect(&self, content: &str) -> Result<State> {
        for folder in [&self.base, &self.skills, &self.folder] {
            match folder.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State::Missing),
                Err(e) => return Err(at(folder, &e)),
                Ok(found) if found.is_symlink() && *folder == self.folder => {
                    return Err(format!("{} is a symbolic link", folder.display()));
                }
                // Follows a link, so one that leads nowhere is caught too.
                Ok(_) if !folder.is_dir() => {
                    return Err(format!("{} is not a folder", folder.display()));
                }
                Ok(_) => {}
            }
        }
        match self.path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State::Missing),
            Err(e) => return Err(at(&self.path, &e)),
            Ok(found) if found.is_symlink() => return Err("the file is a symbolic link".into()),
            Ok(found) if !found.is_file() => return Err("this is not a regular file".into()),
            Ok(_) => {}
        }
        let raw = fs::read(&self.path).map_err(|e| at(&self.path, &e))?;
        // Git may check out linked dotfiles with other line endings.
        let raw = String::from_utf8(raw).map(|raw| raw.replace("\r\n", "\n"));
        match raw {
            Ok(raw) if raw == content => Ok(State::Current),
            Ok(raw) if sealed(&raw) => Ok(State::Outdated),
            _ => Err(
                "it was edited or comes from elsewhere; keep what you need and remove the file"
                    .into(),
            ),
        }
    }

    fn install(&mut self, content: &str) {
        let before = self.state;
        if !self.writable() {
            return;
        }
        let written = self.write(content);
        // Report what is there now, also if another process was faster.
        self.look(content);
        match written {
            Ok(()) if before == State::Missing => self.done = Some("installed"),
            Ok(()) => self.done = Some("updated"),
            Err(_) if self.state == State::Current => {}
            Err(reason) => self.reason = Some(reason),
        }
    }

    /// Put a complete file in place in one step. A harness may read it at any
    /// moment, and a failure must leave the earlier one.
    fn write(&self, content: &str) -> Result<()> {
        let failed = |e: io::Error| at(&self.folder, &e);
        fs::create_dir_all(&self.folder).map_err(failed)?;
        let mut options = tempfile::Builder::new();
        options.prefix(".SKILL.md-");
        // Temporary files are private by default. This one becomes an ordinary
        // file, for which the user's umask decides.
        #[cfg(unix)]
        options.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
        let mut file = options.tempfile_in(&self.folder).map_err(failed)?;
        if self.state == State::Outdated {
            let kept = fs::metadata(&self.path).map_err(failed)?.permissions();
            file.as_file().set_permissions(kept).map_err(failed)?;
        }
        file.write_all(content.as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .map_err(failed)?;
        if self.inspect(content).ok() != Some(self.state) {
            return Err("it changed in the meantime; repeat the command".into());
        }
        if self.state == State::Missing {
            file.persist_noclobber(&self.path)
        } else {
            file.persist(&self.path)
        }
        .map(drop)
        .map_err(|e| failed(e.error))
    }

    fn json(&self) -> Value {
        let mut file = json!({
            "harness": self.harness.name(),
            "path": self.path.to_string_lossy(),
            "state": self.state.name(),
        });
        if let Some(target) = &self.target {
            file["target"] = json!(target.to_string_lossy());
        }
        if let Some(reason) = &self.reason {
            file["reason"] = json!(reason);
        }
        file
    }

    fn line(&self) -> String {
        let word = self.done.unwrap_or(self.state.name());
        let mut line = format!("{}: {word}: {}", self.harness.name(), self.path.display());
        if let Some(target) = &self.target {
            line.push_str(&format!(" -> {}", target.display()));
        }
        if let Some(reason) = &self.reason {
            line.push_str(": ");
            line.push_str(reason);
        }
        printable(&line)
    }
}

/// Where a file really lies, if that is not where it seems to be. The file
/// names the user's FORGE, and a linked folder often belongs to a repository, so
/// the user should see it. A home directory that is a link itself is no news.
fn target(path: &Path, home: &Path) -> Option<PathBuf> {
    let seems = match path.strip_prefix(home) {
        Ok(below) => home.canonicalize().ok()?.join(below),
        Err(_) => path.to_owned(),
    };
    let there = path.parent()?.ancestors().find(|folder| folder.exists())?;
    let rest = path.strip_prefix(there).ok()?;
    let real = there.canonicalize().ok()?.join(rest);
    (real != seems).then_some(real)
}

fn absent(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn at(path: &Path, e: &io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// The skill for the calling FORGE, the same in every harness.
fn content(forge: Option<&Path>) -> Result<String> {
    let forge = forge.ok_or("FORGE_BIN is not set; call this as `forge memory skill`")?;
    // Agents run the skill's commands in any folder.
    if !forge.is_absolute() {
        return Err("FORGE_BIN is not an absolute path".into());
    }
    let path = forge.to_str().ok_or("FORGE_BIN is not UTF-8")?;
    // The path stands in single quotes in a shell command in Markdown.
    // FORGE refuses the quotes and controls for its own skills too.
    if path.contains(['\'', '`', '$']) || path.chars().any(unsafe_in_text) {
        return Err("FORGE_BIN has characters that the skill cannot quote; \
                    move FORGE to a path without ', ` and $"
            .into());
    }
    let body = TEMPLATE.replace("{{forge}}", &format!("'{path}'"));
    let seal = seal(&body);
    Ok(body + &seal)
}

/// The closing line. It shows whether a file is still as this command wrote
/// it, so that an update never discards an edit. It proves no origin. Later
/// versions have to recognise the lines that earlier ones wrote.
fn seal(body: &str) -> String {
    let digest = blake3::hash(body.as_bytes()).to_hex();
    format!("<!-- forge-memory-skill:1 {digest} -->\n")
}

fn sealed(raw: &str) -> bool {
    raw.strip_suffix('\n')
        .and_then(|lines| lines.rfind('\n'))
        .map(|end| raw.split_at(end + 1))
        .is_some_and(|(body, last)| last == seal(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORGE: &str = "/opt/tools/bin/forge";

    fn place(home: &Path) -> Place {
        let env = Env {
            home: home.to_owned(),
            dir: home.to_owned(),
            forge: None,
            config: None,
            program: PathBuf::new(),
        };
        Place::new(Harness::Claude, &env)
    }

    fn text(forge: &str) -> String {
        content(Some(Path::new(forge))).unwrap()
    }

    #[test]
    fn a_file_that_changes_after_the_look_is_not_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let mut place = place(home.path());
        for before in ["", &text("/old/forge")] {
            if !before.is_empty() {
                fs::write(&place.path, before).unwrap();
            }
            place.look(&text(FORGE));
            assert!(place.writable());
            fs::create_dir_all(&place.folder).unwrap();
            fs::write(&place.path, "mine\n").unwrap();
            place.install(&text(FORGE));
            assert_eq!(place.state, State::Conflict);
            assert!(place.reason.as_ref().unwrap().contains("meantime"));
            assert_eq!(fs::read_to_string(&place.path).unwrap(), "mine\n");
            assert_eq!(fs::read_dir(&place.folder).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_file_that_another_process_installed_first_is_current() {
        let home = tempfile::tempdir().unwrap();
        let (mut slow, mut fast) = (place(home.path()), place(home.path()));
        slow.look(&text(FORGE));
        fast.look(&text(FORGE));
        fast.install(&text(FORGE));
        slow.install(&text(FORGE));
        assert_eq!(
            (slow.state, slow.reason, slow.done),
            (State::Current, None, None)
        );
    }
}
