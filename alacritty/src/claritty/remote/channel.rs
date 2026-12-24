//! A connection to another machine that opens when something needs it, and a thread to use it from.
//!
//! The thread does one thing after the other. It ends together with the connection when there was nothing
//! to do for a while, and both come back when there is.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info};
use parking_lot::{Condvar, Mutex, MutexGuard};

use claritty_store::same_host;

use super::Wake;
use super::agent::{Agent, Error, Hello};
use super::look::{Found, Query};
use super::transport::{Stopper, Transport};

/// How long an answer about a path is used. Commands that finish end it as well.
const LIFETIME: Duration = Duration::from_secs(20);

/// Most answers kept.
const MAX_ANSWERS: usize = 256;

/// Time before the second attempt to connect.
#[cfg(not(test))]
const RETRY: Duration = Duration::from_secs(2);
#[cfg(test)]
const RETRY: Duration = Duration::from_millis(20);

/// An agent whose connection broke may still be about to finish what it did. Only after this time
/// nothing of it is in use anymore.
const LEFTOVER_AGE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not connected, as nothing needed it yet or for a while.
    Idle,
    Connecting,
    Ready(Hello),
    /// Why there is no connection. Only something the user asks for tries again.
    Failed(String),
}

/// Something to do with an agent, or with the reason that there is none. Returns whether the connection
/// is still good.
type Job = Box<dyn FnOnce(Result<&mut Agent, String>) -> bool + Send>;

/// Shared by everything that uses the connection.
#[derive(Clone)]
pub struct Channel(Arc<Shared>);

struct Shared {
    transport: Mutex<Box<dyn Transport>>,
    /// Name the machine must have.
    host: Option<String>,
    idle: Duration,
    wake: Wake,
    state: Mutex<State>,
    work: Condvar,
}

#[derive(Default)]
struct State {
    status: Option<Status>,
    /// Jobs, and whether they are worth another attempt to connect after one failed.
    jobs: VecDeque<(bool, Job)>,
    stopper: Option<Stopper>,
    is_running: bool,
    is_closed: bool,

    answers: HashMap<Query, (Instant, Option<Found>)>,
    /// Changes when paths may lead to something else.
    epoch: u64,
    next_query: Option<Query>,
    running_query: Option<Query>,

    /// Files that may be left over there, as the token, the path and since when.
    leftovers: Vec<(String, Vec<u8>, Instant)>,
}

impl State {
    fn status(&self) -> Status {
        self.status.clone().unwrap_or(Status::Idle)
    }
}

impl PartialEq for Channel {
    fn eq(&self, other: &Self) -> bool {
        self.is(other)
    }
}

impl Debug for Channel {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Channel").field(&self.status()).finish()
    }
}

impl Channel {
    pub fn new(
        transport: Box<dyn Transport>,
        host: Option<String>,
        idle: Duration,
        wake: Wake,
    ) -> Self {
        let (transport, state) = (Mutex::new(transport), Mutex::default());
        Self(Arc::new(Shared { transport, host, idle, wake, state, work: Condvar::new() }))
    }

    pub fn status(&self) -> Status {
        self.0.state.lock().status()
    }

    /// Whether two handles are for the same connection.
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Do something in the thread of the connection. `insist` tries to connect even if that failed.
    pub fn run(
        &self,
        insist: bool,
        job: impl FnOnce(Result<&mut Agent, String>) -> bool + Send + 'static,
    ) {
        let state = self.0.state.lock();
        if state.is_closed {
            drop(state);
            job(Err("the connection was closed".into()));
            return;
        }
        self.push(state, insist, Box::new(job));
    }

    fn push(&self, mut state: MutexGuard<'_, State>, insist: bool, job: Job) {
        state.jobs.push_back((insist, job));
        if state.is_running {
            self.0.work.notify_all();
            return;
        }
        let shared = self.0.clone();
        let thread = thread::Builder::new().name("claritty remote".into());
        match thread.spawn(move || shared.work()) {
            Ok(_) => state.is_running = true,
            Err(err) => {
                let jobs = std::mem::take(&mut state.jobs);
                drop(state);
                for (_, job) in jobs {
                    job(Err(err.to_string()));
                }
            },
        }
    }

