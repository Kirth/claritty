//! Background writer: takes finished commands from the terminal and stores them.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::config::StoreConfig;
use crate::error::{Result, StoreError};
use crate::git::git_context;
use crate::output_index::OutputIndex;
use crate::redact::Redactor;
use crate::scopes;
use crate::store::{NewCommand, Store};

/// Commands waiting for the writer may use at most this much memory; beyond it new commands are
/// dropped instead of letting a stalled disk grow the terminal's memory.
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;

/// How many commands go into one transaction at most.
const MAX_BATCH: usize = 128;

/// How long the writer waits for more commands before committing a batch.
const BATCH_WINDOW: Duration = Duration::from_millis(50);

/// Pause between parts of long work, during which others can write to the database. At least this
/// long, and half as long as the last part took.
const MIN_PAUSE: Duration = Duration::from_millis(10);

/// Pause after a part that failed.
const RETRY_PAUSE: Duration = Duration::from_secs(60);

/// How often retention is applied.
const RETENTION_INTERVAL: Duration = Duration::from_secs(15 * 60);

enum Message {
    Record(Box<NewCommand>, usize),
    Flush(Sender<()>),
    Shutdown,
}

/// Owns the writer thread. Dropping it writes out everything pending and stops the thread.
pub struct Recorder {
    handle: RecorderHandle,
    thread: Option<JoinHandle<()>>,
}

/// Cheap, cloneable way to submit commands to a [`Recorder`].
#[derive(Clone)]
pub struct RecorderHandle {
    sender: Option<Sender<Message>>,
    pending: Arc<AtomicUsize>,
}

impl Recorder {
    /// Open the database and start the writer thread.
    ///
    /// With `config.enabled == false` nothing is opened and the handle discards commands. Invalid
    /// redaction patterns are logged and skipped rather than keeping the history from working.
    pub fn start(config: &StoreConfig) -> Result<Self> {
        let pending = Arc::new(AtomicUsize::new(0));
        if !config.enabled {
            let handle = RecorderHandle { sender: None, pending };
            return Ok(Self { handle, thread: None });
        }

        let redactor = Redactor::new(&config.redact);
        let store = Store::open(&config.resolved_path())?;
        let (sender, receiver) = mpsc::channel();
        let worker = Worker {
            store,
            redactor,
            config: config.clone(),
            receiver,
            pending: pending.clone(),
            local_host: local_hostname(),
            expired: Vec::new(),
        };
        let thread = thread::Builder::new()
            .name("claritty history".into())
            .spawn(move || worker.run())
            .map_err(StoreError::Io)?;

        Ok(Self { handle: RecorderHandle { sender: Some(sender), pending }, thread: Some(thread) })
    }

    /// A handle for submitting commands.
    pub fn handle(&self) -> RecorderHandle {
        self.handle.clone()
    }

    /// Write everything pending and stop the writer.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let (Some(sender), Some(thread)) = (&self.handle.sender, self.thread.take()) {
            let _ = sender.send(Message::Shutdown);
            if thread.join().is_err() {
                log::error!("History writer thread panicked");
            }
        }
    }
}

impl RecorderHandle {
    /// A handle that discards everything, for a terminal without history.
    pub fn disabled() -> Self {
        Self { sender: None, pending: Arc::new(AtomicUsize::new(0)) }
    }

    /// Queue a command for storage. Never blocks and never fails the caller: when the writer is
    /// gone or overloaded the command is dropped (and logged).
    pub fn record(&self, new: NewCommand) {
        let Some(sender) = &self.sender else { return };

        let record = &new.record;
        let size =
            record.command.len() + record.output.text.len() + scopes::size(&record.scopes) + 512;
        if self.pending.fetch_add(size, Ordering::AcqRel) + size > MAX_PENDING_BYTES {
            self.pending.fetch_sub(size, Ordering::AcqRel);
            log::warn!("History writer is behind, dropping a command");
            return;
        }
        if sender.send(Message::Record(Box::new(new), size)).is_err() {
            self.pending.fetch_sub(size, Ordering::AcqRel);
            log::warn!("History writer is gone, dropping a command");
        }
    }

    /// Block until everything queued so far is on disk. Mostly for tests and shutdown paths.
    pub fn flush(&self) -> Result<()> {
        let Some(sender) = &self.sender else { return Ok(()) };
        let (done, wait) = mpsc::channel();
        sender.send(Message::Flush(done)).map_err(|_| StoreError::Disconnected)?;
        wait.recv().map_err(|_| StoreError::Disconnected)
    }
}

struct Worker {
    store: Store,
    redactor: Redactor,
    config: StoreConfig,
    receiver: Receiver<Message>,
    pending: Arc<AtomicUsize>,
    local_host: Option<String>,
    /// Commands still to be deleted.
    expired: Vec<i64>,
}

