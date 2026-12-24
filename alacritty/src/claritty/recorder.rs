//! Command history recording: hands the commands the terminals report to `claritty_store`.
//!
//! There is one writer per process, shared by all windows. Everything that touches the disk
//! (opening the database, redacting, git lookups, inserting) happens off the UI thread, which only
//! sends finished commands into a channel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ahash::RandomState;
use log::{error, warn};
use serde::Serialize;
use winit::window::WindowId;

use alacritty_config_derive::ConfigDeserialize;
use claritty_core::{CommandRecord, DEFAULT_CAPTURE_LIMIT};
use claritty_store::{NewCommand, Recorder, StoreConfig, new_session_id};

/// `[history]` config section.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct HistoryConfig {
    /// Record finished commands.
    pub enabled: bool,

    /// Database location, the default of [`claritty_store::default_db_path`] when unset.
    pub path: Option<PathBuf>,

    /// Days after which commands are deleted, 0 to keep them forever.
    pub max_age: u64,

    /// Number of commands to keep, 0 for no limit.
    pub max_rows: usize,

    /// Do not record commands starting with a space.
    pub ignore_space_prefix: bool,

    /// Regular expressions redacted on top of the builtin rules.
    pub redact: Vec<String>,

    /// Output kept per command in bytes, 0 to record no output.
    pub max_output_bytes: usize,

    /// Keep an index over the output, for searches with `out:`.
    pub index_output: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: None,
            max_age: 365,
            max_rows: 200_000,
            ignore_space_prefix: true,
            redact: Vec::new(),
            max_output_bytes: DEFAULT_CAPTURE_LIMIT,
            index_output: true,
        }
    }
}

impl HistoryConfig {
    /// Output capture limit for the terminal, 0 when nothing would be recorded anyway.
    pub fn capture_limit(&self) -> usize {
        if self.enabled { self.max_output_bytes } else { 0 }
    }

    /// Location of the database.
    pub fn database_path(&self) -> PathBuf {
        self.store_config().resolved_path()
    }

    /// The settings of the store.
    fn store_config(&self) -> StoreConfig {
        let seconds_per_day = 24 * 60 * 60;
        StoreConfig {
            enabled: self.enabled,
            path: self.path.as_deref().map(expand_home),
            max_age: (self.max_age != 0)
                .then(|| Duration::from_secs(self.max_age.saturating_mul(seconds_per_day))),
            max_rows: (self.max_rows != 0).then_some(self.max_rows),
            ignore_space_prefix: self.ignore_space_prefix,
            redact: self.redact.clone(),
            index_output: self.index_output,
        }
    }
}

/// Replace a leading `~` with the home directory.
fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), home::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    }
}

/// Whether the writer of this process works, a [`RecorderState`].
static STATE: AtomicU8 = AtomicU8::new(RecorderState::Starting as u8);

/// What became of opening the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderState {
    /// Nothing is known yet.
    Starting,
    Recording,
    /// Commands are not recorded because of an error, which was logged.
    Unavailable,
}

impl RecorderState {
    pub fn current() -> Self {
        match STATE.load(Ordering::Acquire) {
            state if state == Self::Recording as u8 => Self::Recording,
            state if state == Self::Unavailable as u8 => Self::Unavailable,
            _ => Self::Starting,
        }
    }

    fn set(self) {
        if STATE.swap(self as u8, Ordering::AcqRel) != self as u8 {
            Listener::notify(Topic::State);
        }
    }
}

/// What a [`Listener`] is told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Topic {
    Written,
    State,
}

/// Everyone who wants to know about commands written by this process, or its [`RecorderState`].
static LISTENERS: Mutex<Vec<Weak<Listener>>> = Mutex::new(Vec::new());

/// Learns about commands written to the history of this process, until it is dropped.
///
/// Commands recorded by other processes are not noticed.
pub struct Listener {
    topic: Topic,
    written: AtomicBool,
    wake: Mutex<Box<dyn Fn() + Send>>,
}

impl Listener {
    /// `wake` is called from another thread after something was written.
    pub fn new(wake: impl Fn() + Send + 'static) -> Arc<Self> {
        Self::register(Topic::Written, wake)
    }

    /// `wake` is called, possibly from another thread, when [`RecorderState::current`] changes.
    /// This listener does not learn about commands.
    pub fn for_state(wake: impl Fn() + Send + 'static) -> Arc<Self> {
        Self::register(Topic::State, wake)
    }

    fn register(topic: Topic, wake: impl Fn() + Send + 'static) -> Arc<Self> {
        let wake = Mutex::new(Box::new(wake) as Box<dyn Fn() + Send>);
        let listener = Arc::new(Self { topic, written: AtomicBool::new(false), wake });
        let mut listeners = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
        listeners.retain(|listener| listener.strong_count() > 0);
        listeners.push(Arc::downgrade(&listener));
        listener
    }

    /// Whether something was written since the last call.
    pub fn take_written(&self) -> bool {
        self.written.swap(false, Ordering::AcqRel)
    }

