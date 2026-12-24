//! Shared memory for FORGE: notes that later work can see, kept in the
//! user's own Git repositories.

pub mod cli;
pub mod entry;
pub mod git;
pub mod output;
pub mod provider;
pub mod read;
pub mod scan;
pub mod skill;
pub mod store;
pub mod write;

use std::env;
use std::path::PathBuf;

/// Errors are one line for the person or agent who called the command.
pub type Result<T> = std::result::Result<T, String>;

/// What a command takes from the process around it. Commands read nothing
/// else from the environment, so tests can call them side by side.
#[derive(Clone, Debug)]
pub struct Env {
    /// The user's home directory, an absolute path; memories live below
    /// `.forge/memory`.
    pub home: PathBuf,
    /// The working directory: a checkout of the current project.
    pub dir: PathBuf,
    /// The calling FORGE, from `FORGE_BIN`. `PATH` is never searched for one,
    /// because other tools are called `forge` too.
    pub forge: Option<PathBuf>,
    /// `XDG_CONFIG_HOME` as it is set. Only `skill` uses it, for OpenCode, and
    /// refuses a relative path.
    pub config: Option<PathBuf>,
    /// This program, for the lines that register it with FORGE.
    pub program: PathBuf,
}

impl Env {
    pub fn from_process() -> Result<Self> {
        let dir = env::current_dir().map_err(|e| format!("working directory: {e}"))?;
        let path = |name: &str| {
            env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let (name, home) = ["HOME", "USERPROFILE"]
            .into_iter()
            .find_map(|name| Some((name, path(name)?)))
            .ok_or("no user home directory")?;
        // Taken from the working directory, it would be a folder in a project.
        if !home.is_absolute() {
            return Err(format!("{name} is not an absolute path"));
        }
        Ok(Self {
            home,
            forge: path("FORGE_BIN"),
            config: path("XDG_CONFIG_HOME"),
            program: env::current_exe().map_err(|e| format!("this program: {e}"))?,
            dir,
        })
    }

    /// The folder with one checkout per memory.
    pub fn memories(&self) -> PathBuf {
        self.home.join(".forge").join("memory")
    }
}

/// The error for what the format reserves and this version does not do.
pub(crate) fn not_implemented<T>() -> Result<T> {
    Err("not implemented".into())
}
