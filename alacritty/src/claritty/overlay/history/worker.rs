//! The thread that reads the history database for the palette.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, warn};

use claritty_store::{Found, Query, Store, StoreError, git_context};

/// A search caused by typing starts once nothing was typed for this long...
const DEBOUNCE: Duration = Duration::from_millis(30);

/// ...or this long after the first key press.
const MAX_DEBOUNCE: Duration = Duration::from_millis(120);

/// Hosts and branches to choose from at most.
const MAX_SEEN: usize = 8;

/// Work for the thread. A request replaces an earlier one of the same kind that was not started.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// The palette was opened, or uses another database now.
    Open {
        path: PathBuf,
        /// Directory to look up the current git branch of, if it is on this machine.
        directory: Option<PathBuf>,
    },
    Search {
        generation: u64,
        query: Box<Query>,
        /// The query text changed, more changes may follow shortly.
        typing: bool,
    },
    /// Load the recorded output of a command.
    Output { id: i64 },
    /// Count all commands again.
    Count,
    /// Find hosts, and branches in a directory, to choose from.
    Seen { directory: PathBuf },
    /// Remove a command from the history.
    Delete { id: i64 },
    /// The palette was closed.
    Close,
}

#[derive(Debug)]
pub enum Response {
    /// Answer to `Open`.
    Context {
        path: PathBuf,
        branch: Option<String>,
        total: Option<u64>,
    },
    Count {
        path: PathBuf,
        total: Option<u64>,
    },
    Rows {
        generation: u64,
        query: Box<Query>,
        result: Result<Found, Unavailable>,
    },
    Output {
        id: i64,
        output: Result<Option<String>, String>,
    },
    Seen {
        path: PathBuf,
        seen: Seen,
    },
    Deleted {
        id: i64,
        result: Result<(), String>,
        total: Option<u64>,
    },
}

/// Names in the history, those used last first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    pub hosts: Vec<String>,
    pub branches: Vec<String>,
}

