//! State of a git repository, for a thread that may wait for it.
//!
//! Branch and commit are read from `.git`. How far the branch is from its upstream and how many
//! files changed takes a look at the commits, the index and every file, which is left to
//! `git status`. That can take long in a large repository, so it has [`BUDGET`] to finish and is
//! killed otherwise. After that the repository is left alone for a while, longer every time. No
//! two run in the same repository at once, whichever window asks.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use log::debug;

use claritty_store::git_context;

/// Time `git status` may take.
const BUDGET: Duration = Duration::from_millis(300);

/// How long a repository is left alone after `git status` took too long, at first and at most.
const MIN_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(10 * 60);

/// Characters shown of a commit hash.
const SHORT_HASH: usize = 7;

/// Repository and what is checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// Top of the working tree.
    pub root: PathBuf,
    /// Branch, otherwise the start of the commit hash.
    pub name: String,
    pub is_detached: bool,
}

impl Head {
    /// What a shell in `root` calls it: a branch, or the start of the commit hash. There is no
    /// telling the two apart for certain.
    pub fn reported(root: PathBuf, name: &str) -> Self {
        let is_hash = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        let is_detached = name.len() == SHORT_HASH && name.chars().all(is_hash);
        Self { root, name: name.into(), is_detached }
    }
}

/// What `git status` says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Status {
    pub ahead: usize,
    pub behind: usize,
    pub changed: usize,
}

/// Find the repository a directory is in.
pub fn head(directory: &Path) -> Option<Head> {
    let root = directory.ancestors().find(|directory| directory.join(".git").exists())?;
    let context = git_context(root)?;
    let (name, is_detached) = match (context.branch, context.commit) {
        (Some(branch), _) => (branch, false),
        (None, Some(commit)) => (commit.chars().take(SHORT_HASH).collect(), true),
        (None, None) => return None,
    };
    let name = name.chars().filter(|c| !c.is_control()).collect();
    Some(Head { root: root.to_owned(), name, is_detached })
}

/// What is known about running `git status` in a repository.
#[derive(Default)]
struct Repository {
    /// When the last successful run started, and its result.
    last: Option<(Instant, Status)>,
    backoff: Backoff,
}

#[derive(Default)]
struct Backoff {
    delay: Duration,
    until: Option<Instant>,
}

impl Backoff {
    fn is_over(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    fn fail(&mut self, now: Instant) {
        self.delay = (self.delay * 2).clamp(MIN_BACKOFF, MAX_BACKOFF);
        self.until = Some(now + self.delay);
    }
}

/// Repositories by the top of their working tree. Locked while `git` runs there.
static REPOSITORIES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Repository>>>>> =
    LazyLock::new(Default::default);

/// Status of the repository as of `requested` or later, `None` if there is no telling now.
///
/// Takes little more than [`BUDGET`], or twice that if another window asked as well.
pub fn status(root: &Path, requested: Instant) -> Option<Status> {
    let repository = {
        let mut repositories = REPOSITORIES.lock().unwrap_or_else(PoisonError::into_inner);
        repositories.entry(root.to_owned()).or_default().clone()
    };
    let mut repository = repository.lock().unwrap_or_else(PoisonError::into_inner);

    // Another window may have asked while this one was waiting.
    if let Some((_, status)) = repository.last.filter(|(started, _)| *started >= requested) {
        return Some(status);
    }
    let started = Instant::now();
    if !repository.backoff.is_over(started) {
        return None;
    }

    let status = run(status_command(root), BUDGET);
    debug!("git status took {:?}, finished: {}", started.elapsed(), status.is_some());
    match status {
        Some(status) => {
            repository.last = Some((started, status));
            repository.backoff = Backoff::default();
        },
        None => repository.backoff.fail(Instant::now()),
    }
    status
}

fn status_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        // Do not get in the way of other commands, and do not start a daemon the repository asks
        // for.
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["status", "--porcelain=v2", "--branch", "--ignore-submodules=dirty"])
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}

/// Run `git status`, `None` if it fails or is not done in time.
fn run(mut command: Command, budget: Duration) -> Option<Status> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // To also stop what it started.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);

    let deadline = Instant::now() + budget;
    let mut child = command.spawn().ok()?;
    let (sender, receiver) = mpsc::channel();
    let reader = child.stdout.take().and_then(|output| {
        let read = move || {
            let _ = sender.send(parse_status(output));
        };
        thread::Builder::new().name("claritty git output".into()).spawn(read).ok()
    });

    let remaining = deadline.saturating_duration_since(Instant::now());
    let status = reader.and_then(|_| receiver.recv_timeout(remaining).ok());
    if status.is_none() {
        kill(&mut child);
    }
    // It is done after closing its output.
    let succeeded = child.wait().is_ok_and(|exit| exit.success());
    status.filter(|_| succeeded)
}

