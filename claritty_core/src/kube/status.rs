//! Which states are bad, and how many of them there are.

use super::{Cell, Row, known};

/// How much something deserves attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Not what it should be, but that may pass.
    Warning,
    /// Something failed.
    Bad,
}

/// What is the matter with a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Concern {
    pub level: Level,
    /// Like `failing`, to be put behind a number.
    pub word: &'static str,
}

impl Concern {
    /// Like `2 failing`.
    pub fn text(&self, count: usize) -> String {
        let word = if count == 1 { self.word.trim_end_matches('s') } else { self.word };
        format!("{count} {word}")
    }
}

/// States of pods that are failures. Others have `Init:` in front.
const BAD: &[&str] = &[
    "BackOff",
    "ContainerCannotRun",
    "ContainerStatusUnknown",
    "CrashLoopBackOff",
    "CreateContainerConfigError",
    "CreateContainerError",
    "DeadlineExceeded",
    "ErrImageNeverPull",
    "ErrImagePull",
    "Error",
    "Evicted",
    "Failed",
    "ImageInspectError",
    "ImagePullBackOff",
    "InvalidImageName",
    "Lost",
    "NodeLost",
    "OOMKilled",
    "OutOfcpu",
    "OutOfmemory",
    "OutOfpods",
    "PreCreateHookError",
    "RunContainerError",
    "StartError",
    "UnexpectedAdmissionError",
];

/// States on the way to another one.
const WAITING: &[&str] = &[
    "ContainerCreating",
    "NotReady",
    "Pending",
    "PodInitializing",
    "Released",
    "SchedulingDisabled",
    "SchedulingGated",
    "Suspended",
    "Terminating",
    "Unknown",
];

/// What a word in a column for the status means, `None` if it is fine or not known.
pub fn of_status(kind: &str, status: &str) -> Option<Level> {
    if kind == "node" {
        // Like `Ready,SchedulingDisabled`.
        let level = |word| match word {
            "NotReady" => Some(Level::Bad),
            "SchedulingDisabled" | "Unknown" => Some(Level::Warning),
            _ => None,
        };
        return status.split(',').filter_map(level).max();
    }
    if let Some(init) = status.strip_prefix("Init:") {
        let is_progress = ratio(init).is_some();
        return if is_progress { Some(Level::Warning) } else { of_status(kind, init) };
    }
    let has_code = status.starts_with("ExitCode:") || status.starts_with("Signal:");
    if BAD.contains(&status) || has_code {
        return Some(Level::Bad);
    }
    WAITING.contains(&status).then_some(Level::Warning)
}

/// Read `2/3`.
pub fn ratio(text: &str) -> Option<(u64, u64)> {
    let (ready, desired) = text.split_once('/')?;
    Some((ready.parse().ok()?, desired.parse().ok()?))
}

/// The number in `7 (3m ago)`.
fn restarts(text: &str) -> Option<u32> {
    text.split(' ').next()?.parse().ok()
}

/// How bad what a cell says is.
pub fn level(row: &Row, cell: &Cell, max_restarts: u32) -> Option<Level> {
    let kind = row.resource.kind.as_str();
    let text = cell.text.as_str();
    if row.is_event() {
        return (cell.column == "TYPE" && text == "Warning").then_some(Level::Warning);
    }
    let warning = |is_one: bool| is_one.then_some(Level::Warning);
    match cell.column.as_str() {
        "STATUS" => of_status(kind, text),
        "READY" => match ratio(text) {
            // Those that are done, or did not start, say so in their status.
            Some(_) if kind == "pod" && row.cell("STATUS")?.text != "Running" => None,
            Some((ready, desired)) => warning(ready < desired),
            None => {
                let desired: u64 = row.cell("DESIRED")?.text.parse().ok()?;
                warning(text.parse::<u64>().ok()? < desired)
            },
        },
        "RESTARTS" => warning(max_restarts > 0 && restarts(text)? >= max_restarts),
        _ => None,
    }
}

/// What is the matter with the resource of a line. Restarts are in the past.
pub fn concern(row: &Row) -> Option<Concern> {
    let kind = row.resource.kind.as_str();
    let of = |column| row.cell(column).and_then(|cell| level(row, cell, 0).map(|l| (l, cell)));
    if row.is_event() {
        return of("TYPE").map(|(level, _)| Concern { level, word: "warnings" });
    }
    if let Some((level, cell)) = of("STATUS") {
        let word = match (level, cell.text.as_str()) {
            (Level::Bad, _) if kind == "node" => "not ready",
            (Level::Bad, "Lost") => "lost",
            (Level::Bad, _) => "failing",
            (_, "Terminating") => "terminating",
            (_, "Unknown" | "NotReady") => "not ready",
            (_, "Released") => "released",
            (_, "Suspended") => "suspended",
            (_, text) if text.contains("SchedulingDisabled") => "cordoned",
            _ => "pending",
        };
        return Some(Concern { level, word });
    }
    of("READY").map(|(level, _)| Concern { level, word: "not ready" })
}

/// How many resources there are in some output, and what is the matter with them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// The last line about each one.
    resources: Vec<(String, Option<Concern>)>,
    kinds: Vec<String>,
    is_events: bool,
}

impl Summary {
    /// Add a line. Later ones about the same resource replace earlier ones, as with `--watch`.
    pub fn add(&mut self, row: &Row, seen: &mut std::collections::HashMap<String, usize>) {
        let concern = concern(row);
        if row.is_event() {
            self.is_events = true;
            self.resources.push((String::new(), concern));
            return;
        }
        let resource = &row.resource;
        let key = format!("{:?}/{}", resource.namespace, resource.reference());
        if let Some(index) = seen.get(&key) {
            self.resources[*index].1 = concern;
            return;
        }
        seen.insert(key.clone(), self.resources.len());
        self.resources.push((key, concern));
        if !self.kinds.contains(&resource.kind) {
            self.kinds.push(resource.kind.clone());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.resources.is_empty()
    }

    /// Like `14 pods`.
    pub fn total(&self) -> String {
        let count = self.resources.len();
        let plural = match &self.kinds[..] {
            _ if self.is_events => "events",
            [kind] => known(kind).map_or("resources", |kind| kind.plural),
            _ => "resources",
        };
        let singular = match &self.kinds[..] {
            _ if self.is_events => "event",
            [kind] => known(kind).map_or("resource", |kind| kind.name),
            _ => "resource",
        };
        format!("{count} {}", if count == 1 { singular } else { plural })
    }

    /// What is the matter and with how many, the worst first.
    pub fn concerns(&self) -> Vec<(Concern, usize)> {
        let mut counts: Vec<(Concern, usize)> = Vec::new();
        for concern in self.resources.iter().filter_map(|(_, concern)| *concern) {
            match counts.iter_mut().find(|(other, _)| *other == concern) {
                Some((_, count)) => *count += 1,
                None => counts.push((concern, 1)),
            }
        }
        counts.sort_by_key(|(concern, count)| std::cmp::Reverse((concern.level, *count)));
        counts
    }
}