/// Why there are no results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// Nothing was recorded yet.
    Missing,
    Failed(String),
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
            let sent = response_sender.send(response).is_ok();
            if sent {
                wake();
            }
        };
        let spawned = thread::Builder::new()
            .name("claritty history search".into())
            .spawn(move || Thread::new(request_receiver, respond).run());
        match spawned {
            Ok(_) => Some(Self { requests, responses }),
            Err(err) => {
                warn!("History search is unavailable: {err}");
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

/// Requests which were received but not started.
#[derive(Default)]
struct Pending {
    /// `Open` or `Close`.
    session: Option<Request>,
    deletes: Vec<i64>,
    search: Option<(u64, Box<Query>, bool)>,
    output: Option<i64>,
    count: bool,
    seen: Option<PathBuf>,
}

impl Pending {
    fn add(&mut self, request: Request) {
        match request {
            Request::Open { .. } | Request::Close => {
                // Whatever was asked for before was for the previous session. Deletions were
                // confirmed by the user, those are still done.
                self.search = None;
                self.output = None;
                self.count = false;
                self.seen = None;
                self.session = Some(request);
            },
            Request::Search { generation, query, typing } => {
                self.search = Some((generation, query, typing));
            },
            Request::Output { id } => self.output = Some(id),
            Request::Count => self.count = true,
            Request::Seen { directory } => self.seen = Some(directory),
            Request::Delete { id } => self.deletes.push(id),
        }
    }

    fn is_empty(&self) -> bool {
        self.session.is_none()
            && self.deletes.is_empty()
            && self.search.is_none()
            && self.output.is_none()
            && !self.count
            && self.seen.is_none()
    }
}

struct Thread<F> {
    requests: Receiver<Request>,
    respond: F,
    pending: Pending,

    path: PathBuf,
    /// Read-only, opened on demand.
    store: Option<Store>,
}

impl<F: Fn(Response)> Thread<F> {
    fn new(requests: Receiver<Request>, respond: F) -> Self {
        Self { requests, respond, pending: Pending::default(), path: PathBuf::new(), store: None }
    }

    fn run(mut self) {
        loop {
            if self.pending.is_empty() {
                match self.requests.recv() {
                    Ok(request) => self.pending.add(request),
                    Err(_) => return,
                }
            }
            while let Ok(request) = self.requests.try_recv() {
                self.pending.add(request);
            }
            self.step();
        }
    }

    /// Do the most important pending thing.
    fn step(&mut self) {
        // Deletions belong to the database that was open when they were requested.
        if !self.pending.deletes.is_empty() {
            let id = self.pending.deletes.remove(0);
            self.delete(id);
        } else if let Some(session) = self.pending.session.take() {
            self.store = None;
            if let Request::Open { path, directory } = session {
                self.path = path;
                let branch = directory
                    .and_then(|directory| git_context(&directory))
                    .and_then(|git| git.branch);
                let total = self.total();
                (self.respond)(Response::Context { path: self.path.clone(), branch, total });
            }
        } else if let Some((_, _, typing)) = self.pending.search {
            if typing {
                self.debounce();
            }
            // Gone if the palette was closed in the meantime.
            if let Some((generation, query, _)) = self.pending.search.take() {
                let start = Instant::now();
                let result = self.search(&query);
                if let Ok(Found { rows, .. }) = &result {
                    debug!("History search: {} rows in {:?}", rows.len(), start.elapsed());
                }
                (self.respond)(Response::Rows { generation, query, result });
            }
        } else if let Some(id) = self.pending.output.take() {
            let output = match self.store() {
                Ok(store) => store.output(id).map_err(|err| err.to_string()),
                Err(_) => Ok(None),
            };
            (self.respond)(Response::Output { id, output });
        } else if std::mem::take(&mut self.pending.count) {
            let total = self.total();
            (self.respond)(Response::Count { path: self.path.clone(), total });
        } else if let Some(directory) = self.pending.seen.take() {
            let start = Instant::now();
            let Ok(store) = self.store() else { return };
            let seen = Seen {
                hosts: store.hosts(MAX_SEEN).unwrap_or_default(),
                branches: store.branches(&directory, MAX_SEEN).unwrap_or_default(),
            };
            debug!("History search: names to choose from in {:?}", start.elapsed());
            (self.respond)(Response::Seen { path: self.path.clone(), seen });
        }
    }

    /// Wait for a pause in typing.
    fn debounce(&mut self) {
        let deadline = Instant::now() + MAX_DEBOUNCE;
        loop {
            let wait = DEBOUNCE.min(deadline.saturating_duration_since(Instant::now()));
            match self.requests.recv_timeout(wait) {
                Ok(request) => {
                    let typing = matches!(request, Request::Search { typing: true, .. });
                    self.pending.add(request);
                    if !typing {
                        return;
                    }
                },
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn store(&mut self) -> Result<&Store, Unavailable> {
        if self.store.is_none() {
            self.store = Some(open(&self.path)?);
        }
        self.store.as_ref().ok_or(Unavailable::Missing)
    }

    fn total(&mut self) -> Option<u64> {
        self.store().ok()?.count().ok()
    }

    fn search(&mut self, query: &Query) -> Result<Found, Unavailable> {
        let result = self.store()?.search(query);
        result.map_err(|err| {
            // Start over with the next search, the file may have been replaced.
            self.store = None;
            Unavailable::Failed(err.to_string())
        })
    }

    fn delete(&mut self, id: i64) {
        // SQLite waits a few seconds for other writers before giving up.
        let result = if self.path.exists() {
            Store::open(&self.path).and_then(|mut store| store.delete(id))
        } else {
            Ok(false)
        };
        if let Err(err) = &result {
            warn!("Could not delete a history entry: {err}");
        }
        let total = self.total();
        let result = result.map(|_| ()).map_err(|err| err.to_string());
        (self.respond)(Response::Deleted { id, result, total });
    }
}

/// Open the database for reading.
fn open(path: &Path) -> Result<Store, Unavailable> {
    match path.try_exists() {
        Ok(true) => (),
        Ok(false) => return Err(Unavailable::Missing),
        Err(err) => return Err(Unavailable::Failed(err.to_string())),
    }
    Store::open_read_only(path).map_err(|err| match err {
        // Just created, the recorder has not set it up yet.
        StoreError::SchemaNotCurrent { found: 0, .. } => Unavailable::Missing,
        err => Unavailable::Failed(err.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use claritty_core::{BlockId, CapturedOutput, CommandRecord};
    use claritty_store::NewCommand;

    use super::*;

    fn add(path: &Path, command: &str) -> i64 {
        let record = CommandRecord {
            block: BlockId(1),
            command: command.into(),
            cwd: Some("/tmp".into()),
            host: None,
            scopes: Default::default(),
            is_scope_uncertain: false,
            exit_code: Some(0),
            started_at: SystemTime::now(),
            duration: Duration::ZERO,
            output: CapturedOutput {
                text: format!("output of {command}\n"),
                truncated_bytes: 0,
                total_lines: 1,
            },
            flags: Default::default(),
        };
        let new = NewCommand { record, session_id: "s".into(), git: None };
        Store::open(path).unwrap().insert(&new).unwrap()
    }

    fn receive(worker: &Worker) -> Response {
        worker.responses.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn search(generation: u64) -> Request {
        Request::Search { generation, query: Box::default(), typing: false }
    }

    #[test]
    fn database_appearing_later_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let worker = Worker::spawn(|| ()).unwrap();

        worker.send(Request::Open { path: path.clone(), directory: None });
        assert!(matches!(receive(&worker), Response::Context { total: None, branch: None, .. }));
        worker.send(search(1));
        let response = receive(&worker);
        assert!(
            matches!(&response, Response::Rows { result: Err(Unavailable::Missing), .. }),
            "{response:?}"
        );

        let id = add(&path, "ls");
        worker.send(search(2));
        match receive(&worker) {
            Response::Rows { generation: 2, result: Ok(found), .. } => {
                assert_eq!(found.rows[0].id, id);
            },
            response => panic!("{response:?}"),
        }
        worker.send(Request::Output { id });
        match receive(&worker) {
            Response::Output { output: Ok(Some(output)), .. } => {
                assert_eq!(output, "output of ls\n")
            },
            response => panic!("{response:?}"),
        }
    }

    #[test]
    fn unusable_database_has_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        std::fs::write(&path, "this is not a database, just some text in a file").unwrap();
        assert!(matches!(open(&path), Err(Unavailable::Failed(_))));
        assert!(matches!(open(&dir.path().join("none.db")), Err(Unavailable::Missing)));

        std::fs::write(&path, "").unwrap();
        assert!(matches!(open(&path), Err(Unavailable::Missing)));
    }

    #[test]
    fn delete_removes_only_that_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let (first, second) = (add(&path, "one"), add(&path, "two"));

        let worker = Worker::spawn(|| ()).unwrap();
        worker.send(Request::Open { path: path.clone(), directory: None });
        assert!(matches!(receive(&worker), Response::Context { total: Some(2), .. }));
        worker.send(Request::Delete { id: first });
        match receive(&worker) {
            Response::Deleted { id, result: Ok(()), total: Some(1) } => assert_eq!(id, first),
            response => panic!("{response:?}"),
        }
        worker.send(search(1));
        match receive(&worker) {
            Response::Rows { result: Ok(found), .. } => {
                assert_eq!(found.rows.iter().map(|row| row.id).collect::<Vec<_>>(), [second]);
            },
            response => panic!("{response:?}"),
        }
    }

    #[test]
    fn only_the_latest_request_is_kept() {
        let mut pending = Pending::default();
        pending.add(search(1));
        pending.add(Request::Output { id: 1 });
        pending.add(Request::Delete { id: 9 });
        pending.add(search(2));
        pending.add(Request::Output { id: 2 });
        assert_eq!(pending.search.as_ref().unwrap().0, 2);
        assert_eq!(pending.output, Some(2));

        // Closing drops everything but confirmed deletions.
        pending.add(Request::Close);
        assert!(pending.search.is_none() && pending.output.is_none());
        assert_eq!(pending.deletes, [9]);
    }

    #[test]
    fn typing_is_debounced() {
        let (sender, requests) = mpsc::channel();
        let typed =
            |generation| Request::Search { generation, query: Box::default(), typing: true };
        let responses = std::cell::RefCell::new(Vec::new());
        let mut thread = Thread::new(requests, |response| responses.borrow_mut().push(response));
        thread.pending.add(typed(1));
        sender.send(typed(2)).unwrap();
        sender.send(typed(3)).unwrap();
        thread.step();
        assert!(thread.pending.is_empty());
        let responses = responses.borrow();
        assert!(matches!(responses[..], [Response::Rows { generation: 3, .. }]), "{responses:?}");
    }
}
