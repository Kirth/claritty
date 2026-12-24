//! The thread that waits for the disk and for `git`, so that the event loop does not have to.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, warn};

use claritty_core::BlockId;
use claritty_store::{CommandSummary, CwdFilter, ExitFilter, Query, Store, same_host};

use crate::claritty::overlay::status_bar::git::{self, Head, Status};

/// Fewest runs of a command that say how long it usually takes.
const MIN_RUNS: usize = 3;

/// Most runs that count, the latest ones.
const MAX_RUNS: usize = 25;

/// Most commands to look at. The search also finds others that contain the same words.
const MAX_ROWS: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// The state of the repository a directory is in.
    Git { directory: PathBuf, generation: u64, at: Instant },
    /// How long a command usually takes.
    Usual(Usual),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usual {
    pub block: BlockId,
    pub database: PathBuf,
    pub command: String,
    pub directory: PathBuf,
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    /// Sent early if it is not the same as before, as the status can take a moment.
    Head {
        generation: u64,
        head: Option<Head>,
    },
    /// Answers `Git`, without a status if there is no telling.
    Git {
        generation: u64,
        head: Option<Head>,
        status: Option<Status>,
    },
    Usual {
        block: BlockId,
        duration: Option<Duration>,
    },
}

/// Handle on the thread, which ends when this is dropped.
pub struct Worker {
    requests: Sender<Request>,
    responses: Receiver<Response>,
}

impl Worker {
    /// Start the thread. It calls `wake` after every response.
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Option<Self> {
        let (requests, request_receiver) = mpsc::channel();
        let (response_sender, responses) = mpsc::channel();
        let respond = move |response| {
            if response_sender.send(response).is_ok() {
                wake();
            }
        };
        let spawned = thread::Builder::new()
            .name("claritty status bar".into())
            .spawn(move || run(&request_receiver, respond));
        match spawned {
            Ok(_) => Some(Self { requests, responses }),
            Err(err) => {
                warn!("The status bar has no git state: {err}");
                None
            },
        }
    }

    pub fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    pub fn try_recv(&self) -> Option<Response> {
        self.responses.try_recv().ok()
    }
}

fn run(requests: &Receiver<Request>, respond: impl Fn(Response)) {
    let mut known_head = None;
    while let Ok(request) = requests.recv() {
        // Only the latest of each kind matters.
        let (mut git, mut usual) = (None, None);
        for request in std::iter::once(request).chain(requests.try_iter()) {
            match request {
                Request::Git { directory, generation, at } => {
                    git = Some((directory, generation, at));
                },
                Request::Usual(request) => usual = Some(request),
            }
        }

        if let Some(request) = usual {
            let duration = usual_duration(&request);
            respond(Response::Usual { block: request.block, duration });
        }
        if let Some((directory, generation, at)) = git {
            let head = git::head(&directory);
            if head.is_some() && head != known_head {
                respond(Response::Head { generation, head: head.clone() });
            }
            let status = head.as_ref().and_then(|head| git::status(&head.root, at));
            known_head.clone_from(&head);
            respond(Response::Git { generation, head, status });
        }
    }
}

/// Median duration of successful runs of the same command in the same directory.
fn usual_duration(request: &Usual) -> Option<Duration> {
    let runs = find_runs(&request.database, request).unwrap_or_else(|err| {
        debug!("Cannot look up earlier runs of the command: {err}");
        Vec::new()
    });
    median(runs)
}

fn find_runs(database: &Path, request: &Usual) -> claritty_store::Result<Vec<Duration>> {
    let store = Store::open_read_only(database)?;
    let rows = store.query(&Query {
        text: Some(request.command.clone()),
        cwd: Some(CwdFilter::Exact(request.directory.clone())),
        exit: ExitFilter::Succeeded,
        limit: Some(MAX_ROWS),
        ..Default::default()
    })?;
    let same = |row: &CommandSummary| {
        let on_same_host = match (&row.host, &request.host) {
            (Some(a), Some(b)) => same_host(a, b),
            (a, b) => a == b,
        };
        row.command.trim() == request.command.trim() && on_same_host
    };
    Ok(rows.into_iter().filter(same).take(MAX_RUNS).map(|row| row.duration).collect())
}

fn median(mut durations: Vec<Duration>) -> Option<Duration> {
    if durations.len() < MIN_RUNS {
        return None;
    }
    durations.sort_unstable();
    let middle = durations.len() / 2;
    let upper = durations[middle];
    Some(if durations.len() % 2 == 1 { upper } else { (durations[middle - 1] + upper) / 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::SystemTime;

    use claritty_core::{CapturedOutput, CommandRecord};
    use claritty_store::NewCommand;

    #[test]
    fn medians() {
        let median = |seconds: &[u64]| {
            median(seconds.iter().copied().map(Duration::from_secs).collect())
                .map(|median| median.as_secs())
        };
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[1, 2]), None);
        assert_eq!(median(&[9, 1, 2]), Some(2));
        assert_eq!(median(&[100, 1, 2, 4]), Some(3));
    }

    #[test]
    fn earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("h.db");
        let mut store = Store::open(&database).unwrap();
        let mut add = |command: &str, cwd: &str, host: &str, exit_code, seconds| {
            let record = CommandRecord {
                block: BlockId(1),
                command: command.into(),
                cwd: Some(cwd.into()),
                host: Some(host.into()),
                exit_code: Some(exit_code),
                started_at: SystemTime::now(),
                duration: Duration::from_secs(seconds),
                output: CapturedOutput::default(),
            };
            let session_id = "s".into();
            store.insert(&NewCommand { record, session_id, git: None }).unwrap();
        };
        add("cargo test", "/a", "box", 0, 10);
        add("cargo test", "/a", "box.example.org", 0, 30);
        let request = |command: &str| Usual {
            block: BlockId(1),
            database: database.clone(),
            command: command.into(),
            directory: "/a".into(),
            host: Some("box".into()),
        };
        // None of these count.
        add("cargo test", "/a", "box", 101, 1);
        add("cargo test", "/b", "box", 0, 1);
        add("cargo test", "/a", "web", 0, 1);
        add("cargo test -p x", "/a", "box", 0, 1);
        assert_eq!(usual_duration(&request("cargo test")), None);

        add("cargo test", "/a", "box", 0, 20);
        assert_eq!(usual_duration(&request("cargo test")), Some(Duration::from_secs(20)));
        assert_eq!(usual_duration(&request("cargo")), None);

        let mut missing = request("cargo test");
        missing.database = dir.path().join("missing.db");
        assert_eq!(usual_duration(&missing), None);
        assert!(!missing.database.exists());
    }
}