    /// What is known about paths, `None` if nothing yet. The answer causes a frame when it arrives.
    ///
    /// Only the latest question matters. It only makes a connection if `connect` is set.
    pub fn look(&self, query: &Query, connect: bool) -> Option<Option<Found>> {
        let mut state = self.0.state.lock();
        if let Some((time, answer)) = state.answers.get(query)
            && time.elapsed() < LIFETIME
        {
            return Some(answer.clone());
        }
        let is_possible = match state.status() {
            Status::Ready(_) => true,
            Status::Failed(_) => false,
            Status::Idle | Status::Connecting => connect,
        };
        let is_known = [&state.next_query, &state.running_query].contains(&&Some(query.clone()));
        if !is_possible || is_known || state.is_closed {
            return None;
        }
        let is_queued = state.next_query.replace(query.clone()).is_some();
        if !is_queued {
            let shared = self.0.clone();
            self.push(state, false, Box::new(move |agent| shared.answer(agent)));
        }
        None
    }

    /// Forget what is known about paths if something happened since.
    pub fn refresh(&self, epoch: u64) {
        let mut state = self.0.state.lock();
        if state.epoch != epoch {
            state.epoch = epoch;
            state.answers.clear();
        }
    }

    /// Delete a file over there that a connection that broke may have left, once it is possible.
    pub fn clean_up(&self, token: String, path: Vec<u8>) {
        self.0.state.lock().leftovers.push((token, path, Instant::now()));
    }

    /// End the connection, whatever it is doing.
    pub fn close(&self) {
        let mut state = self.0.state.lock();
        state.is_closed = true;
        let stopper = state.stopper.take();
        self.0.work.notify_all();
        drop(state);
        if let Some(stopper) = stopper {
            stopper.stop();
        }
    }

    /// Wait until everything is done.
    #[cfg(test)]
    pub fn wait(&self) {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.run(false, move |_| sender.send(()).is_ok());
        receiver.recv_timeout(Duration::from_secs(60)).unwrap();
    }

    /// End the connection as if it broke.
    #[cfg(test)]
    pub fn cut(&self) {
        if let Some(stopper) = self.0.state.lock().stopper.take() {
            stopper.stop();
        }
    }
}

impl Shared {
    fn set_status(&self, status: Status) {
        debug!("Remote files: {status:?}");
        self.state.lock().status = Some(status);
        (self.wake)();
    }

    fn work(&self) {
        let mut agent: Option<Agent> = None;
        let mut since = Instant::now();
        loop {
            let (insist, job) = {
                let mut state = self.state.lock();
                loop {
                    if state.is_closed {
                        // Nobody waits forever.
                        let jobs = std::mem::take(&mut state.jobs);
                        state.is_running = false;
                        drop(state);
                        for (_, job) in jobs {
                            job(Err("the connection was closed".into()));
                        }
                        return;
                    }
                    if let Some(job) = state.jobs.pop_front() {
                        break job;
                    }
                    if let Some(connected) = &mut agent {
                        if !self.clean(connected, &mut state) {
                            agent = None;
                            state.status = Some(Status::Idle);
                        }
                        if !state.jobs.is_empty() || state.is_closed {
                            continue;
                        }
                    }
                    let mut rest = self.idle.saturating_sub(since.elapsed());
                    if rest.is_zero() || agent.is_none() {
                        if agent.is_some() {
                            state.status = Some(Status::Idle);
                        }
                        state.stopper = None;
                        state.is_running = false;
                        return;
                    }
                    if !state.leftovers.is_empty() {
                        rest = rest.min(Duration::from_secs(1));
                    }
                    self.work.wait_for(&mut state, rest);
                }
            };

            if agent.is_none() {
                let failure = match self.state.lock().status() {
                    Status::Failed(reason) if !insist => Some(reason),
                    _ => None,
                };
                let connected = failure.map_or_else(|| self.connect(), Err);
                match connected {
                    Ok(connected) => agent = Some(connected),
                    Err(reason) => {
                        job(Err(reason));
                        continue;
                    },
                }
            }
            let Some(connected) = &mut agent else { continue };
            if !job(Ok(connected)) {
                info!("Lost the connection for remote files");
                agent = None;
                self.state.lock().stopper = None;
                self.set_status(Status::Idle);
            }
            since = Instant::now();
        }
    }