fn kill(child: &mut Child) {
    // SAFETY: The child was not waited for, so its id is still the one of its process group.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
}

/// Read the output of `git status --porcelain=v2 --branch`.
fn parse_status(output: impl Read) -> Status {
    let mut status = Status::default();
    let mut lines = BufReader::new(output);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line).is_ok_and(|length| length > 0) {
        match line.first() {
            Some(b'#') => {
                let line = String::from_utf8_lossy(&line);
                if let Some(distance) = line.strip_prefix("# branch.ab ") {
                    let mut numbers = distance.split_whitespace().map(|number| {
                        number.trim_start_matches(['+', '-']).parse().unwrap_or_default()
                    });
                    status.ahead = numbers.next().unwrap_or_default();
                    status.behind = numbers.next().unwrap_or_default();
                }
            },
            // Changed, renamed, unmerged and untracked.
            Some(b'1' | b'2' | b'u' | b'?') => status.changed += 1,
            _ => (),
        }
        line.clear();
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn porcelain_output() {
        let output = "# branch.oid 0123\n# branch.head main\n# branch.upstream origin/main\n\
                      # branch.ab +2 -13\n1 .M N... 100644 100644 100644 0 0 a.rs\n\
                      2 R. N... 100644 100644 100644 0 0 R100 b.rs\tc.rs\n\
                      u UU N... 1 1 1 1 0 0 0 d.rs\n? new\n! ignored\n";
        let expected = Status { ahead: 2, behind: 13, changed: 4 };
        assert_eq!(parse_status(output.as_bytes()), expected);
        assert_eq!(parse_status(&b"# branch.oid (initial)\n"[..]), Status::default());
        assert_eq!(parse_status(&b"# branch.ab +? -\xff\n? \xff\n"[..]).changed, 1);
    }

    #[test]
    fn heads() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join("repo/.git");
        let sub = dir.path().join("repo/src");
        fs::create_dir_all(&git).unwrap();
        fs::create_dir_all(&sub).unwrap();
        let expect = |directory: &Path, root: &str, name: &str, is_detached| {
            let root = dir.path().join(root);
            assert_eq!(head(directory), Some(Head { root, name: name.into(), is_detached }));
        };

        // The branch does not need a commit, or could be in `packed-refs`.
        fs::write(git.join("HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        expect(&sub, "repo", "feature/x", false);
        fs::write(git.join("packed-refs"), format!("{HASH} refs/heads/feature/x\n")).unwrap();
        expect(&sub, "repo", "feature/x", false);
        fs::write(git.join("HEAD"), format!("{HASH}\n")).unwrap();
        expect(&sub, "repo", "0123456", true);

        // A linked worktree.
        let linked = git.join("worktrees/tree");
        let tree = dir.path().join("tree");
        fs::create_dir_all(&linked).unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(linked.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(linked.join("commondir"), "../..\n").unwrap();
        fs::write(tree.join(".git"), format!("gitdir: {}\n", linked.display())).unwrap();
        expect(&tree, "tree", "topic", false);

        assert_eq!(head(dir.path()), None);
    }

    #[test]
    fn backoff_grows() {
        let mut backoff = Backoff::default();
        let now = Instant::now();
        assert!(backoff.is_over(now));
        backoff.fail(now);
        assert!(!backoff.is_over(now) && backoff.is_over(now + MIN_BACKOFF));
        backoff.fail(now);
        assert!(!backoff.is_over(now + MIN_BACKOFF) && backoff.is_over(now + 2 * MIN_BACKOFF));
        for _ in 0..20 {
            backoff.fail(now);
        }
        assert!(backoff.is_over(now + MAX_BACKOFF));
    }

    #[cfg(unix)]
    #[test]
    fn slow_commands_are_killed() {
        let shell = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let long = Duration::from_secs(20);
        assert_eq!(run(shell("echo '? x'"), long).unwrap().changed, 1);
        assert_eq!(run(shell("echo '? x'; exit 128"), long), None);
        assert_eq!(run(Command::new("/does/not/exist"), long), None);

        // Along with what they started.
        let started = Instant::now();
        assert_eq!(run(shell("echo '? x'; sleep 30 & sleep 30"), Duration::from_millis(50)), None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