    fn notify(topic: Topic) {
        let listeners: Vec<_> = {
            let listeners = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
            listeners.iter().filter_map(Weak::upgrade).collect()
        };
        for listener in listeners.iter().filter(|listener| listener.topic == topic) {
            listener.written.store(true, Ordering::Release);
            (listener.wake.lock().unwrap_or_else(PoisonError::into_inner))();
        }
    }
}

/// The history of this process.
///
/// Dropping it writes out everything pending.
#[derive(Default)]
pub struct History {
    writer: Option<Writer>,

    /// Writers replaced after a config change, still to be waited for.
    retired: Vec<JoinHandle<()>>,

    /// Session id of every window which has recorded a command.
    sessions: HashMap<WindowId, String, RandomState>,

    /// Number of sessions handed out, to keep their ids unique.
    session_count: u64,
}

impl History {
    /// Open the history right away if it is enabled, so problems are reported at startup.
    pub fn new(config: &HistoryConfig) -> Self {
        let mut history = Self::default();
        history.update(config);
        history
    }

    /// Apply a changed configuration.
    ///
    /// A disabled history keeps its writer: whether a command is recorded is decided by the
    /// config of its window, see [`Self::record`].
    pub fn update(&mut self, config: &HistoryConfig) {
        if !config.enabled {
            return;
        }

        let config = config.store_config();
        if self.writer.as_ref().is_some_and(|writer| writer.config == config) {
            return;
        }

        // Closing the channel makes the old writer flush and stop on its own thread.
        if let Some(writer) = self.writer.take() {
            self.retired.push(writer.thread);
        }
        self.writer = Writer::spawn(config);
    }

    /// Record a command which finished in `window`, whose configuration is `config`.
    ///
    /// Never blocks.
    pub fn record(&mut self, window: WindowId, config: &HistoryConfig, record: Arc<CommandRecord>) {
        if !config.enabled {
            return;
        }

        if self.writer.is_none() {
            self.update(config);
        }
        let Some(writer) = &self.writer else { return };

        let session_id = self.sessions.entry(window).or_insert_with(|| {
            self.session_count += 1;
            format!("{}-{}", new_session_id(), self.session_count)
        });

        let command = NewCommand {
            record: Arc::unwrap_or_clone(record),
            session_id: session_id.clone(),
            git: None,
        };

        // This only fails when the database could not be opened, which has been reported.
        let _ = writer.sender.send(command);
    }

    /// The window is gone, a new one with the same id is a new session.
    pub fn forget_window(&mut self, window: WindowId) {
        self.sessions.remove(&window);
    }

    /// Write out everything pending and stop.
    pub fn shutdown(&mut self) {
        // Dropping the sender ends the writer's loop.
        let current = self.writer.take().map(|writer| writer.thread);
        for thread in self.retired.drain(..).chain(current) {
            if thread.join().is_err() {
                error!("History thread panicked");
            }
        }
    }
}

impl Drop for History {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Thread owning the [`Recorder`], so that opening the database never stalls the UI.
struct Writer {
    config: StoreConfig,
    sender: Sender<NewCommand>,
    thread: JoinHandle<()>,
}

impl Writer {
    fn spawn(config: StoreConfig) -> Option<Self> {
        let (sender, receiver) = mpsc::channel();
        let thread_config = config.clone();
        let spawned = thread::Builder::new()
            .name("claritty history feed".into())
            .spawn(move || Self::run(&thread_config, receiver));

        match spawned {
            Ok(thread) => Some(Self { config, sender, thread }),
            Err(err) => {
                warn!("Command history is unavailable: {err}");
                RecorderState::Unavailable.set();
                None
            },
        }
    }