    /// Connect, with a second attempt if that may help.
    fn connect(&self) -> Result<Agent, String> {
        self.set_status(Status::Connecting);
        let mut result = self.try_connect();
        if result.as_ref().is_err_and(|(_, is_final)| !is_final) {
            thread::sleep(RETRY);
            result = self.try_connect();
        }
        match result {
            Ok(agent) => {
                self.set_status(Status::Ready(agent.hello.clone()));
                Ok(agent)
            },
            Err((reason, _)) => {
                info!("No access to remote files: {reason}");
                self.set_status(Status::Failed(reason.clone()));
                Err(reason)
            },
        }
    }

    /// Returns the reason of a failure, and whether it is one that stays.
    fn try_connect(&self) -> Result<Agent, (String, bool)> {
        let mut started = |stopper: Stopper| {
            let mut state = self.state.lock();
            if state.is_closed {
                stopper.stop();
            } else {
                state.stopper = Some(stopper);
            }
        };
        let agent = Agent::connect(&**self.transport.lock(), &mut started);
        let agent = agent.map_err(|reason| {
            // Trying again and again gets one locked out.
            let is_final = is_final(&reason) || self.state.lock().is_closed;
            (reason, is_final)
        })?;
        match &self.host {
            Some(host) if !same_host(host, &agent.hello.host) => {
                let name: String = agent.hello.host.chars().take(80).collect();
                Err((format!("this leads to {name}, which is another host"), true))
            },
            _ => Ok(agent),
        }
    }

    /// Delete what was left behind. Returns whether the connection is still good.
    fn clean(&self, agent: &mut Agent, state: &mut MutexGuard<'_, State>) -> bool {
        let is_due = |since: &Instant| since.elapsed() >= LEFTOVER_AGE;
        while let Some(index) = state.leftovers.iter().position(|(_, _, since)| is_due(since)) {
            let (token, path, since) = state.leftovers.remove(index);
            let result = MutexGuard::unlocked(state, || agent.discard(&token, &path));
            if result.is_err_and(|err| err.is_broken()) {
                state.leftovers.push((token, path, since));
                return false;
            }
        }
        true
    }

    /// Do the lookup that is wanted by now.
    fn answer(&self, agent: Result<&mut Agent, String>) -> bool {
        let (query, epoch) = {
            let mut state = self.state.lock();
            let Some(query) = state.next_query.take() else { return true };
            state.running_query = Some(query.clone());
            (query, state.epoch)
        };
        let result = agent.map(|agent| query.run(agent));
        let mut state = self.state.lock();
        state.running_query = None;
        let (answer, is_good) = match result {
            Ok(Ok(found)) => (Some(found), true),
            Ok(Err(err)) => (matches!(err, Error::Refused(_)).then_some(None), !err.is_broken()),
            Err(_) => (None, true),
        };
        if let Some(answer) = answer.filter(|_| state.epoch == epoch) {
            if state.answers.len() >= MAX_ANSWERS {
                let oldest = state.answers.iter().min_by_key(|(_, (time, _))| *time);
                let oldest = oldest.map(|(query, _)| query.clone());
                oldest.map(|query| state.answers.remove(&query));
            }
            state.answers.insert(query, (Instant::now(), answer));
        }
        drop(state);
        (self.wake)();
        is_good
    }
}

/// Whether another attempt would only fail in the same way.
pub fn is_final(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    ["permission denied", "verification failed", "authentication", "another host", "is missing"]
        .iter()
        .any(|text| reason.contains(text))
}
