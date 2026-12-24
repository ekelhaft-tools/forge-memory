//! Git: read a memory at a commit, and commit to it.
//!
//! Every call runs the user's `git` without a shell. None contacts a remote; only
//! a hook of the user can.

use crate::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long a write waits for another one to finish.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// How long a write waits for a foreign Git process to let go of the index.
const INDEX_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(20);
/// How much of Git's explanation an error repeats, in characters. A hook can
/// print pages.
const COMPLAINT: usize = 600;

/// A checkout: a memory or a project.
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    /// Of this checkout: a linked worktree has one of its own.
    git_dir: PathBuf,
    shallow: bool,
}

/// What [`Repo::files`] reads at most.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// A tree with more files, or with absurdly many folders, is an error,
    /// before any file is read.
    pub files: usize,
    /// A larger file is listed without its content.
    pub bytes: u64,
}

/// One path of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// As the commit has it, so it can be any text. The paths with content are
    /// all different, relative and without `.`, `..` and `.git`.
    pub path: String,
    /// The exact bytes, or why there are none: the path is no regular file, is
    /// no path for a checkout, or the content is too large or missing. The
    /// reason does not repeat the path.
    pub content: Result<Vec<u8>>,
}

/// What a command commits to a memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// New and replaced files with their exact content. The paths are relative
    /// to the top level, with `/` between the parts.
    pub files: BTreeMap<String, Vec<u8>>,
    pub message: String,
}

impl Repo {
    /// The checkout that `dir` lies in, whether it has a commit or not.
    pub fn open(dir: &Path) -> Result<Self> {
        // A missing folder would otherwise read as a missing `git`.
        fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let told = text(
            &mut git(dir),
            &[
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--is-shallow-repository",
            ],
        )
        .map_err(|e| format!("{} is not in a Git checkout: {e}", dir.display()))?;
        let [root, git_dir, shallow] = told.lines().collect::<Vec<_>>()[..] else {
            return Err(format!(
                "{}: a path with a line break is not supported",
                dir.display()
            ));
        };
        Ok(Self {
            root: root.into(),
            git_dir: git_dir.into(),
            shallow: shallow == "true",
        })
    }

    /// The checkout whose top level is `dir`. A folder inside another checkout,
    /// such as a home directory that is kept in Git, is an error.
    pub fn at(dir: &Path) -> Result<Self> {
        let repo = Self::open(dir)?;
        if dir.canonicalize().ok() == repo.root.canonicalize().ok() {
            return Ok(repo);
        }
        Err(format!(
            "{} is no Git repository of its own, only a folder in {}",
            dir.display(),
            repo.root.display()
        ))
    }

    /// Create the folder `dir` with an empty repository. It must not exist.
    pub fn init(dir: &Path) -> Result<Self> {
        let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        fs::create_dir(dir).map_err(failed)?;
        text(&mut git(dir), &["init", "-q"])
            .and_then(|_| Self::at(dir))
            .inspect_err(|_| {
                // Only this call has put anything into the folder.
                let _ = fs::remove_dir_all(dir);
            })
    }

    /// The top level.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the history is cut off, so that [`Repo::roots`] would name the
    /// wrong commits.
    pub fn is_shallow(&self) -> bool {
        self.shallow
    }

    /// The commit at `HEAD`, or `None` as long as there is no commit. A `HEAD`
    /// that Git cannot read is an error.
    pub fn head(&self) -> Result<Option<String>> {
        if let Some(commit) = self.find("HEAD")? {
            return Ok(Some(commit));
        }
        let unborn = ask(&mut self.git(), &["rev-parse", "--verify", "--quiet", "HEAD"])?.is_none()
            // Fails for a branch that exists but holds no object name.
            && self.branch()?.is_some();
        if unborn {
            return Ok(None);
        }
        Err(format!(
            "HEAD of {} names no commit that the repository has",
            self.root.display()
        ))
    }

    /// The full name of the commit that `revision` stands for.
    pub fn commit(&self, revision: &str) -> Result<String> {
        self.find(revision)?
            .ok_or_else(|| format!("{revision} is no commit in {}", self.root.display()))
    }

    /// The commits without a parent in the history of `commit`, sorted.
    pub fn roots(&self, commit: &str) -> Result<Vec<String>> {
        full(commit)?;
        let listed = text(&mut self.git(), &["rev-list", "--max-parents=0", commit])?;
        let roots: BTreeSet<_> = listed.lines().map(str::to_owned).collect();
        Ok(roots.into_iter().collect())
    }

    /// Whether `commit` is `head` or in its history. A name that the
    /// repository does not have, or not as a commit, is not. A `head` that it
    /// does not have is an error.
    pub fn history_has(&self, head: &str, commit: &str) -> Result<bool> {
        full(head)?;
        full(commit)?;
        // Of the ways to ask for an object, this one never tries to download it.
        let known = text(
            &mut self.git(),
            &[
                "rev-list",
                "--ignore-missing",
                "--missing=allow-any",
                "--no-walk",
                commit,
            ],
        )?;
        if !known.trim().eq_ignore_ascii_case(commit) {
            return Ok(false);
        }
        let found = ask(
            &mut self.git(),
            &["merge-base", "--is-ancestor", commit, head],
        )?;
        Ok(found.is_some())
    }

    /// All files of `commit`, whatever the checkout holds.
    pub fn files(&self, commit: &str, limits: Limits) -> Result<Vec<File>> {
        full(commit)?;
        let mut names = String::new();
        let mut paths = BTreeSet::new();
        let mut files = Vec::new();
        // With the folders (`-t`): a few nested trees can stand for more paths
        // than anyone can list, without a single file. The list shows that.
        let args = ["ls-tree", "-r", "-t", "-l", "-z", "--full-tree", commit];
        let (listed, end) = start(self.git().args(args), b"", |out| {
            records(BufReader::new(out), limits.files)
        })?;
        let listed = listed.ok_or_else(|| {
            format!(
                "{} holds more than {} files, or far too many folders",
                self.root.display(),
                limits.files
            )
        })?;
        end.good("ls-tree")?;
        for record in listed {
            let (path, blob) = entry(&record, limits.bytes)?;
            let blob = if paths.insert(path.clone()) {
                blob
            } else {
                Err("the path is there more than once".into())
            };
            files.push(File {
                path,
                content: blob.map(|name| {
                    names.push_str(name);
                    names.push('\n');
                    Vec::new()
                }),
            });
        }
        let answers = feed(
            &mut self.git(),
            &["cat-file", "--batch", "--buffer"],
            names.as_bytes(),
        )?;
        let mut rest = answers.as_slice();
        for file in files.iter_mut().filter(|file| file.content.is_ok()) {
            file.content = answer(&mut rest)?;
        }
        Ok(files)
    }

    /// Commit a change on top of `HEAD`, as the user: their identity, signing
    /// and hooks apply. Returns the commit that holds the change.
    ///
    /// `decide` gets the commit at `HEAD`, or `None` in a new repository, and
    /// runs while no other write can happen. It loads the state at that commit
    /// again and says what to write, or refuses. The user can still commit in
    /// the meantime; the change then goes on top.
    ///
    /// The commit holds exactly the given bytes and nothing that the user has
    /// staged. If none is made, files and index get their earlier content back.
    /// Only what was staged for a file that already had the new bytes is dropped.
    /// History is never rewritten: an error that comes later names the commit.
    pub fn write(&self, decide: impl FnOnce(Option<&str>) -> Result<Change>) -> Result<String> {
        self.write_within(LOCK_WAIT, decide)
    }

    fn write_within(
        &self,
        wait: Duration,
        decide: impl FnOnce(Option<&str>) -> Result<Change>,
    ) -> Result<String> {
        let _lock = self.lock(wait)?;
        let dirty = self.settled()?;
        let head = self.head()?;
        let change = decide(head.as_deref())?;
        if change.files.is_empty() {
            return Err("nothing to write".into());
        }
        change.files.keys().try_for_each(|path| portable(path))?;
        let paths: Vec<_> = change.files.keys().map(String::as_str).collect();
        let old = self.blobs(head.as_deref(), &paths)?;
        let now = self.head()?;
        if now != head && self.blobs(now.as_deref(), &paths)? != old {
            return Err(format!(
                "{} got another commit at the same time; try again",
                self.root.display()
            ));
        }
        let mut undo = Vec::new();
        match self.prepare(&change.files, &paths, &dirty, &old, &mut undo) {
            Ok(new) => self.commit_only(&change.message, &paths, &old, &new, undo),
            Err(error) => Err(self.undone(undo, Ok(()), error)),
        }
    }

    /// Bring the files into the checkout and stage them. Returns their blobs.
    /// `undo` collects how to take the files back.
    fn prepare(
        &self,
        files: &BTreeMap<String, Vec<u8>>,
        paths: &[&str],
        dirty: &BTreeSet<String>,
        old: &Blobs,
        undo: &mut Vec<Undo>,
    ) -> Result<Blobs> {
        for (path, new) in files {
            let there = self.on_disk(path)?;
            if there.as_ref() == Some(new) {
                // A write that was killed can leave exactly this file behind.
                continue;
            }
            // Anything else that is not committed is the user's.
            if dirty.contains(path) || (there.is_some() && !old.contains_key(path)) {
                return Err(format!(
                    "{path} in {} has content that is not committed; commit or remove it first",
                    self.root.display()
                ));
            }
            self.place(path, new, there, undo)?;
        }

        let mut new = Blobs::new();
        for (path, content) in files {
            // Content from stdin has no path, so no filter applies to it.
            let name = feed(&mut self.git(), &["hash-object", "--stdin"], content)?;
            let name = String::from_utf8_lossy(&name).trim().to_owned();
            // Git reads the file again when it commits, with the filters.
            let filtered = text(&mut self.git(), &["hash-object", "--", path])?;
            if filtered.trim() != name {
                return Err(format!(
                    "a filter or line ending rule of Git would change {path} in {}; \
                     see `git check-attr -a {path}` there",
                    self.root.display()
                ));
            }
            new.insert(path.clone(), name);
        }
        if new == *old {
            return Err(format!(
                "{} already has exactly this content",
                self.root.display()
            ));
        }
        // `commit --only` does not need the content in the index, only the names.
        // But Git moves the branch before it writes the index. If it is killed
        // in between, an index without the content would make the user's next
        // commit take the change out again. The price is small: a commit that
        // the user makes right now includes the files.
        let args = [&["add", "--force", "--"], paths].concat();
        // Git stages the other files even if it refuses one.
        patiently(|| text(&mut self.git(), &args)).inspect_err(|_| _ = self.unstage(paths))?;
        Ok(new)
    }

