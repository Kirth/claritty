//! Asking the cluster about the resource the pointer rests on.
//!
//! This runs `kubectl` itself, so it is careful:
//!
//! - It only happens for a card that is showing, never for everything in a table.
//! - There is one call at a time. A newer one ends the one before.
//! - Answers are used for a few seconds. After a failure a context is left alone for a minute.
//! - It only ever reads: `get` for one resource, then its events. Both are written here, and every
//!   argument follows the [rules](names) for what it is. No shell is involved on this machine.
//! - Secrets are not asked for at all.
//! - The program has no terminal and no input, a time limit, and a limit for what it prints.
//!
//! Output is untrusted, and it says which configuration was used. Such a file can name programs to
//! run, so only those in `~/.kube`, and the ones this process was given itself, are used.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use log::{debug, warn};
use parking_lot::{Condvar, Mutex};
use serde_json::Value;

use claritty_core::kube::{Namespace, names};

use super::facts::{self, Facts, Rows};
use super::{Config, Subject};
use crate::claritty::overlay::OverlayWaker;
use crate::claritty::remote::agent::{Error as AgentError, KubeQuery};
use crate::claritty::remote::channel::Channel;

/// The pointer has to rest for this long.
pub const DWELL: Duration = Duration::from_millis(400);

/// Largest answer.
const MAX_OUTPUT: u64 = 2 << 20;

/// Most answers kept.
const MAX_ANSWERS: usize = 64;

/// Threads end after waiting this long for work.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long an answer from another machine can take, connecting included.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct Settings {
    /// How long answers are used.
    pub cache: Duration,
    /// How long a context is left alone after a failure.
    pub back_off: Duration,
    /// When `kubectl` is ended.
    pub timeout: Duration,
    /// Where to look for it, instead of where the environment says.
    pub path: Option<OsString>,
    pub home: Option<String>,
    /// Configuration this process was given.
    pub kubeconfig: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            cache: Duration::from_secs(6),
            back_off: Duration::from_secs(60),
            timeout: Duration::from_secs(8),
            path: None,
            home: home::home_dir().and_then(|home| home.into_os_string().into_string().ok()),
            kubeconfig: std::env::var("KUBECONFIG").ok().filter(|path| !path.is_empty()),
        }
    }
}

/// A cluster, and the way to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Cluster {
    /// The machine, empty for this one.
    host: String,
    program: &'static str,
    /// Value of `KUBECONFIG`.
    config: Option<String>,
    context: Option<String>,
}

/// A resource to ask for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Query {
    cluster: Cluster,
    namespace: Option<String>,
    kind: String,
    name: String,
    /// Ask for the events of a resource of this kind, as it is written in manifests.
    events_of: Option<String>,
}

/// What is known about a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// There is none, and the reason was told before.
    Nothing,
    /// The reason.
    Unavailable(String),
    Loading,
    Gone,
    Found {
        facts: Facts,
        events: Option<Rows>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    Gone,
    Facts(Facts),
    Events(Rows),
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Nobody waits for it anymore.
    Cancelled,
    Gone,
    Error(String),
}

#[derive(Default)]
pub struct Live {
    shared: Arc<Shared>,
    waker: Option<OverlayWaker>,
    /// Problems that were told, and for which resource.
    told: HashMap<(String, String), String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    work: Condvar,
}

#[derive(Default)]
struct State {
    settings: Settings,
    answers: HashMap<Query, (Instant, Found)>,
    failed: HashMap<Cluster, (Instant, String)>,
    next: Option<(Query, Option<Channel>)>,
    running: Option<(Query, Arc<AtomicBool>)>,
    has_worker: bool,
    closed: bool,
}

impl Query {
    /// `Err` with the reason if it is better not to ask.
    fn new(subject: &Subject, settings: &Settings) -> Result<Self, String> {
        let (resource, session) = (&subject.resource, &subject.session);
        if is_secret(&resource.kind) {
            return Err("secrets are not read".into());
        }
        if session.sudo {
            return Err("kubectl needs sudo".into());
        }
        if session.is_inside {
            return Err("not possible in this shell".into());
        }
        let config = match &session.config {
            Config::Default => None,
            Config::File(path) | Config::Files(path) => Some(path.clone()),
            Config::Unknown => return Err("it is not known what KUBECONFIG is".into()),
        };
        // The agent compares it with the home directory over there.
        let is_here = subject.origin.is_none();
        if is_here && config.as_ref().is_some_and(|config| !is_trusted(config, settings)) {
            return Err("KUBECONFIG is not in ~/.kube".into());
        }
        // Without it this could ask another cluster than the one that the output is from.
        if session.context.is_none() && config.is_none() {
            return Err("the context is not known".into());
        }
        let program = match session.program.rsplit('/').next() {
            Some("oc") => "oc",
            _ => "kubectl",
        };
        let context = session.context.clone();
        let namespace = match &resource.namespace {
            Namespace::Cluster => None,
            _ => Some(subject.namespace().ok_or("the namespace is not known")?.to_owned()),
        };
        let host = subject.origin.as_ref().map(|origin| {
            format!("{} {}", origin.label(), origin.host.as_deref().unwrap_or_default())
        });
        let cluster = Cluster { host: host.unwrap_or_default(), program, config, context };
        let (kind, name) = (resource.kind.clone(), resource.name.clone());
        let query = Self { cluster, namespace, kind, name, events_of: None };
        query.arguments().map(|_| query).ok_or_else(|| "a name in it is unusual".into())
    }