impl Worker {
    fn run(mut self) {
        if let Err(err) = self.store.set_output_index(self.config.index_output) {
            log::error!("Failed to change the index over command output: {err}");
        }
        self.retention();
        let mut last_retention = Instant::now();
        // When to do some more work which can wait, if there is any left.
        let mut next_chore = self.chores();

        let mut running = true;
        while running {
            let first = match next_chore {
                Some(at) => {
                    match self.receiver.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(message) => message,
                        Err(RecvTimeoutError::Timeout) => {
                            next_chore = self.chores();
                            continue;
                        },
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                },
                None => match self.receiver.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                },
            };

            let mut batch = Vec::new();
            let mut flushes = Vec::new();
            let mut message = Some(first);
            let deadline = Instant::now() + BATCH_WINDOW;
            while let Some(current) = message.take() {
                match current {
                    Message::Record(new, size) => {
                        self.pending.fetch_sub(size, Ordering::AcqRel);
                        batch.extend(self.prepare(*new));
                    },
                    Message::Flush(done) => {
                        flushes.push(done);
                        break;
                    },
                    Message::Shutdown => {
                        running = false;
                        break;
                    },
                }
                if batch.len() >= MAX_BATCH {
                    break;
                }
                let wait = deadline.saturating_duration_since(Instant::now());
                match self.receiver.recv_timeout(wait) {
                    Ok(next) => message = Some(next),
                    Err(RecvTimeoutError::Timeout) => (),
                    Err(RecvTimeoutError::Disconnected) => running = false,
                }
            }

            self.write(&batch);
            for done in flushes {
                let _ = done.send(());
            }

            if last_retention.elapsed() >= RETENTION_INTERVAL {
                self.retention();
                last_retention = Instant::now();
            }
            if next_chore.is_none() && self.has_chores() {
                next_chore = Some(Instant::now());
            }
        }

        // Commands that arrived behind the shutdown message.
        let mut rest = Vec::new();
        while let Ok(message) = self.receiver.try_recv() {
            if let Message::Record(new, _) = message {
                rest.extend(self.prepare(*new));
            }
        }
        self.write(&rest);
    }

    /// Whether there are commands to delete or to add to the index. Other processes leave the
    /// index incomplete as well.
    fn has_chores(&self) -> bool {
        !self.expired.is_empty()
            || matches!(self.store.output_index(), Ok(OutputIndex::Building { .. }))
    }

    /// Do a small part of the work that can wait. Returns when to go on.
    fn chores(&mut self) -> Option<Instant> {
        if !self.has_chores() {
            return None;
        }
        let start = Instant::now();
        let result = if self.expired.is_empty() {
            self.store.index_outputs().map(|_| ())
        } else {
            self.store.delete_some(&mut self.expired).map(|_| ())
        };
        let pause = match result {
            Ok(()) if self.has_chores() => (start.elapsed() / 2).max(MIN_PAUSE),
            Ok(()) => {
                log::info!("History is cleaned up and indexed");
                return None;
            },
            Err(err) => {
                log::error!("Failed to maintain the history: {err}");
                RETRY_PAUSE
            },
        };
        Some(Instant::now() + pause)
    }

    fn write(&mut self, batch: &[NewCommand]) {
        if batch.is_empty() {
            return;
        }
        // A failure (disk full, locked by a stuck reader, ...) loses this batch but not the
        // terminal; the next batch may well succeed.
        match self.store.insert_batch(batch) {
            Ok(stored) if stored < batch.len() => {
                log::warn!("Recorded {stored} of {} commands", batch.len())
            },
            Ok(_) => (),
            Err(err) => log::error!("Failed to write {} commands to history: {err}", batch.len()),
        }
    }

    /// Look for commands beyond the retention limits. They are deleted by [`Self::chores`].
    fn retention(&mut self) {
        let expired = self
            .store
            .expired(self.config.max_age, self.config.max_rows, SystemTime::now())
            .and_then(|expired| {
                self.store.before_deleting(expired.len())?;
                Ok(expired)
            });
        match expired {
            Ok(expired) => {
                if !expired.is_empty() {
                    log::info!("History retention removes {} commands", expired.len());
                }
                self.expired = expired;
            },
            Err(err) => log::error!("History retention failed: {err}"),
        }
    }

    /// Apply the recording rules: skip ignored commands, redact, add git context.
    fn prepare(&self, mut new: NewCommand) -> Option<NewCommand> {
        if should_skip(&new.record.command, self.config.ignore_space_prefix) {
            return None;
        }

        let record = &mut new.record;
        record.command = self.redactor.redact_command(&record.command).into_owned();
        let output = &mut record.output.text;
        if !output.is_empty() {
            *output = self.redactor.redact_output(output).into_owned();
        }

        if new.git.is_none() {
            // Only a directory on this machine can be inspected.
            let host = record.host.as_deref();
            if !record.is_scope_uncertain
                && scopes::is_local(&record.scopes, host, self.local_host.as_deref())
            {
                new.git = record.cwd.as_deref().and_then(git_context);
            }
        }

        Some(new)
    }
}

/// Commands that are never recorded: empty ones and, optionally, those with a leading space.
fn should_skip(command: &str, ignore_space_prefix: bool) -> bool {
    command.trim().is_empty() || (ignore_space_prefix && command.starts_with(' '))
}

/// Whether two names mean the same machine: with or without domain, in any case.
pub fn same_host(a: &str, b: &str) -> bool {
    let short = |host: &str| host.split('.').next().unwrap_or(host).to_ascii_lowercase();
    a.eq_ignore_ascii_case(b) || short(a) == short(b)
}

/// Name of this machine.
pub fn local_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is valid for `buffer.len()` bytes.
        let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if result == 0 {
            let end = buffer.iter().position(|&byte| byte == 0).unwrap_or(buffer.len());
            let name = String::from_utf8_lossy(&buffer[..end]).into_owned();
            if !name.is_empty() {
                return Some(name);
            }
        }
        None
    }
    #[cfg(not(unix))]
    std::env::var("COMPUTERNAME").ok().filter(|name| !name.is_empty())
}

/// A session id that is unique per process start.
pub fn new_session_id() -> String {
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or_default();
    format!("{:x}-{:x}", std::process::id(), millis)
}