    /// Commit the prepared files and nothing else that is staged. Git locks the
    /// index for the whole commit and builds on the `HEAD` that it finds then, so
    /// commits of the user come before or after this one.
    fn commit_only(
        &self,
        message: &str,
        paths: &[&str],
        old: &Blobs,
        new: &Blobs,
        undo: Vec<Undo>,
    ) -> Result<String> {
        let args = [
            "commit",
            "-q",
            "--cleanup=whitespace",
            "-m",
            message,
            "--only",
            "--",
        ];
        let args = [&args, paths].concat();
        let ran = patiently(|| text(&mut users_git(&self.root), &args));

        // Before looking at the history: once the files are not staged any more,
        // no commit of the user can include them.
        let left = match ran {
            Ok(_) => Ok(()),
            Err(_) => self.unstage(paths),
        };
        // Git can fail after it has made the commit, and a hook can change it.
        // Only the content at HEAD tells what has happened.
        let now = self.head().and_then(|head| {
            let blobs = self.blobs(head.as_deref(), paths)?;
            Ok((blobs, head))
        });
        match (ran, now) {
            (Err(error), Ok((now, _))) if now == *old => Err(self.undone(undo, left, error)),
            (ran, Ok((mut now, Some(head)))) => {
                let mut commit = self.last(&head, paths);
                // If Git failed, this can be a commit of the user that has landed right
                // after the files were unstaged. The user's next one would undo it, or
                // has done so by now. An index that could not be reset still has the
                // files.
                if ran.is_err() && left.is_ok() {
                    let again = self.unstage(paths).and_then(|()| {
                        let head = self.head()?.unwrap_or(head);
                        Ok((self.blobs(Some(&head), paths)?, self.last(&head, paths)))
                    });
                    (now, commit) = again.map_err(|left| {
                        format!(
                            "commit {commit} was made, but the index does not follow; run \
                             `git reset -- {}` in {} before the next commit there: {left}",
                            paths.join(" "),
                            self.root.display()
                        )
                    })?;
                }
                if now != *new {
                    return Err(format!(
                        "commit {commit} does not hold what was to be written; a Git hook or \
                         another Git process has changed it. Nothing was taken back: see \
                         `git reflog` in {}",
                        self.root.display()
                    ));
                }
                // A rebase can begin at any time. If it is aborted, the commit
                // is gone again.
                match self.branch() {
                    Ok(Some(_)) => Ok(commit),
                    _ => Err(format!(
                        "commit {commit} was made while another Git process had left the \
                         branch; see `git branch --contains {commit}` in {}",
                        self.root.display()
                    )),
                }
            }
            (ran, now) => Err(format!(
                "it is not certain whether the change was committed; see `git log` in {}: {}",
                self.root.display(),
                ran.err().or(now.err()).unwrap_or("no commit".into())
            )),
        }
    }

    /// Make the index agree with `HEAD` again, whatever that is by now.
    fn unstage(&self, paths: &[&str]) -> Result<()> {
        let args = [&["reset", "-q", "--"], paths].concat();
        patiently(|| text(&mut self.git(), &args)).map(|_| ())
    }

    /// Take the files back, the last one first. Returns `error` with whatever
    /// is left. If the index still has the files, Git may be committing them for
    /// the user, and they stay.
    fn undone(&self, undo: Vec<Undo>, index: Result<()>, error: String) -> String {
        let files = || {
            for step in undo.into_iter().rev() {
                match step {
                    Undo::Remove(path) => match fs::remove_file(&path) {
                        Err(e) if e.kind() != ErrorKind::NotFound => {
                            return Err(format!("{}: {e}", path.display()));
                        }
                        _ => {}
                    },
                    Undo::RemoveFolder(path) => {
                        // Git does not see an empty folder, and one with a file
                        // that someone else put there has to stay.
                        let _ = fs::remove_dir(path);
                    }
                    Undo::Restore(path, old) => self.replace(&path, &old)?,
                }
            }
            Ok(())
        };
        match index.and_then(|()| files()) {
            Ok(()) => error,
            Err(left) => format!("{error}; the new files are still there: {left}"),
        }
    }

    /// The blobs that `commit` has at `paths`.
    fn blobs(&self, commit: Option<&str>, paths: &[&str]) -> Result<Blobs> {
        let Some(commit) = commit else {
            return Ok(Blobs::new());
        };
        let args = ["ls-tree", "-z", "--full-tree", commit, "--"];
        let listed = text(&mut self.git(), &[&args, paths].concat())?;
        Ok(listed
            .split_terminator('\0')
            .filter_map(|record| {
                let (head, path) = record.split_once('\t')?;
                Some((path.to_owned(), head.rsplit(' ').next()?.to_owned()))
            })
            .collect())
    }

    /// The last commit in the history of `head` that changed one of `paths`,
    /// or `head` if Git finds none.
    fn last(&self, head: &str, paths: &[&str]) -> String {
        let args = ["rev-list", "-1", head, "--"];
        text(&mut self.git(), &[&args, paths].concat())
            .ok()
            .map(|commit| commit.trim().to_owned())
            .filter(|commit| !commit.is_empty())
            .unwrap_or_else(|| head.to_owned())
    }

    fn git(&self) -> Command {
        git(&self.root)
    }

    /// The branch at `HEAD`, with or without a commit.
    fn branch(&self) -> Result<Option<String>> {
        ask(&mut self.git(), &["symbolic-ref", "--quiet", "HEAD"])
    }

    fn find(&self, revision: &str) -> Result<Option<String>> {
        let found = ask(
            &mut self.git(),
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ],
        )?;
        // `^main` resolves as well, but to something else than a commit.
        Ok(found
            .map(|name| name.trim().to_owned())
            .filter(|name| full(name).is_ok()))
    }

    /// An exclusive lock for the whole of a write. The system releases it with
    /// the file, so a crash leaves nothing to clean up.
    fn lock(&self, wait: Duration) -> Result<fs::File> {
        let path = self.git_dir.join("forge-memory.lock");
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(failed)?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(POLL);
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(format!(
                        "another command has been writing to {} for {} seconds; try again later",
                        self.root.display(),
                        wait.as_secs()
                    ));
                }
                Err(fs::TryLockError::Error(e)) => return Err(failed(e)),
            }
        }
    }

    /// The tracked paths with changes that are not committed. An error as long
    /// as Git is in the middle of something or `HEAD` is on no branch.
    fn settled(&self) -> Result<BTreeSet<String>> {
        let busy = |what: &str| {
            format!(
                "{} is in the middle of {what}; finish or abort it first",
                self.root.display()
            )
        };
        for (state, what) in [
            ("MERGE_HEAD", "a merge"),
            ("CHERRY_PICK_HEAD", "a cherry-pick"),
            ("rebase-merge", "a rebase"),
            ("rebase-apply", "a rebase"),
        ] {
            if self.git_dir.join(state).exists() {
                return Err(busy(what));
            }
        }
        // The ref format `reftable` has no files for a cherry-pick and a revert.
        // `git commit --only` refuses the first itself, but ends the second. A
        // branch can have the same name, but its full name is another one.
        let args = ["rev-parse", "--verify", "--quiet", "--symbolic-full-name"];
        let revert = ask(&mut self.git(), &[&args[..], &["REVERT_HEAD"]].concat())?;
        if revert.is_some_and(|name| !name.starts_with("refs/")) {
            return Err(busy("a revert"));
        }
        if self.branch()?.is_none() {
            return Err(format!(
                "{} is on no branch, where a new commit would get lost; \
                 run `git switch BRANCH` there first",
                self.root.display()
            ));
        }
        let status = feed(
            &mut self.git(),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=no",
                "--no-renames",
                "--ignore-submodules=all",
            ],
            b"",
        )?;
        let mut dirty = BTreeSet::new();
        for record in String::from_utf8_lossy(&status).split_terminator('\0') {
            let (state, path) = record
                .split_at_checked(3)
                .ok_or("git status: unexpected output")?;
            if state.contains('U') || state == "AA " || state == "DD " {
                return Err(busy("a conflict"));
            }
            dirty.insert(path.to_owned());
        }
        Ok(dirty)
    }

    /// The file at `path` in the checkout. A symbolic link on the way there
    /// could lead out of the memory and is an error.
    fn on_disk(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let mut at = self.root.clone();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            at.push(part);
            let failed = |e: std::io::Error| format!("{}: {e}", at.display());
            let meta = match fs::symlink_metadata(&at) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(failed(e)),
            };
            if meta.is_symlink() {
                return Err(format!("{} is a symbolic link", at.display()));
            }
            if parts.peek().is_some() {
                if !meta.is_dir() {
                    return Err(format!("{} is not a folder", at.display()));
                }
            } else if meta.is_file() {
                return fs::read(&at).map(Some).map_err(failed);
            } else {
                return Err(format!("{} is not a file", at.display()));
            }
        }
        Ok(None)
    }

    /// Write one file of the checkout and note in `undo` how to take it back.
    fn place(
        &self,
        path: &str,
        new: &[u8],
        old: Option<Vec<u8>>,
        undo: &mut Vec<Undo>,
    ) -> Result<()> {
        let target = self.root.join(path);
        let mut folder = self.root.clone();
        for part in Path::new(path).parent().unwrap_or(Path::new("")) {
            folder.push(part);
            match fs::create_dir(&folder) {
                Ok(()) => undo.push(Undo::RemoveFolder(folder.clone())),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("{}: {e}", folder.display())),
            }
        }
        self.replace(&target, new)?;
        undo.push(match old {
            Some(old) => Undo::Restore(target, old),
            None => Undo::Remove(target),
        });
        Ok(())
    }

    /// Write a whole file or nothing. A link that someone puts at `path` in the
    /// meantime is replaced, not followed.
    fn replace(&self, path: &Path, content: &[u8]) -> Result<()> {
        let failed = |e| self.unplaced(path, &e);
        let mut builder = tempfile::Builder::new();
        builder.prefix(".forge-memory-");
        // Temporary files are private by default; this one becomes an ordinary
        // file, subject to the user's umask.
        #[cfg(unix)]
        let ordinary = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        #[cfg(unix)]
        builder.permissions(ordinary);
        // `git add -A` never sees what a crash leaves in the Git directory.
        let mut file = builder.tempfile_in(&self.git_dir).map_err(failed)?;
        file.write_all(content).map_err(failed)?;
        file.persist(path).map(drop).map_err(|e| failed(e.error))
    }

    /// Why the file at `path` could not be written.
    fn unplaced(&self, path: &Path, e: &std::io::Error) -> String {
        if e.kind() == ErrorKind::CrossesDevices {
            return format!(
                "{} is on another file system than its Git directory {}; a memory needs one for both",
                path.display(),
                self.git_dir.display()
            );
        }
        format!("{}: {e}", path.display())
    }
}