    /// The arguments for `kubectl`. This is the only place they come from.
    fn arguments(&self) -> Option<Vec<String>> {
        let is_valid = names::is_kind(&self.kind)
            && names::is_name(&self.kind, &self.name)
            && self.namespace.as_deref().is_none_or(names::is_namespace)
            && self.cluster.context.as_deref().is_none_or(names::is_context)
            && self.events_of.as_ref().is_none_or(|kind| {
                !kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if !is_valid || is_secret(&self.kind) {
            return None;
        }
        let mut arguments = vec!["get".to_owned()];
        match &self.events_of {
            None => arguments.extend([self.kind.clone(), self.name.clone()]),
            Some(kind) => arguments.extend([
                "events".into(),
                format!(
                    "--field-selector=involvedObject.name={},involvedObject.kind={kind}",
                    self.name
                ),
            ]),
        }
        arguments.extend(["--output=json".into(), "--request-timeout=5s".into()]);
        // Events of a node and the like are in this one.
        let default = self.events_of.as_ref().map(|_| "default".to_owned());
        let namespace = self.namespace.clone().or(default);
        arguments.extend(namespace.map(|namespace| format!("--namespace={namespace}")));
        let context = self.cluster.context.as_ref();
        arguments.extend(context.map(|context| format!("--context={context}")));
        Some(arguments)
    }

    fn parse(&self, output: &[u8]) -> Result<Found, Failure> {
        let json: Value = serde_json::from_slice(output)
            .map_err(|_| Failure::Error("the answer makes no sense".into()))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        Ok(match self.events_of {
            None => Found::Facts(facts::read(&self.kind, &json, now)),
            Some(_) => Found::Events(facts::read_events(&json, now)),
        })
    }
}

/// Whether a kind could be that of secrets, in any way to write it.
fn is_secret(kind: &str) -> bool {
    let name = kind.split('.').next().unwrap_or_default();
    name.eq_ignore_ascii_case("secret") || name.eq_ignore_ascii_case("secrets")
}

/// Whether all files in a value of `KUBECONFIG` are where only the user puts some.
fn is_trusted(config: &str, settings: &Settings) -> bool {
    if settings.kubeconfig.as_deref() == Some(config) {
        return true;
    }
    let Some(home) = settings.home.as_deref().filter(|home| home.len() > 1) else { return false };
    let directory = format!("{}/.kube/", home.trim_end_matches('/'));
    config.split(':').all(|path| {
        names::is_kubeconfig(path)
            && path.starts_with(&directory)
            && !path.split('/').any(|part| part == "..")
    })
}

impl Live {
    pub fn attach(&mut self, waker: &OverlayWaker) {
        self.waker = Some(waker.clone());
    }

    /// Change how long answers are used.
    pub fn set_cache(&mut self, cache: Duration) {
        self.shared.state.lock().settings.cache = cache;
    }

    #[cfg(test)]
    fn with_settings(settings: Settings) -> Self {
        let live = Self::default();
        live.shared.state.lock().settings = settings;
        live
    }

    /// What is known about a resource whose card is showing since `since`, and ask for what is not.
    ///
    /// `channel` is the connection to the machine it is on, if that is another one. The overlay is
    /// woken up when there is more.
    pub fn look(
        &mut self,
        subject: &Subject,
        channel: Option<Result<Channel, String>>,
        since: Instant,
    ) -> Answer {
        let mut state = self.shared.state.lock();
        let reference =
            format!("{}/{}", subject.namespace().unwrap_or_default(), subject.resource.reference());
        let place = subject.origin.as_ref().map(|origin| origin.label()).unwrap_or_default();
        let context = subject.session.context.clone().unwrap_or_default();
        let told = &mut self.told;
        let mut tell = |reason: String| {
            // Say it once, for as long as the pointer is on that one.
            let key = (format!("{place} {context}"), reason.clone());
            if told.len() > MAX_ANSWERS {
                told.clear();
            }
            match *told.entry(key).or_insert_with(|| reference.clone()) == reference {
                true => Answer::Unavailable(reason),
                false => Answer::Nothing,
            }
        };

        let query = match Query::new(subject, &state.settings) {
            Ok(query) => query,
            Err(reason) => return tell(reason),
        };
        let channel = match channel {
            Some(Err(reason)) if reason.is_empty() => return tell("no access".into()),
            Some(Err(reason)) => return tell(reason),
            Some(Ok(channel)) => Some(channel),
            None => None,
        };

        let found = state.find(&query, since);
        let failure = state.failure(&query.cluster);
        let (facts, query) = match found {
            Some(Found::Facts(facts)) => {
                let api_kind = facts.api_kind.clone();
                (Some(facts), Query { events_of: api_kind, ..query })
            },
            Some(Found::Gone) => return Answer::Gone,
            _ => (None, query),
        };
        let events = match (&facts, &query.events_of) {
            (Some(_), Some(_)) => state.find(&query, since),
            (Some(_), None) => Some(Found::Gone),
            _ => None,
        };
        if let Some(facts) = facts {
            let events = match events {
                Some(Found::Events(events)) => Some(events),
                Some(_) => None,
                None => {
                    if failure.is_none() {
                        self.request(&mut state, query, channel);
                    }
                    None
                },
            };
            return Answer::Found { facts, events };
        }
        if let Some(reason) = failure {
            return tell(reason);
        }
        self.request(&mut state, query, channel);
        Answer::Loading
    }

    /// Forget about what nobody started yet.
    pub fn cancel(&self) {
        self.shared.state.lock().next = None;
    }

    fn request(&self, state: &mut State, query: Query, channel: Option<Channel>) {
        if let Some((running, is_cancelled)) = &state.running {
            if *running == query {
                state.next = None;
                return;
            }
            is_cancelled.store(true, Ordering::Relaxed);
        }
        if state.next.as_ref().is_some_and(|(next, _)| *next == query) {
            return;
        }
        state.next = Some((query, channel));
        if state.has_worker {
            self.shared.work.notify_one();
            return;
        }
        let (shared, waker) = (self.shared.clone(), self.waker.clone());
        let worker = thread::Builder::new().name("claritty kubectl".into());
        match worker.spawn(move || shared.work(waker)) {
            Ok(_) => state.has_worker = true,
            Err(err) => warn!("Unable to start a thread to run kubectl: {err}"),
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock();
        state.closed = true;
        if let Some((_, is_cancelled)) = &state.running {
            is_cancelled.store(true, Ordering::Relaxed);
        }
        self.shared.work.notify_all();
    }
}

impl State {
    /// An answer that is new enough, or came for the card that is showing.
    fn find(&self, query: &Query, since: Instant) -> Option<Found> {
        let (at, found) = self.answers.get(query)?;
        (at.elapsed() < self.settings.cache || *at >= since).then(|| found.clone())
    }

    /// Why a cluster is left alone.
    fn failure(&self, cluster: &Cluster) -> Option<String> {
        let (at, reason) = self.failed.get(cluster)?;
        (at.elapsed() < self.settings.back_off).then(|| reason.clone())
    }

    fn store(&mut self, query: Query, result: Result<Found, Failure>) {
        let found = match result {
            Ok(found) => found,
            Err(Failure::Gone) => Found::Gone,
            Err(Failure::Cancelled) => return,
            Err(Failure::Error(reason)) => {
                debug!("kubectl failed: {reason}");
                if self.failed.len() >= MAX_ANSWERS {
                    self.failed.clear();
                }
                self.failed.insert(query.cluster, (Instant::now(), reason));
                return;
            },
        };
        if self.answers.len() >= MAX_ANSWERS {
            let oldest = self.answers.iter().min_by_key(|(_, (at, _))| *at);
            if let Some(oldest) = oldest.map(|(query, _)| query.clone()) {
                self.answers.remove(&oldest);
            }
        }
        self.answers.insert(query, (Instant::now(), found));
    }
}

impl Shared {
    fn work(&self, waker: Option<OverlayWaker>) {
        while let Some((query, channel, is_cancelled, settings)) = self.next() {
            // Without holding the lock.
            let result = query.arguments().ok_or(Failure::Gone).and_then(|arguments| {
                let output = match channel {
                    Some(channel) => run_there(&query, arguments, &channel),
                    None => run(&query, &arguments, &settings, &is_cancelled),
                };
                query.parse(&output?)
            });
            let mut state = self.state.lock();
            state.running = None;
            state.store(query, result);
            drop(state);
            if let Some(waker) = &waker {
                waker.wake();
            }
        }
    }

    /// Wait for something to do, `None` when the thread should end.
    fn next(&self) -> Option<(Query, Option<Channel>, Arc<AtomicBool>, Settings)> {
        let mut state = self.state.lock();
        let mut waited = false;
        loop {
            if !state.closed
                && let Some((query, channel)) = state.next.take()
            {
                let is_cancelled = Arc::new(AtomicBool::new(false));
                state.running = Some((query.clone(), is_cancelled.clone()));
                return Some((query, channel, is_cancelled, state.settings.clone()));
            }
            if state.closed || waited {
                state.has_worker = false;
                return None;
            }
            waited = self.work.wait_for(&mut state, IDLE_TIMEOUT).timed_out();
        }
    }
}

/// Run `kubectl` on this machine and return what it printed.
fn run(
    query: &Query,
    arguments: &[String],
    settings: &Settings,
    is_cancelled: &AtomicBool,
) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new(query.cluster.program);
    command
        .args(arguments)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match &query.cluster.config {
        Some(config) => command.env("KUBECONFIG", config),
        None => command.env_remove("KUBECONFIG"),
    };
    if let Some(path) = &settings.path {
        command.env("PATH", path);
    }
    // Without a terminal nothing can ask for a password. It also makes a group of everything that is
    // started by it, to end all of that.
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let mut child = command
        .spawn()
        .map_err(|err| Failure::Error(format!("{}: {err}", query.cluster.program)))?;
    let output = child.stdout.take().map(read_all);
    let errors = child.stderr.take().map(read_all);
    let deadline = Instant::now() + settings.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if is_cancelled.load(Ordering::Relaxed) => break Err(Failure::Cancelled),
            Ok(None) if Instant::now() >= deadline => {
                break Err(Failure::Error("kubectl took too long".into()));
            },
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(err) => break Err(Failure::Error(err.to_string())),
        }
    };
    end(&mut child);
    let status = status?;
    // What it started may still hold these open, but not for long.
    let take = |output: Option<mpsc::Receiver<Vec<u8>>>| {
        output
            .and_then(|output| output.recv_timeout(Duration::from_secs(1)).ok())
            .unwrap_or_default()
    };
    let (output, errors) = (take(output), take(errors));
    if !status.success() {
        return Err(failure(&errors));
    }
    if output.len() as u64 > MAX_OUTPUT {
        return Err(Failure::Error("the answer is too long".into()));
    }
    Ok(output)
}

