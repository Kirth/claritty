//! What is in directories, and which of it was used before.
//!
//! Everything that takes time happens in other threads. They leave the result in [`Listings`] and
//! cause a frame.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, io, thread};

use log::debug;
use parking_lot::Mutex;

use claritty_core::completion::{Entry, is_typeable};
use claritty_store::{HostFilter, Query, Store, Values};

use crate::claritty::overlay::links::is_deceptive;
use crate::claritty::remote::Wake;
use crate::claritty::remote::channel::{Channel, Status};
use crate::claritty::remote::route::Route;

/// Most entries looked at in a directory on this machine.
const MAX_ENTRIES: usize = 5000;

/// How long an answer is good, and how long not to ask again if there was none.
const LIFETIME: Duration = Duration::from_secs(5);
const LIFETIME_FAILED: Duration = Duration::from_secs(10);

/// Most directories to remember, and to look at in the same moment.
const MAX_LISTINGS: usize = 32;
const MAX_RUNNING: usize = 4;

/// Past commands looked at for directories, and accepted paths to remember.
const MAX_COMMANDS: usize = 1000;
const MAX_ACCEPTED: usize = 500;

/// Paths that were accepted in any window: the host, the path and the time.
static ACCEPTED: Mutex<VecDeque<(String, String, u64)>> = Mutex::new(VecDeque::new());

/// A directory on some machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// How to get there, `None` for this machine.
    pub route: Option<Route>,
    pub directory: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// There is more in the directory.
    pub is_partial: bool,
}

#[derive(Debug, Clone)]
pub enum Answer {
    Ready(Arc<Listing>),
    /// It will be there later, once there is a connection.
    Connecting,
    /// Not known yet, or never.
    Nothing,
}

struct Known {
    place: Place,
    listing: Option<Arc<Listing>>,
    since: Instant,
    is_running: bool,
    channel: Option<Channel>,
}

#[derive(Default)]
struct State {
    known: Vec<Known>,
    /// Directories of past commands on a host with the time in milliseconds, latest first.
    recent: HashMap<String, Arc<Vec<(String, u64)>>>,
}

#[derive(Default)]
pub struct Listings {
    state: Arc<Mutex<State>>,
    wake: Option<Wake>,
}