/// The name of the blob at each path.
type Blobs = BTreeMap<String, String>;

enum Undo {
    Remove(PathBuf),
    RemoveFolder(PathBuf),
    Restore(PathBuf, Vec<u8>),
}

/// Another Git process, such as the user's, can hold the index for a moment.
fn patiently<T>(mut run: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + INDEX_WAIT;
    loop {
        match run() {
            // The name of the file is the same in every language.
            Err(e) if e.contains("index.lock") && Instant::now() < deadline => thread::sleep(POLL),
            done => return done,
        }
    }
}

/// Check a path that a command wants to write. The names of a memory need no
/// more than these characters, and none of them means anything to Git, to a
/// shell or to a file system.
fn portable(path: &str) -> Result<()> {
    let good = path.split('/').all(|part| {
        !part.is_empty()
            // Covers `.` and `..`; Windows drops a dot at the end.
            && !part.ends_with('.')
            && !part.starts_with('-')
            && !part.eq_ignore_ascii_case(".git")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    });
    if good {
        Ok(())
    } else {
        Err(format!("{path:?} is no path for a file of a memory"))
    }
}

/// Only full names: a short one can become ambiguous, and other text could be
/// read as an option.
fn full(name: &str) -> Result<()> {
    if matches!(name.len(), 40 | 64) && name.bytes().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(format!("{name:?} is no full commit name"))
    }
}

/// Read the records of `ls-tree -rtlz` and return those of files. `None` if
/// there are more than `most`, or if the whole list is absurdly long.
fn records(out: impl BufRead, most: usize) -> std::io::Result<Option<Vec<Vec<u8>>>> {
    let mut out = out.take((most as u64 + 1) * 4096);
    let mut files = Vec::new();
    while files.len() <= most {
        let mut record = Vec::new();
        out.read_until(0, &mut record)?;
        match record.pop() {
            None => return Ok(Some(files)),
            Some(0) if record.starts_with(b"040000 ") => {}
            Some(0) => files.push(record),
            Some(_) => break,
        }
    }
    Ok(None)
}

/// One record of `ls-tree -l`: `MODE TYPE NAME SIZE<tab>PATH`. The second value
/// is the name of the blob to read.
fn entry(record: &[u8], limit: u64) -> Result<(String, Result<&str>)> {
    let odd = || "git ls-tree: unexpected output".to_owned();
    let tab = record.iter().position(|b| *b == b'\t').ok_or_else(odd)?;
    let (head, path) = (&record[..tab], &record[tab + 1..]);
    let head = std::str::from_utf8(head).map_err(|_| odd())?;
    let [mode, _, name, size] = head.split_ascii_whitespace().collect::<Vec<_>>()[..] else {
        return Err(odd());
    };
    let Ok(path) = std::str::from_utf8(path) else {
        let shown = String::from_utf8_lossy(path).into_owned();
        return Ok((shown, Err("the name is not UTF-8".into())));
    };
    let blob = match (mode, size.parse::<u64>()) {
        _ if path
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git")) =>
        {
            Err("no path that a checkout can have".into())
        }
        ("120000", _) => Err("a symbolic link instead of a file".into()),
        ("160000", _) => Err("a submodule instead of a file".into()),
        (_, Err(_)) => Err(MISSING.into()),
        (_, Ok(size)) if size > limit => {
            Err(format!("{size} bytes are more than the limit of {limit}"))
        }
        _ => Ok(name),
    };
    Ok((path.to_owned(), blob))
}

const MISSING: &str = "the repository does not have the content";

/// The next answer of `cat-file --batch`: `NAME TYPE SIZE`, the content and a
/// line break, or `NAME missing`.
fn answer(rest: &mut &[u8]) -> Result<Result<Vec<u8>>> {
    let odd = || "git cat-file: unexpected output".to_owned();
    let line = rest.iter().position(|b| *b == b'\n').ok_or_else(odd)?;
    let head = std::str::from_utf8(&rest[..line]).map_err(|_| odd())?;
    let (kind, size) = match head.split(' ').collect::<Vec<_>>()[..] {
        [_, "missing"] => {
            *rest = &rest[line + 1..];
            return Ok(Err(MISSING.into()));
        }
        [_, kind, size] => (kind, size.parse::<usize>().map_err(|_| odd())?),
        _ => return Err(odd()),
    };
    let content = rest.get(line + 1..line + 1 + size).ok_or_else(odd)?;
    let content = if kind == "blob" {
        Ok(content.to_vec())
    } else {
        Err(format!("a {kind} instead of a file"))
    };
    *rest = rest.get(line + size + 2..).ok_or_else(odd)?;
    Ok(content)
}

/// `git` in `dir` for everything but the commit. An old Git downloads what a
/// partial clone lacks, even for a question, so no transport is allowed.
fn git(dir: &Path) -> Command {
    let mut cmd = users_git(dir);
    cmd.env("GIT_ALLOW_PROTOCOL", "");
    cmd
}

/// `git` in `dir`, without the repository that a calling Git has set, prompts,
/// and replaced or hidden history. The user's hooks get these variables too, and
/// may push.
fn users_git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(test)]
    fixture::neutral(&mut cmd);
    cmd.current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        // Git says nothing about a file that cannot exist, while it warns of
        // every other graft file.
        .env("GIT_GRAFT_FILE", "/dev/null/grafts")
        .env("GIT_TERMINAL_PROMPT", "0");
    for name in FOREIGN {
        cmd.env_remove(name);
    }
    cmd
}

/// Variables that point Git to another repository, index or history, or that
/// change how it reads a path.
const FOREIGN: [&str; 14] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_ATTR_SOURCE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// How a run of Git ended.
struct End {
    status: ExitStatus,
    said: Vec<u8>,
}

impl End {
    fn good(&self, command: &str) -> Result<()> {
        if self.status.success() {
            Ok(())
        } else {
            Err(format!("git {command}: {}", complaint(self)))
        }
    }
}

/// Run to the end with `input` on stdin, while `read` takes stdout. If it stops
/// early, the pipe closes and Git ends as well.
///
/// The input comes from a file: Git answers while it still reads, and two full
/// pipes would wait for each other for good. What Git says goes to a file: a
/// hook can leave a process behind that keeps a pipe open.
fn start<T>(
    cmd: &mut Command,
    input: &[u8],
    read: impl FnOnce(ChildStdout) -> std::io::Result<T>,
) -> Result<(T, End)> {
    let failed = |e: std::io::Error| format!("git: {e}");
    let mut errors = temporary(b"")?;
    let mut child = cmd
        .stdin(temporary(input)?)
        .stdout(Stdio::piped())
        .stderr(errors.try_clone().map_err(failed)?)
        .spawn()
        .map_err(failed)?;
    let out = child.stdout.take().ok_or("git: no output")?;
    let out = read(out);
    let status = child.wait().map_err(failed)?;
    let mut said = Vec::new();
    errors
        .rewind()
        .and_then(|()| errors.read_to_end(&mut said))
        .map_err(failed)?;
    Ok((out.map_err(failed)?, End { status, said }))
}

fn all(mut out: ChildStdout) -> std::io::Result<Vec<u8>> {
    let mut read = Vec::new();
    out.read_to_end(&mut read).map(|_| read)
}

fn feed(cmd: &mut Command, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let (out, end) = start(cmd.args(args), input, all)?;
    end.good(args[0]).map(|()| out)
}

fn text(cmd: &mut Command, args: &[&str]) -> Result<String> {
    utf8(args[0], feed(cmd, args, b"")?)
}

/// For the commands that answer "no" with exit code 1: `None`. Any other
/// failure is an error.
fn ask(cmd: &mut Command, args: &[&str]) -> Result<Option<String>> {
    let (out, end) = start(cmd.args(args), b"", all)?;
    if end.status.code() == Some(1) {
        return Ok(None);
    }
    end.good(args[0])?;
    utf8(args[0], out).map(Some)
}

fn utf8(command: &str, out: Vec<u8>) -> Result<String> {
    String::from_utf8(out).map_err(|_| format!("git {command}: not UTF-8"))
}

/// A file without a name that starts with `content`.
fn temporary(content: &[u8]) -> Result<fs::File> {
    let file = || {
        let mut file = tempfile::tempfile()?;
        file.write_all(content)?;
        file.rewind()?;
        Ok(file)
    };
    file().map_err(|e: std::io::Error| format!("temporary file: {e}"))
}