/// End a program and everything it started.
fn end(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        // The process is the leader of its own group, see above.
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Read a pipe to its end in another thread, and keep a bit more than is allowed.
fn read_all(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        let _ = pipe.by_ref().take(MAX_OUTPUT + 1).read_to_end(&mut output);
        let _ = sender.send(output);
        // It would wait forever otherwise.
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    });
    receiver
}

/// What the errors of `kubectl` mean.
fn failure(errors: &[u8]) -> Failure {
    let errors = String::from_utf8_lossy(errors);
    if errors.contains("(NotFound)") {
        return Failure::Gone;
    }
    let line = errors.lines().rev().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or("kubectl failed").trim();
    let line: String = line.chars().filter(|c| !super::super::is_deceptive(*c)).take(200).collect();
    Failure::Error(line)
}

/// Run `kubectl` on the machine at the other end of a channel.
fn run_there(query: &Query, arguments: Vec<String>, channel: &Channel) -> Result<Vec<u8>, Failure> {
    let request = KubeQuery {
        program: query.cluster.program,
        config: query.cluster.config.clone(),
        arguments,
        max: MAX_OUTPUT,
    };
    let (sender, receiver) = mpsc::channel();
    channel.run(false, move |agent| {
        let result = match agent {
            Ok(agent) => agent.kubectl(&request),
            Err(reason) => {
                let _ = sender.send(Err(Failure::Error(reason)));
                return true;
            },
        };
        let is_good = !result.as_ref().is_err_and(AgentError::is_broken);
        let result = result.map_err(|err| match err {
            AgentError::Refused(reason) => match reason.split_once(' ') {
                Some(("failed", errors)) => failure(errors.as_bytes()),
                _ => Failure::Error(explain(&reason).into()),
            },
            err => Failure::Error(err.to_string()),
        });
        let _ = sender.send(result);
        is_good
    });
    let timeout = || Failure::Error("there was no answer".into());
    receiver.recv_timeout(REMOTE_TIMEOUT).unwrap_or_else(|_| Err(timeout()))
}

/// Why the agent did not run `kubectl`.
fn explain(reason: &str) -> &'static str {
    match reason {
        "program" => "kubectl was not found there",
        "config" => "KUBECONFIG is not in ~/.kube there",
        "timeout" => "kubectl took too long",
        "large" => "the answer is too long",
        _ => "kubectl failed there",
    }
}

#[cfg(all(test, unix))]
mod tests;