    fn run(config: &StoreConfig, receiver: Receiver<NewCommand>) {
        let recorder = match Recorder::start(config) {
            Ok(recorder) => recorder,
            Err(err) => {
                let path = config.resolved_path();
                warn!("Command history is unavailable ({}): {err}", path.display());
                RecorderState::Unavailable.set();
                return;
            },
        };

        RecorderState::Recording.set();
        let handle = recorder.handle();
        while let Ok(command) = receiver.recv() {
            handle.record(command);
            for command in receiver.try_iter() {
                handle.record(command);
            }
            // Waits until they are in the database, for those who want to look at them there.
            if handle.flush().is_ok() {
                Listener::notify(Topic::Written);
            }
        }

        // Dropping the recorder writes out what is pending.
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use claritty_core::{BlockId, CapturedOutput};
    use claritty_store::{Query, Store};

    use super::*;

    fn parse(toml: &str) -> HistoryConfig {
        toml::from_str(toml).unwrap()
    }

    fn record(command: &str) -> Arc<CommandRecord> {
        Arc::new(CommandRecord {
            block: BlockId(1),
            command: command.into(),
            cwd: None,
            host: None,
            scopes: Default::default(),
            is_scope_uncertain: false,
            exit_code: Some(0),
            started_at: SystemTime::now(),
            duration: Duration::from_millis(1),
            output: CapturedOutput::default(),
            flags: Default::default(),
        })
    }

    fn config_at(path: &Path) -> HistoryConfig {
        HistoryConfig { path: Some(path.to_owned()), ..Default::default() }
    }

    fn commands(path: &Path) -> Vec<(String, String)> {
        let store = Store::open_read_only(path).unwrap();
        let mut rows = store.query(&Query::default()).unwrap();
        rows.sort_by_key(|row| row.id);
        rows.into_iter().map(|row| (row.command, row.session_id)).collect()
    }

    #[test]
    fn defaults_match_the_store() {
        let config = HistoryConfig::default();
        assert_eq!(config.store_config(), StoreConfig::default());
        assert_eq!(config.capture_limit(), DEFAULT_CAPTURE_LIMIT);
        assert_eq!(parse(""), config);
    }

    #[test]
    fn every_key_is_mapped() {
        let config = parse(
            r#"
            path = "/tmp/h.db"
            max_age = 2
            max_rows = 7
            ignore_space_prefix = false
            redact = ["secret-[0-9]+"]
            max_output_bytes = 100
            index_output = false
            "#,
        );
        let expected = StoreConfig {
            enabled: true,
            path: Some("/tmp/h.db".into()),
            max_age: Some(Duration::from_secs(2 * 86_400)),
            max_rows: Some(7),
            ignore_space_prefix: false,
            redact: vec!["secret-[0-9]+".into()],
            index_output: false,
        };
        assert_eq!(config.store_config(), expected);
        assert_eq!(config.capture_limit(), 100);
    }

    #[test]
    fn zero_means_unlimited() {
        let config = parse("max_age = 0\nmax_rows = 0").store_config();
        assert_eq!(config.max_age, None);
        assert_eq!(config.max_rows, None);
    }

    #[test]
    fn disabled_history_captures_nothing() {
        let config = parse("enabled = false");
        assert_eq!(config.capture_limit(), 0);
        assert!(!config.store_config().enabled);
    }

    #[test]
    fn home_is_expanded() {
        let home = home::home_dir().unwrap();
        assert_eq!(expand_home(Path::new("~/a/h.db")), home.join("a/h.db"));
        assert_eq!(expand_home(Path::new("/a/~/h.db")), Path::new("/a/~/h.db"));
    }

    #[test]
    fn windows_are_separate_sessions_and_shutdown_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let config = config_at(&path);
        let (first, second) = (WindowId::from(1), WindowId::from(2));

        let mut history = History::new(&config);
        history.record(first, &config, record("a"));
        history.record(second, &config, record("b"));
        history.record(first, &config, record("c"));
        history.forget_window(first);
        history.record(first, &config, record("d"));
        drop(history);

        let rows = commands(&path);
        assert_eq!(rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d"]);
        assert_eq!(rows[0].1, rows[2].1);
        assert_ne!(rows[0].1, rows[1].1);
        assert_ne!(rows[0].1, rows[3].1);
    }

    #[test]
    fn disabled_window_is_not_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let disabled = HistoryConfig { enabled: false, ..config_at(&path) };

        let mut history = History::new(&disabled);
        history.record(WindowId::from(1), &disabled, record("a"));
        history.shutdown();
        assert!(!path.exists());

        // Enabled later on, without a restart.
        history.record(WindowId::from(1), &config_at(&path), record("b"));
        history.shutdown();
        assert_eq!(commands(&path).len(), 1);
    }

    #[test]
    fn changed_config_replaces_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old.db"), dir.path().join("new.db"));
        let window = WindowId::from(1);

        let mut history = History::new(&config_at(&old));
        history.record(window, &config_at(&old), record("a"));
        history.update(&config_at(&new));
        history.record(window, &config_at(&new), record("b"));
        history.shutdown();

        assert_eq!(commands(&old)[0].0, "a");
        assert_eq!(commands(&new)[0].0, "b");
    }

    #[test]
    fn listeners_find_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let config = config_at(&path);
        let (sender, woken) = mpsc::channel();
        let listener = Listener::new(move || {
            let _ = sender.send(());
        });

        let mut history = History::new(&config);
        history.record(WindowId::from(1), &config, record("a"));
        // Other tests write as well, maybe while this database is still being created. Several
        // writes can share one flag.
        let is_written = || {
            let store = Store::open_read_only(&path).ok()?;
            Some(!store.query(&Query::default()).ok()?.is_empty())
        };
        let mut noticed = false;
        while is_written() != Some(true) {
            woken.recv_timeout(Duration::from_secs(20)).unwrap();
            noticed |= listener.take_written();
        }
        assert!(noticed || listener.take_written());

        drop(listener);
        history.record(WindowId::from(1), &config, record("b"));
        history.shutdown();
        while woken.try_recv().is_ok() {}
        assert!(woken.recv().is_err(), "the listener is gone");
    }

    #[test]
    fn unusable_database_is_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let config = config_at(&file.join("h.db"));

        let mut history = History::new(&config);
        history.record(WindowId::from(1), &config, record("a"));
        history.shutdown();
    }
}
