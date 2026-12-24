//! Shared by the integration tests: a home directory, projects and the built
//! binary, all apart from the user's own files and Git settings.

// Every test file uses its own part of this module.
#![allow(dead_code)]

use forge_memory::entry::{Address, Content, Date, Entry, Kind, Record};
use forge_memory::store::{Member, new_memory};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

pub struct Sandbox {
    pub root: PathBuf,
    pub home: PathBuf,
    _tmp: TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        Self {
            root,
            home,
            _tmp: tmp,
        }
    }

    /// `program` in `dir`, with this sandbox as home and neutral Git settings.
    /// Whatever the test run has is gone: `FORGE_*`, and every `GIT_*`, which
    /// can carry a signing key, hooks or the repository of a calling Git.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>, dir: &Path) -> Command {
        let mut cmd = Command::new(program);
        for (name, _) in std::env::vars_os() {
            let inherited = name.to_string_lossy();
            if inherited.starts_with("GIT_") || inherited.starts_with("FORGE_") {
                cmd.env_remove(&name);
            }
        }
        cmd.current_dir(dir)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // The sandbox may lie inside a repository; Git must not find it.
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .env("GIT_AUTHOR_NAME", "Memory Test")
            .env("GIT_COMMITTER_NAME", "Memory Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        cmd
    }

    /// The built binary with `args`, not started yet.
    pub fn memory(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_forge-memory"), dir);
        cmd.args(args);
        cmd
    }

    /// Run with `--json` and parse the object, whatever the exit code is.
    pub fn json(&self, dir: &Path, args: &[&str]) -> (Value, i32) {
        let out = self.memory(dir, args).arg("--json").output().unwrap();
        let value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", shown(&out)));
        (value, out.status.code().unwrap())
    }

    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.command("git", dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", shown(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A project with one commit, below the sandbox.
    pub fn project(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        self.git(&dir, &["init", "-q", "-b", "main"]);
        self.commit(&dir, "README.md", name);
        dir
    }

    /// Write `file` and commit it. Returns the commit.
    pub fn commit(&self, dir: &Path, file: &str, text: &str) -> String {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self.git(dir, &["add", "--", file]);
        self.git(dir, &["commit", "-q", "-m", "fixture"]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// Write several files and commit them together. Returns the commit.
    pub fn commit_all(&self, dir: &Path, files: &BTreeMap<String, Vec<u8>>) -> String {
        for (file, content) in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "-m", "fixture"]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    // Memories, made without the commands under test. `commit` in the folder
    // of a memory adds any other file, and `git` with `rm` takes one away.

    /// The folder of the memory `name`.
    pub fn memory_dir(&self, name: &str) -> PathBuf {
        self.home.join(".forge/memory").join(name)
    }

    /// A memory with its first commit and without members. Returns its folder.
    pub fn new_memory(&self, name: &str) -> PathBuf {
        let dir = self.memory_dir(name);
        fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q", "-b", "main"]);
        self.commit_all(&dir, &new_memory());
        dir
    }

    /// Make `project` a member with the roots that it has at `HEAD`.
    pub fn new_member(&self, memory: &str, member: &str, project: &Path, marker: Option<&str>) {
        let roots = self.git(project, &["rev-list", "--max-parents=0", "HEAD"]);
        let content = Member {
            roots: roots.lines().map(str::to_owned).collect(),
            marker: marker.map(str::to_owned),
        };
        let file = (Member::path(member).unwrap(), content.to_bytes().unwrap());
        self.commit_all(&self.memory_dir(memory), &[file].into());
    }

    /// Commit records together. Returns their addresses in the same order.
    /// Nothing checks that their members and references exist.
    pub fn new_records(&self, memory: &str, records: &[Record]) -> Vec<Address> {
        let bytes: Vec<_> = records.iter().map(|one| one.to_bytes().unwrap()).collect();
        let addresses: Vec<_> = bytes.iter().map(|bytes| Address::of(bytes)).collect();
        let paths = addresses.iter().map(Address::path);
        self.commit_all(&self.memory_dir(memory), &paths.zip(bytes).collect());
        addresses
    }
}

/// A record of `member` from this day of January 2026.
pub fn record(member: &str, day: u8, content: Content) -> Record {
    let mut record = Record::new(member, content).unwrap();
    record.date = Date::parse(&format!("2026-01-{day:02}T09:00:00Z")).unwrap();
    record
}

/// A fact. Without paths it is about the whole project.
pub fn fact(text: &str, paths: &[&str], supersedes: &[Address]) -> Content {
    Content::Entry(Entry {
        kind: Kind::Fact,
        text: text.into(),
        paths: paths.iter().map(|path| path.to_string()).collect(),
        session: None,
        task: None,
        supersedes: supersedes.to_vec(),
    })
}

pub fn retraction(retracts: Address, reason: &str) -> Content {
    Content::Retraction {
        retracts,
        reason: reason.into(),
    }
}

pub fn shown(out: &Output) -> String {
    format!(
        "{}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