/// Why Git failed, in one line: from its first complaint on, which can be
/// preceded by a hook's or its own advice.
fn complaint(end: &End) -> String {
    let told = String::from_utf8_lossy(&end.said);
    let lines: Vec<_> = told
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("hint: "))
        .collect();
    let first = lines
        .iter()
        .position(|line| line.starts_with("fatal: ") || line.starts_with("error: "));
    let line = lines[first.unwrap_or(0)..].join("; ");
    let line = line
        .strip_prefix("fatal: ")
        .or_else(|| line.strip_prefix("error: "))
        .unwrap_or(&line);
    if line.is_empty() {
        return end.status.to_string();
    }
    match line.char_indices().nth(COMPLAINT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

/// Throwaway repositories for unit tests, apart from the user's Git settings.
#[cfg(test)]
pub(crate) mod fixture {
    use super::{Repo, text, users_git};
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    /// Applies to every call of Git in a unit test. Inherited variables could
    /// carry a signing key, hooks or the repository of a calling Git.
    pub fn neutral(cmd: &mut Command) {
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&name);
            }
        }
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        cmd.env("HOME", tmp.join("forge-memory-no-home"))
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // The folder for temporary files may lie inside a repository.
            .env("GIT_CEILING_DIRECTORIES", tmp)
            .env("GIT_AUTHOR_NAME", "Memory Test")
            .env("GIT_COMMITTER_NAME", "Memory Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
    }

    /// An empty repository on `main`. It lives as long as the first value.
    pub fn repo() -> (TempDir, Repo) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(&tmp.path().join("memory")).unwrap();
        run(repo.root(), &["symbolic-ref", "HEAD", "refs/heads/main"]);
        (tmp, repo)
    }

    pub fn run(dir: &Path, args: &[&str]) -> String {
        let out = text(&mut users_git(dir), args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        out.trim_end().to_owned()
    }

    /// Write `path` and commit it. Returns the commit.
    pub fn commit(dir: &Path, path: &str, content: impl AsRef<[u8]>) -> String {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
        run(dir, &["add", "--", path]);
        run(dir, &["commit", "-q", "-m", "fixture", "--", path]);
        run(dir, &["rev-parse", "HEAD"])
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{commit, repo, run};
    use super::*;

    const ALL: Limits = Limits {
        files: 100,
        bytes: 4096,
    };

    fn change(files: &[(&str, &str)]) -> Change {
        Change {
            files: files
                .iter()
                .map(|(path, content)| ((*path).to_owned(), content.as_bytes().to_vec()))
                .collect(),
            message: "memory: test".into(),
        }
    }

    fn write(repo: &Repo, files: &[(&str, &str)]) -> Result<String> {
        repo.write(|_| Ok(change(files)))
    }

    fn refused(repo: &Repo, files: &[(&str, &str)]) -> String {
        let error = write(repo, files).unwrap_err();
        assert!(!error.contains('\n'), "{error}");
        error
    }

    fn at_head(repo: &Repo) -> Vec<(String, String)> {
        let head = repo.head().unwrap().unwrap();
        repo.files(&head, ALL)
            .unwrap()
            .into_iter()
            .map(|file| {
                let content = String::from_utf8(file.content.unwrap()).unwrap();
                (file.path, content)
            })
            .collect()
    }

    fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(path, content)| ((*path).to_owned(), (*content).to_owned()))
            .collect()
    }

    /// Everything that a failed write must leave alone.
    fn state(repo: &Repo) -> (Option<String>, String, String) {
        (
            repo.head().unwrap(),
            run(repo.root(), &["ls-files", "-s"]),
            run(
                repo.root(),
                &["status", "--porcelain", "--untracked-files=all"],
            ),
        )
    }

    /// Names in the Git directory that a write may not leave behind.
    fn scratch(repo: &Repo) -> Vec<String> {
        fs::read_dir(&repo.git_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.contains("forge-memory-"))
            .collect()
    }

    // Opening

    #[test]
    fn a_checkout_is_found_from_a_folder_below_it() {
        let (_tmp, repo) = repo();
        let below = repo.root().join("a/b");
        fs::create_dir_all(&below).unwrap();
        let found = Repo::open(&below).unwrap();
        assert_eq!(found.root(), repo.root());
        assert!(!found.is_shallow());
        assert_eq!(found.head().unwrap(), None);
        let first = commit(repo.root(), "a/b/c", "x");
        assert_eq!(found.head().unwrap(), Some(first));
    }

    #[test]
    fn a_folder_outside_of_git_is_a_clear_error() {
        let tmp = tempfile::tempdir().unwrap();
        let error = Repo::open(tmp.path()).unwrap_err();
        assert!(error.contains("is not in a Git checkout"), "{error}");
        assert!(!error.contains('\n'), "{error}");
        let error = Repo::open(&tmp.path().join("missing")).unwrap_err();
        assert!(error.contains("missing: "), "{error}");
    }

    #[test]
    fn a_folder_in_another_checkout_is_not_a_memory() {
        let (_tmp, repo) = repo();
        let below = repo.root().join("memory");
        fs::create_dir(&below).unwrap();
        assert_eq!(Repo::at(repo.root()).unwrap().root(), repo.root());
        let error = Repo::at(&below).unwrap_err();
        assert!(error.contains("no Git repository of its own"), "{error}");
    }

    #[test]
    fn a_new_repository_needs_a_new_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("memories/one");
        let repo = Repo::init(&dir).unwrap();
        assert_eq!(repo.head().unwrap(), None);
        assert!(Repo::init(&dir).is_err());
        assert!(Repo::at(&dir).is_ok());
    }

    #[test]
    fn a_shallow_clone_is_recognised() {
        let (tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        commit(repo.root(), "a", "2");
        let source = format!("file://{}", repo.root().display());
        run(tmp.path(), &["clone", "-q", "--depth=1", &source, "clone"]);
        let clone = Repo::open(&tmp.path().join("clone")).unwrap();
        assert!(clone.is_shallow());
    }

    #[test]
    fn git_runs_without_foreign_locations_prompts_or_downloads() {
        let cmd = git(Path::new("."));
        let envs: BTreeMap<_, _> = cmd.get_envs().collect();
        for name in FOREIGN {
            assert_eq!(envs[std::ffi::OsStr::new(name)], None, "{name}");
        }
        for (name, value) in [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
        ] {
            let expected = Some(std::ffi::OsStr::new(value));
            assert_eq!(envs[std::ffi::OsStr::new(name)], expected, "{name}");
        }
    }

    // Revisions

    #[test]
    fn a_revision_resolves_to_a_full_commit() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        run(repo.root(), &["tag", "-a", "-m", "x", "v1"]);
        for name in ["HEAD", "main", "v1", &first[..10], &first] {
            assert_eq!(repo.commit(name).unwrap(), first, "{name}");
        }
        let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
        for name in ["", "nope", "^main", "main..main", "--all", "-q", &blob] {
            let error = repo.commit(name).unwrap_err();
            assert!(error.contains("is no commit"), "{name}: {error}");
        }
    }

    #[test]
    fn a_broken_head_is_not_a_new_repository() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let branch = repo.root().join(".git/refs/heads/main");
        for content in ["1".repeat(40), "garbage".into()] {
            fs::write(&branch, content).unwrap();
            assert!(repo.head().is_err());
        }
    }

    #[test]
    fn a_merged_history_has_two_sorted_roots() {
        let (_tmp, repo) = repo();
        let one = commit(repo.root(), "a", "1");
        commit(repo.root(), "a", "2");
        assert_eq!(repo.roots(&one).unwrap(), [one.as_str()]);
        run(repo.root(), &["checkout", "-q", "--orphan", "library"]);
        let two = commit(repo.root(), "b", "1");
        run(repo.root(), &["checkout", "-q", "-f", "main"]);
        run(
            repo.root(),
            &["merge", "-q", "--allow-unrelated-histories", "library"],
        );
        let mut expected = [one, two];
        expected.sort();
        let head = repo.head().unwrap().unwrap();
        assert_eq!(repo.roots(&head).unwrap(), expected);
        assert!(repo.roots("HEAD").is_err());
        assert!(repo.roots(&"1".repeat(40)).is_err());
    }

    #[test]
    fn the_order_of_the_roots_does_not_depend_on_the_history() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let mut merge = vec!["commit-tree", "HEAD^{tree}", "-m", "merge"];
        let mut roots: Vec<_> = (0..8)
            .map(|i| {
                let message = i.to_string();
                run(repo.root(), &["commit-tree", "HEAD^{tree}", "-m", &message])
            })
            .collect();
        for root in &roots {
            merge.extend(["-p", root]);
        }
        let merged = run(repo.root(), &merge);
        roots.sort();
        assert_eq!(repo.roots(&merged).unwrap(), roots);
    }

    #[test]
    fn a_commit_is_in_a_history_only_if_it_can_be_reached() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        let second = commit(repo.root(), "a", "2");
        assert!(repo.history_has(&second, &first).unwrap());
        assert!(repo.history_has(&second, &second).unwrap());
        assert!(!repo.history_has(&first, &second).unwrap());
        assert!(!repo.history_has(&second, &"1".repeat(40)).unwrap());
        let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
        assert!(!repo.history_has(&second, &blob).unwrap());
    }

    #[test]
    fn a_history_that_cannot_be_read_is_an_error() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        let second = commit(repo.root(), "a", "2");
        assert!(repo.history_has(&"1".repeat(40), &first).is_err());
        assert!(repo.history_has("HEAD", &first).is_err());
        assert!(repo.history_has(&second, "main").is_err());
        let object = repo
            .root()
            .join(".git/objects")
            .join(&first[..2])
            .join(&first[2..]);
        fs::remove_file(&object).unwrap();
        fs::write(&object, "damaged").unwrap();
        assert!(repo.history_has(&second, &first).is_err());
    }

    #[test]
    fn replaced_and_grafted_history_is_ignored() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "old");
        let second = commit(repo.root(), "a", "new");
        run(repo.root(), &["replace", "HEAD:a", "HEAD~1:a"]);
        fs::create_dir_all(repo.root().join(".git/info")).unwrap();
        fs::write(repo.root().join(".git/info/grafts"), &second).unwrap();
        assert_eq!(at_head(&repo), pairs(&[("a", "new")]));
        assert_eq!(repo.roots(&second).unwrap(), [first]);
    }

    // Reading

    #[test]
    fn files_are_read_from_the_commit_and_not_from_the_checkout() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        commit(repo.root(), "b/c", "two\r\n\0\nlines");
        fs::write(repo.root().join("a"), "changed").unwrap();
        fs::write(repo.root().join("new"), "untracked").unwrap();
        fs::write(repo.root().join("staged"), "staged").unwrap();
        run(repo.root(), &["add", "staged"]);
        assert_eq!(
            at_head(&repo),
            pairs(&[("a", "1"), ("b/c", "two\r\n\0\nlines")])
        );
        let earlier = Repo::open(&repo.root().join("b")).unwrap();
        let files = earlier.files(&first, ALL).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].content, Ok(b"1".to_vec()));
        assert!(repo.files("HEAD", ALL).is_err());
    }

    #[test]
    fn a_file_over_the_limit_is_listed_without_content() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "12345");
        commit(repo.root(), "b", "123456");
        let head = commit(repo.root(), "c", "");
        let limits = Limits { files: 3, bytes: 5 };
        let files = repo.files(&head, limits).unwrap();
        assert_eq!(files[0].content, Ok(b"12345".to_vec()));
        let error = files[1].content.clone().unwrap_err();
        assert_eq!(error, "6 bytes are more than the limit of 5");
        assert_eq!(files[2].content, Ok(Vec::new()));
        let error = repo
            .files(&head, Limits { files: 2, ..limits })
            .unwrap_err();
        assert!(error.contains("more than 2 files"), "{error}");
    }

    #[test]
    fn a_path_that_is_no_regular_file_has_a_reason_instead_of_content() {
        let (_tmp, repo) = repo();
        let head = commit(repo.root(), "a", "target");
        let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
        for entry in [
            format!("120000,{blob},link"),
            format!("160000,{head},module"),
            format!("100755,{blob},script"),
        ] {
            let args = ["update-index", "--add", "--cacheinfo", &entry];
            run(repo.root(), &args);
        }
        run(repo.root(), &["commit", "-q", "-m", "x"]);
        let head = repo.head().unwrap().unwrap();
        let files = repo.files(&head, ALL).unwrap();
        let reason = |i: usize| files[i].content.clone().unwrap_err();
        assert_eq!(files.len(), 4);
        assert_eq!(files[1].path, "link");
        assert!(reason(1).contains("symbolic link"));
        assert!(reason(2).contains("submodule"));
        assert_eq!(files[3].content, Ok(b"target".to_vec()));
    }

    #[test]
    fn missing_content_is_named_and_the_other_files_are_read() {
        let (tmp, repo) = repo();
        commit(repo.root(), "a", "elsewhere");
        let head = commit(repo.root(), "b", "too large to be missing here");
        let source = format!("file://{}", repo.root().display());
        run(repo.root(), &["config", "uploadpack.allowFilter", "true"]);
        let args = [
            "clone",
            "-q",
            "-n",
            "--filter=blob:limit=10",
            &source,
            "part",
        ];
        run(tmp.path(), &args);
        let part = Repo::open(&tmp.path().join("part")).unwrap();
        let files = part.files(&head, ALL).unwrap();
        assert_eq!(files[0].content, Ok(b"elsewhere".to_vec()));
        assert_eq!(files[1].content, Err(MISSING.into()));
        assert!(!part.history_has(&head, &"1".repeat(40)).unwrap());
    }

    /// Store a tree that Git itself would refuse to write.
    fn hostile(repo: &Repo, entries: &[(&str, &str, &str)]) -> String {
        let mut raw = Vec::new();
        for (mode, name, object) in entries {
            raw.extend(format!("{mode} {name}\0").bytes());
            raw.extend(
                (0..object.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&object[i..i + 2], 16).unwrap()),
            );
        }
        let args = ["hash-object", "-t", "tree", "-w", "--literally", "--stdin"];
        let name = feed(&mut repo.git(), &args, &raw).unwrap();
        String::from_utf8(name).unwrap().trim().to_owned()
    }

    #[test]
    fn a_hostile_path_has_a_reason_instead_of_content() {
        let (_tmp, repo) = repo();
        let head = commit(repo.root(), "a", "1");
        let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
        let below = hostile(&repo, &[("100644", "x", &blob)]);
        let tree = hostile(
            &repo,
            &[
                ("40000", "..", &below),
                ("100644", ".Git", &blob),
                ("100644", "commit", &head),
                ("100644", "good", &blob),
                ("100644", "twice", &blob),
                ("100644", "twice", &blob),
            ],
        );
        let made = run(repo.root(), &["commit-tree", "-m", "x", &tree]);
        let files = repo.files(&made, ALL).unwrap();
        let read: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.content.is_ok()))
            .collect();
        assert_eq!(
            read,
            [
                ("../x", false),
                (".Git", false),
                ("commit", false),
                ("good", true),
                ("twice", true),
                ("twice", false),
            ]
        );
        let error = files[2].content.clone().unwrap_err();
        assert_eq!(error, "a commit instead of a file");
    }

    #[test]
    fn a_tree_with_countless_paths_is_refused_at_once() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
        // With a file at the end of each path, and with none anywhere.
        for (mode, object) in [("100644", blob), ("40000", hostile(&repo, &[]))] {
            let mut tree = hostile(&repo, &[(mode, "0", &object)]);
            for _ in 0..10 {
                let names: Vec<_> = (0..10).map(|i| i.to_string()).collect();
                let entries: Vec<_> = names
                    .iter()
                    .map(|name| ("40000", name.as_str(), tree.as_str()))
                    .collect();
                tree = hostile(&repo, &entries);
            }
            let made = run(repo.root(), &["commit-tree", "-m", "x", &tree]);
            let error = repo.files(&made, ALL).unwrap_err();
            assert!(error.contains("more than 100 files"), "{error}");
        }
    }

    #[test]
    fn an_endless_name_is_refused() {
        let line = [b"100644 blob x 1\t".to_vec(), vec![b'a'; 20_000], vec![0]].concat();
        assert_eq!(records(line.as_slice(), 1).unwrap(), None);
        assert_eq!(records(&b"a\0b\0"[..], 2).unwrap().unwrap(), [b"a", b"b"]);
    }

    #[test]
    fn thousands_of_files_are_read_in_one_go() {
        // Far more names and content than two pipes hold.
        let (_tmp, repo) = repo();
        let mut stream = String::from(
            "commit refs/heads/main\ncommitter A <a@example.invalid> 1 +0000\ndata 1\nx\n",
        );
        let content = |i: usize| format!("{i} ").repeat(40);
        for i in 0..10_050 {
            let text = content(i);
            stream += &format!(
                "M 100644 inline entries/{:02x}/{i:05}\ndata {}\n{text}\n",
                i % 256,
                text.len()
            );
        }
        let args = ["fast-import", "--quiet"];
        feed(&mut repo.git(), &args, stream.as_bytes()).unwrap();
        let head = repo.head().unwrap().unwrap();
        let limits = Limits {
            files: 10_050,
            bytes: 4096,
        };
        let files = repo.files(&head, limits).unwrap();
        assert_eq!(files.len(), 10_050);
        for file in files {
            let number = file.path.rsplit('/').next().unwrap().parse().unwrap();
            assert_eq!(file.content.unwrap(), content(number).as_bytes());
        }
    }

    // Writing

    #[test]
    fn the_first_commit_and_later_ones_are_reported() {
        let (_tmp, repo) = repo();
        let first = repo
            .write(|head| {
                assert_eq!(head, None);
                Ok(change(&[
                    (".gitattributes", "* -text\n"),
                    ("m/a.toml", "1"),
                ]))
            })
            .unwrap();
        assert_eq!(repo.head().unwrap(), Some(first.clone()));
        let second = repo
            .write(|head| {
                assert_eq!(head, Some(first.as_str()));
                Ok(change(&[("m/a.toml", "2"), ("e/ab/cd.toml", "3")]))
            })
            .unwrap();
        assert_eq!(repo.commit("HEAD~1").unwrap(), first);
        assert_eq!(repo.head().unwrap(), Some(second));
        let expected = [
            (".gitattributes", "* -text\n"),
            ("e/ab/cd.toml", "3"),
            ("m/a.toml", "2"),
        ];
        assert_eq!(at_head(&repo), pairs(&expected));
        for (path, content) in expected {
            assert_eq!(fs::read_to_string(repo.root().join(path)).unwrap(), content);
        }
        assert_eq!(
            run(repo.root(), &["log", "-1", "--format=%B"]),
            "memory: test"
        );
        assert_eq!(state(&repo).2, "");
        assert_eq!(scratch(&repo), [""; 0]);
    }

    #[test]
    fn the_bytes_are_exact_when_the_memory_turns_line_ending_rules_off() {
        let (_tmp, repo) = repo();
        run(repo.root(), &["config", "core.autocrlf", "true"]);
        let files = [(".gitattributes", "* -text\n"), ("a", "one\r\ntwo\n")];
        write(&repo, &files).unwrap();
        write(&repo, &[("b", "\r\n")]).unwrap();
        assert_eq!(at_head(&repo)[..2], pairs(&files));
        assert_eq!(at_head(&repo)[2..], pairs(&[("b", "\r\n")]));
        assert_eq!(state(&repo).2, "");
    }

    #[test]
    fn content_that_a_filter_would_change_is_refused() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a.toml", "1");
        run(repo.root(), &["config", "filter.loud.clean", "tr a-z A-Z"]);
        let attributes = "*.toml filter=loud\n*.txt text\n*.id ident\n";
        fs::write(repo.root().join(".git/info/attributes"), attributes).unwrap();
        let before = state(&repo);
        for (path, content) in [
            ("a.toml", "b"),
            ("b.toml", "b"),
            ("c.txt", "\r\n"),
            ("d.id", "$Id: x$"),
        ] {
            let error = refused(&repo, &[(path, content)]);
            assert!(error.contains("filter"), "{path}: {error}");
            assert_eq!(state(&repo), before, "{path}");
        }
        assert_eq!(fs::read_to_string(repo.root().join("a.toml")).unwrap(), "1");
        write(&repo, &[("b.toml", "B")]).unwrap();
    }

    #[test]
    fn a_commit_that_lands_during_the_decision_is_kept() {
        let (_tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        let mut theirs = String::new();
        let made = repo
            .write(|head| {
                assert_eq!(head, Some(first.as_str()));
                theirs = commit(repo.root(), "b", "theirs");
                Ok(change(&[("c", "ours")]))
            })
            .unwrap();
        assert_eq!(repo.head().unwrap(), Some(made));
        assert_eq!(repo.commit("HEAD~1").unwrap(), theirs);
        let expected = [("a", "1"), ("b", "theirs"), ("c", "ours")];
        assert_eq!(at_head(&repo), pairs(&expected));
        assert_eq!(state(&repo).2, "");

        let error = repo.write(|_| {
            commit(repo.root(), "a", "theirs");
            Ok(change(&[("a", "ours")]))
        });
        assert!(error.unwrap_err().contains("at the same time"));
        assert_eq!(at_head(&repo)[0], pairs(&[("a", "theirs")])[0]);
    }

    #[test]
    fn a_commit_of_the_user_that_takes_the_prepared_files_along_counts() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let files = change(&[("a", "2"), ("b", "2")]).files;
        let old = repo.blobs(Some("HEAD"), &["a", "b"]).unwrap();
        let mut undo = Vec::new();
        let new = repo.prepare(&files, &["a", "b"], &BTreeSet::new(), &old, &mut undo);
        run(repo.root(), &["commit", "-q", "-m", "theirs"]);
        let theirs = repo.head().unwrap().unwrap();
        let made = repo.commit_only("ours", &["a", "b"], &old, &new.unwrap(), undo);
        assert_eq!(made, Ok(theirs));
        assert_eq!(at_head(&repo), pairs(&[("a", "2"), ("b", "2")]));
        assert_eq!(state(&repo).2, "");
    }

    #[test]
    fn a_memory_on_no_branch_is_not_written() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        run(repo.root(), &["checkout", "-q", "--detach"]);
        let error = refused(&repo, &[("b", "2")]);
        assert!(error.contains("git switch BRANCH"), "{error}");
    }

    #[test]
    fn a_branch_with_the_name_of_a_state_does_not_block_a_write() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        for name in ["MERGE_HEAD", "REVERT_HEAD", "rebase-merge"] {
            run(
                repo.root(),
                &["update-ref", &format!("refs/heads/{name}"), "HEAD"],
            );
        }
        write(&repo, &[("b", "2")]).unwrap();
    }

    #[test]
    fn ten_writers_at_once_all_commit_on_top_of_each_other() {
        let (_tmp, repo) = repo();
        thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| {
                    let repo = Repo::at(repo.root()).unwrap();
                    // Each name depends on what the others have committed. The
                    // machine may be busy, so this waits longer than users do.
                    repo.write_within(Duration::from_secs(120), |head| {
                        let count = match head {
                            Some(head) => repo.files(head, ALL)?.len(),
                            None => 0,
                        };
                        Ok(change(&[(&format!("entries/{count}"), "x")]))
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(at_head(&repo).len(), 10);
        assert_eq!(run(repo.root(), &["rev-list", "--count", "HEAD"]), "10");
        assert_eq!(state(&repo).2, "");
    }

    #[test]
    fn a_write_gives_up_when_another_one_does_not_end() {
        let (_tmp, repo) = repo();
        let held = repo.lock(Duration::ZERO).unwrap();
        let error = repo
            .write_within(Duration::from_millis(30), |_| panic!("no lock"))
            .unwrap_err();
        assert!(
            error.contains("another command has been writing"),
            "{error}"
        );
        drop(held);
        // Not at once: a child that another test starts right now has a copy
        // of the open file for a moment.
        repo.lock(LOCK_WAIT).unwrap();
    }

    #[test]
    fn a_foreign_staged_file_stays_staged_and_out_of_the_commit() {
        let (_tmp, repo) = repo();
        for (path, content) in [("staged", "1"), ("new", "2")] {
            fs::write(repo.root().join(path), content).unwrap();
        }
        run(repo.root(), &["add", "staged"]);
        write(&repo, &[("a", "x")]).unwrap();
        write(&repo, &[("b", "y")]).unwrap();
        assert_eq!(at_head(&repo), pairs(&[("a", "x"), ("b", "y")]));
        assert_eq!(state(&repo).2, "A  staged\n?? new");
    }

    #[test]
    fn a_failing_signature_leaves_no_trace() {
        let (_tmp, repo) = repo();
        run(repo.root(), &["config", "gpg.program", "false"]);
        let sign = |on: &str| run(repo.root(), &["config", "commit.gpgsign", on]);
        sign("true");
        let error = refused(&repo, &[("m/a", "1"), ("e/x/y", "2")]);
        assert!(error.contains("sign"), "{error}");
        assert_eq!(state(&repo), (None, String::new(), String::new()));
        assert!(!repo.root().join("m").exists());
        assert!(!repo.root().join("e").exists());

        sign("false");
        write(&repo, &[("m/a", "1")]).unwrap();
        let before = state(&repo);
        sign("true");
        refused(&repo, &[("m/a", "2"), ("m/b", "3")]);
        assert_eq!(state(&repo), before);
        assert_eq!(fs::read_to_string(repo.root().join("m/a")).unwrap(), "1");
        assert!(!repo.root().join("m/b").exists());
        assert_eq!(scratch(&repo), [""; 0]);
    }

    #[test]
    fn a_refusal_of_the_caller_changes_nothing() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let before = state(&repo);
        let error = repo.write(|_| Err("no".into())).unwrap_err();
        assert_eq!(error, "no");
        assert_eq!(refused(&repo, &[]), "nothing to write");
        let error = refused(&repo, &[("a", "1")]);
        assert!(error.contains("already has exactly this"), "{error}");
        assert_eq!(state(&repo), before);
    }

    /// A repository in which `side` and `main` have different content for `a`.
    fn diverged() -> (tempfile::TempDir, Repo) {
        let (tmp, repo) = repo();
        commit(repo.root(), "a", "base");
        run(repo.root(), &["checkout", "-q", "-b", "side"]);
        commit(repo.root(), "a", "side");
        commit(repo.root(), "b", "side");
        run(repo.root(), &["checkout", "-q", "main"]);
        commit(repo.root(), "a", "main");
        (tmp, repo)
    }

    #[test]
    fn a_write_is_refused_while_git_is_in_the_middle_of_something() {
        for (start, resolve, what) in [
            (&["merge", "side"][..], false, "a merge"),
            (&["merge", "side"], true, "a merge"),
            (&["rebase", "side"], true, "a rebase"),
            (&["rebase", "--apply", "side"], true, "a rebase"),
            (&["cherry-pick", "side~1"], true, "a cherry-pick"),
            (&["revert", "HEAD~1"], true, "a revert"),
            // Leaves a conflict and nothing else.
            (&["merge", "--squash", "side"], false, "a conflict"),
        ] {
            let (_tmp, repo) = diverged();
            assert!(text(&mut repo.git(), start).is_err(), "{start:?}");
            if resolve {
                run(repo.root(), &["add", "a"]);
            }
            let before = state(&repo);
            let error = repo
                .write(|_| panic!("{start:?} was not noticed"))
                .unwrap_err();
            assert!(error.contains(what), "{start:?}: {error}");
            assert_eq!(state(&repo), before, "{start:?}");
        }
    }

    #[test]
    fn a_cherry_pick_and_a_revert_go_on_in_every_ref_format() {
        for (start, commit, what) in [
            ("cherry-pick", "side~1", "a cherry-pick"),
            ("revert", "HEAD~1", "a revert"),
        ] {
            let (_tmp, repo) = diverged();
            // Git before 2.46 has no other format to change to.
            let args = ["refs", "migrate", "--ref-format=reftable"];
            let _ = text(&mut repo.git(), &args);
            text(&mut repo.git(), &[start, commit]).unwrap_err();
            run(repo.root(), &["add", "a"]);
            let before = state(&repo);
            let error = refused(&repo, &[("new", "x")]);
            assert!(error.contains(what), "{error}");
            assert_eq!(state(&repo), before, "{start}");
            run(repo.root(), &[start, "--skip"]);
        }
    }

    #[test]
    fn a_left_over_file_does_not_block_another_write() {
        let (_tmp, repo) = repo();
        fs::create_dir(repo.root().join("e")).unwrap();
        fs::write(repo.root().join("e/left"), "x").unwrap();
        write(&repo, &[("e/new", "y")]).unwrap();
        assert_eq!(at_head(&repo), pairs(&[("e/new", "y")]));
        // The same write again, after a crash.
        write(&repo, &[("e/left", "x")]).unwrap();
        assert_eq!(state(&repo).2, "");
    }

    #[test]
    fn content_that_is_not_committed_is_not_overwritten() {
        let (_tmp, repo) = repo();
        for path in ["edited", "deleted", "staged-edit"] {
            commit(repo.root(), path, "1");
        }
        for path in ["edited", "staged-edit", "untracked", "staged", "ignored"] {
            fs::write(repo.root().join(path), "mine").unwrap();
        }
        fs::remove_file(repo.root().join("deleted")).unwrap();
        run(repo.root(), &["add", "staged", "staged-edit"]);
        fs::write(repo.root().join(".git/info/exclude"), "ignored").unwrap();
        let before = state(&repo);
        for path in [
            "edited",
            "deleted",
            "staged-edit",
            "untracked",
            "staged",
            "ignored",
        ] {
            let error = refused(&repo, &[(path, "new"), ("other", "x")]);
            assert!(error.contains("not committed"), "{path}: {error}");
            assert_eq!(state(&repo), before, "{path}");
        }
        assert_eq!(
            fs::read_to_string(repo.root().join("ignored")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn only_plain_relative_paths_are_written() {
        let (_tmp, repo) = repo();
        for path in [
            "",
            "/a",
            "a/",
            "a//b",
            ".",
            "..",
            "../a",
            "a/../b",
            "a/./b",
            ".git/config",
            "a/.GIT/x",
            ".git./x",
            "a\\b",
            "c:a",
            ":(glob)*",
            "*",
            "a b",
            "-a",
            "a/-b",
            "a\nb",
            "ä",
        ] {
            let error = refused(&repo, &[(path, "x")]);
            assert!(error.contains("is no path"), "{path:?}: {error}");
        }
        assert_eq!(state(&repo), (None, String::new(), String::new()));
        portable(".gitattributes").unwrap();
        portable("entries/ab/c_d-e.toml").unwrap();
    }

    #[test]
    fn a_linked_worktree_commits_to_its_own_branch() {
        let (tmp, repo) = repo();
        let first = commit(repo.root(), "a", "1");
        let dir = tmp.path().join("linked");
        run(
            repo.root(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "linked",
                dir.to_str().unwrap(),
            ],
        );
        let linked = Repo::at(&dir).unwrap();
        let made = write(&linked, &[("b", "2")]).unwrap();
        assert_eq!(repo.head().unwrap(), Some(first));
        assert_eq!(repo.commit("linked").unwrap(), made);
        assert_eq!(state(&linked).2, "");
        // Two checkouts do not wait for each other.
        let _held = repo.lock(Duration::ZERO).unwrap();
        linked.lock(Duration::ZERO).unwrap();
    }

    #[test]
    fn an_index_that_another_process_holds_stops_the_write() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let before = state(&repo);
        let lock = repo.git_dir.join("index.lock");
        fs::write(&lock, "").unwrap();
        let error = refused(&repo, &[("b", "2")]);
        assert!(error.contains("index.lock"), "{error}");
        fs::remove_file(lock).unwrap();
        assert_eq!(state(&repo), before);
    }

    #[test]
    fn an_index_that_is_held_for_a_moment_only_delays_the_write() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        let lock = repo.git_dir.join("index.lock");
        thread::scope(|scope| {
            repo.write(|_| {
                fs::write(&lock, "").unwrap();
                scope.spawn(|| {
                    thread::sleep(Duration::from_millis(500));
                    fs::remove_file(&lock).unwrap();
                });
                Ok(change(&[("b", "2")]))
            })
            .unwrap();
        });
        assert_eq!(at_head(&repo), pairs(&[("a", "1"), ("b", "2")]));
    }

    #[test]
    fn files_that_git_still_has_in_the_index_are_not_removed() {
        let (_tmp, repo) = repo();
        let mut undo = Vec::new();
        repo.place("a", b"1", None, &mut undo).unwrap();
        let error = repo.undone(undo, Err("the index is held".into()), "no key".into());
        assert_eq!(
            error,
            "no key; the new files are still there: the index is held"
        );
        assert!(repo.root().join("a").exists());
    }

    #[test]
    fn a_crash_leaves_no_temporary_file_in_the_checkout() {
        let (_tmp, mut repo) = repo();
        let target = repo.root().join("a");
        // Without the Git directory there is no place for one.
        repo.git_dir = repo.root().join("missing");
        repo.replace(&target, b"1").unwrap_err();
        assert!(!target.exists());
    }

    #[test]
    fn a_checkout_apart_from_its_git_directory_is_named_as_the_reason() {
        let (_tmp, repo) = repo();
        let e = ErrorKind::CrossesDevices.into();
        let error = repo.unplaced(&repo.root().join("a"), &e);
        assert!(error.contains("another file system"), "{error}");
        assert!(error.contains(repo.git_dir.to_str().unwrap()), "{error}");
    }

    #[test]
    fn a_file_that_git_does_not_stage_leaves_no_other_one_staged() {
        let (_tmp, repo) = repo();
        commit(repo.root(), "a", "1");
        run(repo.root(), &["update-index", "--skip-worktree", "a"]);
        let before = state(&repo);
        let error = refused(&repo, &[("a", "2"), ("b", "2")]);
        assert!(error.contains("git add"), "{error}");
        assert_eq!(state(&repo), before);
        assert_eq!(fs::read_to_string(repo.root().join("a")).unwrap(), "1");
    }

    #[test]
    fn a_rule_that_ignores_files_does_not_keep_one_out() {
        let (_tmp, repo) = repo();
        fs::create_dir_all(repo.git_dir.join("info")).unwrap();
        fs::write(repo.git_dir.join("info/exclude"), "*").unwrap();
        write(&repo, &[("a", "1")]).unwrap();
        assert_eq!(at_head(&repo), pairs(&[("a", "1")]));
    }

    #[test]
    fn an_error_of_git_becomes_one_short_line() {
        let told = |stderr: &str| {
            let (_, mut end) = start(git(Path::new(".")).arg("--version"), b"", all).unwrap();
            end.said = stderr.into();
            complaint(&end)
        };
        assert_eq!(told("hint: a\nnote\n\nfatal: b\n  c\n"), "b; c");
        assert_eq!(told("a hook says no\n"), "a hook says no");
        assert!(told("").contains('0'));
        assert_eq!(told(&"ä".repeat(1000)).chars().count(), COMPLAINT + 1);
    }

    #[cfg(unix)]
    mod with_hooks_and_links {
        use super::*;
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::os::unix::process::CommandExt;

        fn hook(repo: &Repo, name: &str, script: &str) {
            let path = repo.git_dir.join("hooks").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        #[test]
        fn hooks_of_the_user_see_the_change_and_can_refuse_it() {
            let (_tmp, repo) = repo();
            commit(repo.root(), "a", "1");
            fs::write(repo.root().join("foreign"), "x").unwrap();
            run(repo.root(), &["add", "foreign"]);
            let before = state(&repo);
            hook(
                &repo,
                "pre-commit",
                "test -f e/b && git diff --cached --name-only >&2; exit 1",
            );
            assert!(refused(&repo, &[("e/b", "2")]).ends_with("git commit: e/b"));
            assert_eq!(state(&repo), before);
            assert!(!repo.root().join("e").exists());
        }

        #[test]
        fn a_commit_that_a_hook_has_changed_is_named_and_stays() {
            for (first, script) in [
                (true, "echo more >> a; git add a"),
                (false, "echo more >> a; git add a"),
                (false, "git rm -q --cached a; echo x > b; git add b"),
            ] {
                let (_tmp, repo) = repo();
                if !first {
                    commit(repo.root(), "a", "1");
                }
                hook(&repo, "pre-commit", script);
                let error = refused(&repo, &[("a", "2")]);
                let head = repo.head().unwrap().unwrap();
                assert!(error.contains(&head), "{error}");
                assert!(error.contains("hook"), "{error}");
                assert!(repo.root().join("a").exists());
            }
        }

        #[test]
        fn a_changed_commit_after_which_git_fails_is_not_staged_for_deletion() {
            let (_tmp, repo) = repo();
            commit(repo.root(), "a", "1");
            hook(&repo, "pre-commit", "echo more >> b; git add b");
            let fail = "test \"$1\" = committed && rm -f .git/index.lock; true";
            hook(&repo, "reference-transaction", fail);
            let error = refused(&repo, &[("b", "2")]);
            assert!(error.contains("does not hold"), "{error}");
            assert_eq!(state(&repo).2, "");
        }

        #[test]
        fn a_commit_that_lands_on_no_branch_is_named_and_not_called_a_success() {
            let (_tmp, repo) = repo();
            commit(repo.root(), "a", "1");
            // What a rebase does that begins right now.
            hook(&repo, "pre-commit", "git update-ref --no-deref HEAD HEAD");
            let error = refused(&repo, &[("b", "2")]);
            assert!(error.contains(&repo.head().unwrap().unwrap()), "{error}");
            assert!(error.contains("left the branch"), "{error}");
            assert_eq!(state(&repo).2, "");
        }

        #[test]
        fn a_hook_of_the_user_may_push() {
            let (tmp, repo) = repo();
            let remote = tmp.path().join("remote");
            run(tmp.path(), &["init", "-q", "--bare", "remote"]);
            hook(
                &repo,
                "post-commit",
                "git push -q ../remote HEAD:refs/heads/main",
            );
            let made = write(&repo, &[("a", "1")]).unwrap();
            assert_eq!(run(&remote, &["rev-parse", "main"]), made);
        }

        /// Wait until `path` is there.
        fn wait(path: &Path) {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !path.exists() {
                assert!(Instant::now() < deadline, "{} is missing", path.display());
                thread::sleep(POLL);
            }
        }

        /// A script that says when it runs and goes on when it is told to.
        const STOP: &str = "touch .git/stopped; until test -e .git/go; do sleep 0.02; done";

        #[test]
        fn what_the_user_commits_during_a_slow_hook_is_kept() {
            for amend in [false, true] {
                let (_tmp, repo) = repo();
                commit(repo.root(), "a", "1");
                hook(&repo, "post-commit", STOP);
                let made = thread::scope(|scope| {
                    let ours = scope.spawn(|| write(&repo, &[("b", "ours")]));
                    wait(&repo.git_dir.join("stopped"));
                    fs::write(repo.root().join("c"), "theirs").unwrap();
                    run(repo.root(), &["add", "c"]);
                    fs::remove_file(repo.git_dir.join("hooks/post-commit")).unwrap();
                    let mut args = vec!["commit", "-q", "-m", "theirs"];
                    args.extend(amend.then_some("--amend"));
                    run(repo.root(), &args);
                    fs::write(repo.git_dir.join("go"), "").unwrap();
                    ours.join().unwrap().unwrap()
                });
                let expected = [("a", "1"), ("b", "ours"), ("c", "theirs")];
                assert_eq!(at_head(&repo), pairs(&expected));
                assert_eq!(state(&repo).2, "");
                let ours = if amend { "HEAD" } else { "HEAD~1" };
                assert_eq!(repo.commit(ours).unwrap(), made);
            }
        }

        #[test]
        fn a_commit_that_exists_is_reported_although_git_fails_after_it() {
            for script in [
                // Git cannot put the new index in place.
                "rm -f .git/index.lock",
                // Git dies and leaves the index locked.
                "kill -9 $PPID",
            ] {
                let (_tmp, repo) = repo();
                commit(repo.root(), "a", "1");
                let script = format!("test \"$1\" = committed || exit 0\n{script}");
                hook(&repo, "reference-transaction", &script);
                let result = write(&repo, &[("b", "2")]);
                fs::remove_file(repo.git_dir.join("hooks/reference-transaction")).unwrap();
                let head = repo.head().unwrap().unwrap();
                assert_eq!(at_head(&repo), pairs(&[("a", "1"), ("b", "2")]));
                assert_eq!(fs::read_to_string(repo.root().join("b")).unwrap(), "2");
                assert_eq!(result, Ok(head));
                let _ = fs::remove_file(repo.git_dir.join("index.lock"));
                assert_eq!(state(&repo).2, "");
            }
        }

        #[test]
        fn a_commit_of_the_user_that_lands_while_files_are_unstaged_is_not_undone() {
            for held in [false, true] {
                let (_tmp, repo) = repo();
                commit(repo.root(), "a", "1");
                // Theirs has the prepared files. It lands right after ours has
                // failed and the index was reset.
                let theirs = "git commit-tree -p HEAD -m theirs $(git write-tree)";
                let refuse = format!("{theirs} > .git/theirs; exit 1");
                hook(&repo, "pre-commit", &refuse);
                let land = "test -e .git/theirs && git update-ref HEAD $(cat .git/theirs)";
                let lock = if held {
                    "touch .git/index.lock"
                } else {
                    "true"
                };
                let land = format!("{land} && rm .git/theirs && {lock}");
                hook(&repo, "post-index-change", &land);
                let result = write(&repo, &[("b", "2")]);
                let head = repo.head().unwrap().unwrap();
                if held {
                    let error = result.unwrap_err();
                    assert!(error.contains(&head), "{error}");
                    assert!(error.contains("run `git reset -- b` in"), "{error}");
                    fs::remove_file(repo.git_dir.join("index.lock")).unwrap();
                    run(repo.root(), &["reset", "-q", "--", "b"]);
                } else {
                    assert_eq!(result, Ok(head));
                }
                assert_eq!(at_head(&repo), pairs(&[("a", "1"), ("b", "2")]));
                assert_eq!(state(&repo).2, "");
            }
        }

        #[test]
        fn a_file_that_the_users_next_commit_takes_out_again_is_not_reported_as_written() {
            let (_tmp, repo) = repo();
            commit(repo.root(), "a", "1");
            // As above. Their next commit was made from the index in between, so
            // it lacks the files. It lands when the index has them again.
            let theirs = "git commit-tree -p HEAD -m theirs $(git write-tree)";
            let refuse = format!("{theirs} > .git/theirs; exit 1");
            hook(&repo, "pre-commit", &refuse);
            let next = "git commit-tree -p $(cat .git/theirs) -m next HEAD^{tree}";
            let land = format!(
                "test -e .git/next && git update-ref HEAD $(cat .git/next) && rm .git/next\n\
                 test -e .git/theirs && {next} > .git/next && \
                 git update-ref HEAD $(cat .git/theirs) && rm .git/theirs"
            );
            hook(&repo, "post-index-change", &land);
            let error = refused(&repo, &[("b", "2")]);
            assert_eq!(run(repo.root(), &["log", "-1", "--format=%s"]), "next");
            assert!(error.contains(&repo.head().unwrap().unwrap()), "{error}");
            assert!(error.contains("does not hold"), "{error}");
        }

        const ALONE: &str = "FORGE_MEMORY_TEST_ALONE";

        /// Write `a` and `b` in a process that can be killed: the calling test,
        /// started by itself. `None` in that process.
        fn alone(repo: &Repo, test: &str) -> Option<std::process::Child> {
            if let Some(dir) = std::env::var_os(ALONE) {
                let _ = write(&Repo::at(dir.as_ref()).unwrap(), &[("a", "2"), ("b", "2")]);
                return None;
            }
            let test = format!("git::tests::with_hooks_and_links::{test}");
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", &test]).env(ALONE, repo.root());
            Some(cmd.stdout(Stdio::null()).process_group(0).spawn().unwrap())
        }

        /// What the user does next takes nothing away.
        fn nothing_is_lost(repo: &Repo) {
            let theirs = ["commit", "-q", "--allow-empty", "-m", "theirs"];
            run(repo.root(), &theirs);
            write(repo, &[("c", "3")]).unwrap();
            let expected = [("a", "2"), ("b", "2"), ("c", "3")];
            assert_eq!(at_head(repo), pairs(&expected));
            assert_eq!(state(repo).2, "");
        }

        #[test]
        fn a_write_that_is_killed_while_signing_loses_nothing() {
            // The whole group, as a terminal or a harness does, or only the
            // process itself, so that Git goes on.
            for group in [true, false] {
                let (tmp, repo) = repo();
                commit(repo.root(), "a", "1");
                let gpg = tmp.path().join("gpg");
                let script = format!(
                    "#!/bin/sh\ncat > /dev/null\n{STOP}\necho signature\n\
                     echo '[GNUPG:] SIG_CREATED ' >&2\n"
                );
                fs::write(&gpg, script).unwrap();
                fs::set_permissions(&gpg, fs::Permissions::from_mode(0o755)).unwrap();
                run(
                    repo.root(),
                    &["config", "gpg.program", gpg.to_str().unwrap()],
                );
                run(repo.root(), &["config", "commit.gpgsign", "true"]);

                let test = "a_write_that_is_killed_while_signing_loses_nothing";
                let Some(mut child) = alone(&repo, test) else {
                    return;
                };
                wait(&repo.git_dir.join("stopped"));
                let id = child.id();
                let (signal, target) = if group {
                    ("-TERM", format!("-{id}"))
                } else {
                    ("-KILL", id.to_string())
                };
                let kill = Command::new("kill").args([signal, "--", &target]).status();
                assert!(kill.unwrap().success());
                child.wait().unwrap();
                fs::write(repo.git_dir.join("go"), "").unwrap();
                // Git removes its lock when it is done, one way or the other.
                let deadline = Instant::now() + Duration::from_secs(60);
                while repo.git_dir.join("index.lock").exists() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(POLL);
                }
                run(repo.root(), &["config", "commit.gpgsign", "false"]);
                let left = if group { "M  a\nA  b" } else { "" };
                assert_eq!(state(&repo).2, left);
                nothing_is_lost(&repo);
            }
        }

        #[test]
        fn a_write_that_is_killed_between_branch_and_index_loses_nothing() {
            let (_tmp, repo) = repo();
            commit(repo.root(), "a", "1");
            // The branch has moved; Git has not yet replaced the index.
            let script = "test \"$1\" = committed && kill -TERM 0; true";
            hook(&repo, "reference-transaction", script);
            let test = "a_write_that_is_killed_between_branch_and_index_loses_nothing";
            let Some(mut child) = alone(&repo, test) else {
                return;
            };
            assert!(!child.wait().unwrap().success());
            fs::remove_file(repo.git_dir.join("hooks/reference-transaction")).unwrap();
            assert_eq!(at_head(&repo), pairs(&[("a", "2"), ("b", "2")]));
            nothing_is_lost(&repo);
        }

        #[test]
        fn a_commit_on_top_does_not_hide_the_own_one() {
            let (_tmp, repo) = repo();
            hook(
                &repo,
                "post-commit",
                "git update-ref HEAD $(git commit-tree -p HEAD -m top HEAD^{tree})",
            );
            let made = write(&repo, &[("a", "1")]).unwrap();
            assert_eq!(repo.commit("HEAD~1").unwrap(), made);
        }

        #[test]
        fn a_process_that_a_hook_leaves_behind_does_not_hold_up_the_write() {
            let (_tmp, repo) = repo();
            hook(&repo, "post-commit", "sleep 60 & echo $! > .git/left");
            write(&repo, &[("a", "1")]).unwrap();
            // It can only be stopped if it is still running.
            let left = fs::read_to_string(repo.git_dir.join("left")).unwrap();
            let stopped = Command::new("kill").arg(left.trim()).status().unwrap();
            assert!(stopped.success());
        }

        #[test]
        fn a_symbolic_link_does_not_lead_a_write_out_of_the_memory() {
            let (tmp, repo) = repo();
            let outside = tmp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("file"), "theirs").unwrap();
            symlink(&outside, repo.root().join("folder")).unwrap();
            symlink(outside.join("file"), repo.root().join("file")).unwrap();
            symlink(outside.join("none"), repo.root().join("dangling")).unwrap();
            for path in ["folder/new", "folder/file", "file", "dangling"] {
                let error = refused(&repo, &[(path, "x")]);
                assert!(error.contains("symbolic link"), "{path}: {error}");
            }
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
            assert_eq!(fs::read_to_string(outside.join("file")).unwrap(), "theirs");
            assert_eq!(repo.head().unwrap(), None);
        }

        #[test]
        fn files_get_ordinary_permissions() {
            let (tmp, repo) = repo();
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
            write(&repo, &[("a", "1")]).unwrap();
            fs::write(tmp.path().join("ordinary"), "").unwrap();
            let ordinary = mode(&tmp.path().join("ordinary"));
            assert_eq!(mode(&repo.root().join("a")), ordinary);
        }

        #[test]
        fn a_name_that_is_not_utf8_has_a_reason_instead_of_content() {
            let (_tmp, repo) = repo();
            let head = commit(repo.root(), "a", "1");
            let blob = run(repo.root(), &["rev-parse", "HEAD:a"]);
            let entry = [format!("100644 blob {blob}\tb").as_bytes(), b"\xff\0"].concat();
            let tree = feed(&mut repo.git(), &["mktree", "-z"], &entry).unwrap();
            let tree = String::from_utf8(tree).unwrap();
            let args = ["commit-tree", "-p", &head, "-m", "x", tree.trim()];
            let files = repo.files(&run(repo.root(), &args), ALL).unwrap();
            assert_eq!(files[0].path, "b\u{fffd}");
            assert!(files[0].content.clone().unwrap_err().contains("UTF-8"));
        }
    }
}