impl Listings {
    pub fn attach(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    /// Something may have changed everything.
    pub fn forget(&self) {
        let mut state = self.state.lock();
        state.known.retain(|known| known.is_running);
        state.recent.clear();
    }

    /// What is in a directory. If that is not known, find out, with the connection from `channel` for
    /// another machine.
    pub fn get(
        &self,
        place: &Place,
        now: Instant,
        channel: impl FnOnce() -> Result<Channel, String>,
    ) -> Answer {
        let mut state = self.state.lock();
        let index = state.known.iter().position(|known| known.place == *place);
        if let Some(index) = index {
            let known = &state.known[index];
            let lifetime = if known.listing.is_some() { LIFETIME } else { LIFETIME_FAILED };
            if known.is_running || now.saturating_duration_since(known.since) < lifetime {
                return known.answer();
            }
        }
        if state.known.iter().filter(|known| known.is_running).count() >= MAX_RUNNING {
            return Answer::Nothing;
        }

        // The old answer is good until there is a new one.
        let listing = index.and_then(|index| state.known.remove(index).listing);
        let channel = place.route.is_some().then(channel);
        let (channel, is_running) = match channel {
            None => (None, true),
            Some(Ok(channel)) => (Some(channel), true),
            Some(Err(reason)) => {
                debug!("Not listing directories there: {reason}");
                (None, false)
            },
        };
        let known = Known { place: place.clone(), listing, since: now, is_running, channel };
        let (answer, channel) = (known.answer(), known.channel.clone());
        if state.known.len() >= MAX_LISTINGS
            && let Some(oldest) = state.known.iter().position(|known| !known.is_running)
        {
            state.known.remove(oldest);
        }
        state.known.push(known);
        drop(state);

        if is_running {
            self.start(place.clone(), channel);
        }
        answer
    }

    fn start(&self, place: Place, channel: Option<Channel>) {
        let (state, wake) = (self.state.clone(), self.wake.clone());
        let finish = {
            let place = place.clone();
            move |listing: Option<Listing>| {
                let mut state = state.lock();
                if let Some(known) = state.known.iter_mut().find(|known| known.place == place) {
                    known.is_running = false;
                    known.since = Instant::now();
                    known.listing = listing.map(Arc::new);
                }
                drop(state);
                if let Some(wake) = &wake {
                    wake();
                }
            }
        };

        let Some(channel) = channel else {
            let directory = PathBuf::from(place.directory);
            let failed = finish.clone();
            let spawned = thread::Builder::new()
                .name("claritty listing".into())
                .spawn(move || finish(read_directory(&directory).ok()));
            if spawned.is_err() {
                failed(None);
            }
            return;
        };
        channel.run(false, move |agent| {
            let result = match agent {
                Ok(agent) => agent.entries(place.directory.as_bytes()),
                Err(reason) => {
                    debug!("No list of a directory: {reason}");
                    finish(None);
                    return true;
                },
            };
            let is_good = !result.as_ref().is_err_and(|err| err.is_broken());
            finish(result.ok().map(|(mut entries, is_partial)| {
                entries.retain(is_shown);
                Listing { entries, is_partial }
            }));
            is_good
        });
    }

    /// Find out about the past on a host, unless that is known.
    pub fn load_recent(&self, host: &str, database: Option<&Path>) {
        let mut state = self.state.lock();
        if state.recent.contains_key(host) {
            return;
        }
        state.recent.insert(host.into(), Arc::default());
        drop(state);

        let Some(database) = database.map(Path::to_owned) else { return };
        let (state, wake, host) = (self.state.clone(), self.wake.clone(), host.to_owned());
        let _ = thread::Builder::new().name("claritty recent paths".into()).spawn(move || {
            let query = Query {
                host: Values::only(HostFilter::Same(host.clone())),
                limit: Some(MAX_COMMANDS),
                ..Query::default()
            };
            let rows = Store::open_read_only(&database).and_then(|store| store.query(&query));
            let Ok(rows) = rows.inspect_err(|err| debug!("No recent paths: {err}")) else { return };
            let recent = rows.into_iter().filter_map(|row| {
                Some((row.cwd?.into_os_string().into_string().ok()?, millis(row.started_at)))
            });
            state.lock().recent.insert(host, Arc::new(recent.collect()));
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    /// Another number whenever more is known about the past on a host.
    pub fn recent_revision(&self, host: &str) -> usize {
        self.state.lock().recent.get(host).map_or(0, |recent| Arc::as_ptr(recent) as usize)
    }

    /// When the entries of a directory were used, if they were.
    pub fn recent(&self, host: &str, directory: &str) -> HashMap<String, u64> {
        let recent = self.state.lock().recent.get(host).cloned().unwrap_or_default();
        let accepted = ACCEPTED.lock();
        let accepted =
            accepted.iter().filter(|(on, ..)| on == host).map(|(_, path, time)| (path, time));
        used(recent.iter().map(|(path, time)| (path, time)).chain(accepted), directory)
    }
}

impl Known {
    fn answer(&self) -> Answer {
        if let Some(listing) = &self.listing {
            return Answer::Ready(listing.clone());
        }
        match &self.channel {
            Some(channel) if self.is_running && channel.status() == Status::Connecting => {
                Answer::Connecting
            },
            _ => Answer::Nothing,
        }
    }
}

/// Remember that a path was chosen.
pub fn accept(host: &str, path: String) {
    let mut accepted = ACCEPTED.lock();
    accepted.retain(|(on, other, _)| on != host || *other != path);
    if accepted.len() >= MAX_ACCEPTED {
        accepted.pop_front();
    }
    accepted.push_back((host.into(), path, millis(SystemTime::now())));
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

/// The last time something in a directory was used, or something below it.
fn used<'a>(
    paths: impl Iterator<Item = (&'a String, &'a u64)>,
    directory: &str,
) -> HashMap<String, u64> {
    let mut used = HashMap::new();
    for (path, time) in paths {
        let Ok(rest) = Path::new(path).strip_prefix(directory) else { continue };
        let Some(name) = rest.components().next() else { continue };
        let name = name.as_os_str().to_string_lossy().into_owned();
        let latest = used.entry(name).or_insert(*time);
        *latest = (*latest).max(*time);
    }
    used
}

/// Whether a name can be typed, and shows as what it is.
fn is_shown(entry: &Entry) -> bool {
    is_typeable(&entry.name) && !entry.name.chars().any(is_deceptive)
}

fn read_directory(directory: &Path) -> io::Result<Listing> {
    let mut entries = Vec::new();
    let mut is_partial = false;
    for (index, entry) in fs::read_dir(directory)?.enumerate() {
        if index >= MAX_ENTRIES {
            is_partial = true;
            break;
        }
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        // What a link leads to, or the link if that is nowhere.
        let metadata = fs::metadata(entry.path()).or_else(|_| entry.metadata()).ok();
        let modified = metadata.as_ref().and_then(|metadata| metadata.modified().ok());
        let entry = Entry {
            name,
            is_directory: metadata.as_ref().is_some_and(|metadata| metadata.is_dir()),
            is_link: entry.file_type().is_ok_and(|kind| kind.is_symlink()),
            size: metadata.filter(|metadata| metadata.is_file()).map(|metadata| metadata.len()),
            modified: modified.map(|time| millis(time) / 1000),
        };
        if is_shown(&entry) {
            entries.push(entry);
        }
    }
    Ok(Listing { entries, is_partial })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_here() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a b"), "123").unwrap();
        fs::write(dir.path().join("new\nline"), "").unwrap();
        fs::write(dir.path().join("a\u{202e}b"), "").unwrap();
        fs::create_dir(dir.path().join(".sub")).unwrap();
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            use std::os::unix::fs::symlink;

            symlink(".sub", dir.path().join("link")).unwrap();
            symlink("nowhere", dir.path().join("broken")).unwrap();
            // Not all file systems take this.
            let _ = fs::write(dir.path().join(OsStr::from_bytes(b"\xff")), "");
        }

        let mut listing = read_directory(dir.path()).unwrap();
        listing.entries.sort_by(|a, b| a.name.cmp(&b.name));
        let entries: Vec<_> =
            listing.entries.iter().map(|e| (&*e.name, e.is_directory, e.size)).collect();
        #[cfg(unix)]
        assert_eq!(
            entries,
            [
                (".sub", true, None),
                ("a b", false, Some(3)),
                ("broken", false, None),
                ("link", true, None)
            ]
        );
        let links = listing.entries.iter().filter(|entry| entry.is_link).map(|entry| &*entry.name);
        #[cfg(unix)]
        assert_eq!(links.collect::<Vec<_>>(), ["broken", "link"]);
        assert!(!listing.is_partial);
        assert!(listing.entries.iter().all(|entry| entry.modified.is_some()));
        assert!(read_directory(&dir.path().join("a b")).is_err());
    }

    #[test]
    fn large_directories_are_cut() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..MAX_ENTRIES + 1 {
            fs::write(dir.path().join(i.to_string()), "").unwrap();
        }
        let listing = read_directory(dir.path()).unwrap();
        assert_eq!((listing.entries.len(), listing.is_partial), (MAX_ENTRIES, true));
    }

    #[test]
    fn uses_below_count() {
        let paths = [("/srv/a/b", 3), ("/srv/a", 5), ("/srv", 9), ("/srv/c", 1), ("/other/c", 7)];
        let paths: Vec<_> = paths.map(|(path, time)| (path.to_owned(), time)).into();
        let paths = || paths.iter().map(|(path, time)| (path, time));
        let expected = |used: &[(&str, u64)]| -> HashMap<String, u64> {
            used.iter().map(|(name, time)| (name.to_string(), *time)).collect()
        };
        assert_eq!(used(paths(), "/srv"), expected(&[("a", 5), ("c", 1)]));
        assert_eq!(used(paths(), "/srv/"), expected(&[("a", 5), ("c", 1)]));
        assert_eq!(used(paths(), "/srv/a/"), expected(&[("b", 3)]));
        assert_eq!(used(paths(), "/"), expected(&[("srv", 9), ("other", 7)]));
    }
}
