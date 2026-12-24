//! The command line: `forge memory …`, or `forge-memory …` called directly.

use crate::entry::Kind;
use crate::output::{Outcome, printable};
use crate::skill::Harness;
use crate::{Env, Result, provider, read, skill, write};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, CommandFactory, Parser, Subcommand};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::process::ExitCode;

/// Notes that later work can see, kept in your own Git repositories
#[derive(Debug, Parser)]
#[command(name = "forge-memory", bin_name = "forge memory", version)]
pub struct Cli {
    /// Emit one machine-readable object. `forge --json memory …` does the same
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create a memory: a Git repository of its own below ~/.forge/memory
    Init(Init),
    /// Add the current project to a memory
    Join(Join),
    /// Write an entry for the current project
    Add(Add),
    /// Withdraw an entry of the current project
    Retract(Retract),
    /// Show the current entries of this project
    List(List),
    /// Check every file of a memory
    Verify(Verify),
    /// Answer a request of FORGE for notes. FORGE runs this, not you
    Context(Context),
    /// Install the instructions for agents in your harnesses
    Skill(Skill),
}

#[derive(Debug, Args)]
pub struct Init {
    /// The memory's name. It stays on this machine
    pub name: String,
    /// Write. Without it the command only shows what it would do
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct Join {
    /// The memory's name
    pub name: String,
    /// The project's name inside the memory
    #[arg(long = "as", value_name = "MEMBER")]
    pub member: String,
    /// A commit that all branches of this project have and the one it was forked
    /// from does not, such as its first own commit on the main branch
    #[arg(long, value_name = "COMMIT")]
    pub marker: Option<String>,
    /// Write. Without it the command only shows what it would do
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct Add {
    /// What the entry tells
    #[arg(long, value_enum)]
    pub kind: Kind,
    /// One line of at most 1024 bytes with at least one letter or digit. Write
    /// --text=VALUE if it starts with a dash
    #[arg(long)]
    pub text: String,
    /// A file or folder the entry is about. Without one it covers the project
    #[arg(long = "path", value_name = "PATH")]
    pub paths: Vec<String>,
    /// The address of a current entry that this one replaces
    #[arg(long, value_name = "ADDRESS")]
    pub supersedes: Vec<String>,
    /// The FORGE session the entry comes from
    #[arg(long)]
    pub session: Option<String>,
    /// The task of that session
    #[arg(long, requires = "session")]
    pub task: Option<String>,
    /// Write. Without it the command only shows what it would do
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct Retract {
    /// The entry's address, or at least its first eight digits
    pub address: String,
    /// Why the entry no longer holds: one line of at most 1024 bytes with at
    /// least one letter or digit
    #[arg(long)]
    pub reason: String,
    /// Write. Without it the command only shows what it would do
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Args)]
pub struct List {
    /// Only entries that concern this file or folder
    #[arg(long = "path", value_name = "PATH")]
    pub paths: Vec<String>,
    /// Also show replaced and withdrawn entries
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct Verify {
    /// The memory's name. Without it the command checks all
    pub name: Option<String>,
}

#[derive(Debug, Args)]
pub struct Context {
    /// The memory's name
    pub name: String,
}

#[derive(Debug, Args)]
pub struct Skill {
    /// Without a name: those that already have the skill
    #[arg(value_enum)]
    pub harnesses: Vec<Harness>,
    /// Exit with 1 unless every file is current. Never write
    #[arg(long, conflicts_with = "apply")]
    pub check: bool,
    /// Write. Without it the command only shows what it would do
    #[arg(long)]
    pub apply: bool,
}

/// Run the process: parse, call the command, print its result.
pub fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let forced = std::env::var_os("FORGE_JSON").is_some_and(|value| value == "1");
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => return usage(error, &args, forced || asks_for_json(&args)),
    };
    let json = forced || cli.json;
    // FORGE reads the answer from stdout and a failure from stderr, whatever
    // form is asked for.
    if let Command::Context(args) = &cli.command {
        let answer = Env::from_process()
            .and_then(|env| provider::context(&env, args, std::io::stdin().lock()));
        return match answer {
            Ok(value) => print(&value.to_string(), true),
            Err(message) => fail(&message, false),
        };
    }
    match Env::from_process().and_then(|env| run(&env, &cli.command)) {
        Ok(outcome) if json => print(&outcome.json.to_string(), outcome.ok),
        Ok(outcome) => print(&outcome.text, outcome.ok),
        Err(message) => fail(&message, json),
    }
}

fn run(env: &Env, command: &Command) -> Result<Outcome> {
    match command {
        Command::Init(args) => write::init(env, args),
        Command::Join(args) => write::join(env, args),
        Command::Add(args) => write::add(env, args),
        Command::Retract(args) => write::retract(env, args),
        Command::List(args) => read::list(env, args),
        Command::Verify(args) => read::verify(env, args),
        Command::Skill(args) => skill::skill(env, args),
        Command::Context(_) => Err("context answers FORGE only".into()),
    }
}

/// The arguments that can be options. After `--` nothing is one.
fn options(args: &[OsString]) -> impl Iterator<Item = &OsString> {
    args.iter()
        .skip(1)
        .take_while(|arg| *arg != OsStr::new("--"))
}

/// Whether arguments that do not parse ask for JSON.
fn asks_for_json(args: &[OsString]) -> bool {
    options(args).any(|arg| arg == OsStr::new("--json"))
}

/// Help and version are results. Anything else is an error in one line; clap
/// explains it in several, with the usage after an empty line.
///
/// No error repeats a value that someone typed. FORGE writes the error of a
/// provider that is registered wrongly into packets and records, and the value
/// can be the name of a memory.
fn usage(mut error: clap::Error, args: &[OsString], json: bool) -> ExitCode {
    let message = match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            return print(error.to_string().trim_end(), true);
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand | ErrorKind::MissingSubcommand => {
            "name a command".into()
        }
        ErrorKind::InvalidSubcommand => {
            let cli = Cli::command();
            let names: Vec<_> = cli.get_subcommands().map(|one| one.get_name()).collect();
            format!("unknown command; expected one of {}", names.join(", "))
        }
        ErrorKind::UnknownArgument => unexpected(&error, args),
        _ => {
            // An empty one stands for a value that is missing.
            let value = error.get(ContextKind::InvalidValue);
            if matches!(value, Some(ContextValue::String(value)) if !value.is_empty()) {
                error.insert(ContextKind::InvalidValue, ContextValue::String("…".into()));
            }
            let shown = error.to_string();
            let lines = shown.lines().map(str::trim);
            let lines: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
            lines.join(" ").trim_start_matches("error: ").to_owned()
        }
    };
    fail(&format!("{message}; see `forge memory --help`"), json)
}

/// What is wrong with an argument that the command does not know.
fn unexpected(error: &clap::Error, args: &[OsString]) -> String {
    let unknown = match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(unknown)) => unknown.as_str(),
        _ => "",
    };
    let begins = |arg: &OsString| arg.to_string_lossy().starts_with(unknown);
    let dashed = unknown.starts_with('-');
    // `--text "-x …"` reads as an option of its own.
    for option in ["--text", "--reason"] {
        let mut pairs = args.windows(2);
        if dashed && pairs.any(|pair| pair[0] == *option && begins(&pair[1])) {
            return format!(
                "the value of {option} starts with a dash; write a value like that as \
                 {option}=VALUE"
            );
        }
    }
    // Clap leaves out what follows a `=`. Anything but a plain name is a value.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if dashed && unknown.chars().all(plain) && options(args).any(begins) {
        format!("unexpected argument '{unknown}'")
    } else {
        "unexpected argument; a value with spaces needs quotes".into()
    }
}

/// A reader that went away, such as `head`, is no failure of the command. A
/// result that got lost in any other way is.
fn print(text: &str, ok: bool) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let written = writeln!(out, "{text}").and_then(|()| out.flush());
    if let Err(e) = written
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        return fail(&format!("the result could not be written: {e}"), false);
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn fail(message: &str, json: bool) -> ExitCode {
    if json {
        return print(&serde_json::json!({"error": message}).to_string(), false);
    }
    // `eprintln!` would panic when nobody reads stderr any more.
    let _ = writeln!(std::io::stderr(), "forge memory: {}", printable(message));
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn json_is_not_an_option_after_two_dashes() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(asks_for_json(&args(&["m", "list", "--json", "--nope"])));
        assert!(!asks_for_json(&args(&["m", "list", "--", "--json"])));
        assert!(!asks_for_json(&args(&["--json", "list"])));
    }
}
