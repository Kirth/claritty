//! The thread that finds, sorts and filters the tables.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use log::warn;

use claritty_core::table::{self, Date, Filter, SortKey, Table};

use crate::claritty::overlay::table::source::OutputLine;

/// What to show.
#[derive(Debug, Clone)]
pub struct Request {
    pub lines: Arc<Vec<OutputLine>>,
    pub choice: Choice,
    pub sort: Vec<SortKey>,
    pub query: String,
}

/// One of the tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The one a row of the output is in, or else the next one below.
    Row(usize),
    Index(usize),
}

/// What a request led to. Everything in it belongs together, whatever was asked for since.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub lines: Arc<Vec<OutputLine>>,
    pub tables: Arc<Vec<Table>>,
    /// The chosen one, if there are any.
    pub index: usize,
    pub filter: Filter,
    /// The sorted and filtered rows of it.
    pub order: Vec<u32>,
}

/// Lines, and the tables that were found in them.
pub struct Known(pub Arc<Vec<OutputLine>>, pub Arc<Vec<Table>>);

impl Answer {
    /// Carry out a request. Lines that are still the same are not searched for tables again.
    pub fn new(request: Request, earlier: Option<&Known>) -> Self {
        let Request { lines, choice, sort, query } = request;
        let tables = match earlier.filter(|known| Arc::ptr_eq(&known.0, &lines)) {
            Some(known) => known.1.clone(),
            None => Arc::new(table::find(&lines)),
        };
        let last = tables.len().saturating_sub(1);
        let index = match choice {
            Choice::Index(index) => index.min(last),
            Choice::Row(row) => {
                let line = lines.partition_point(|line| line.row <= row).saturating_sub(1);
                tables.iter().position(|table| line < table.lines.end).unwrap_or(last)
            },
        };
        let Some(table) = tables.get(index) else {
            return Self { lines, tables, ..Self::default() };
        };
        let filter = Filter::parse(&query, &table.columns);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let today = Some(Date::from_unix(now.as_secs()));
        let order = table::arrange(&lines, table, &sort, &filter, today);
        Self { lines, tables, index, filter, order }
    }

    pub fn table(&self) -> Option<&Table> {
        self.tables.get(self.index)
    }
}

/// Handle on the thread, which ends when this is dropped.
pub struct Worker {
    requests: Sender<(u64, Request)>,
    answers: Receiver<(u64, Answer)>,
}

impl Worker {
    /// Start the thread. It calls `wake` after every answer.
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Option<Self> {
        let (requests, received) = mpsc::channel::<(u64, Request)>();
        let (sender, answers) = mpsc::channel();
        let run = move || {
            let mut earlier = None;
            while let Ok(mut request) = received.recv() {
                // Only the latest one matters.
                while let Ok(later) = received.try_recv() {
                    request = later;
                }
                let (generation, request) = request;
                let answer = Answer::new(request, earlier.as_ref());
                earlier = Some(Known(answer.lines.clone(), answer.tables.clone()));
                if sender.send((generation, answer)).is_err() {
                    return;
                }
                wake();
            }
        };
        match thread::Builder::new().name("claritty tables".into()).spawn(run) {
            Ok(_) => Some(Self { requests, answers }),
            Err(err) => {
                warn!("Tables are unavailable: {err}");
                None
            },
        }
    }

    pub fn send(&self, generation: u64, request: Request) {
        let _ = self.requests.send((generation, request));
    }

    /// The latest answer.
    pub fn try_recv(&self) -> Option<(u64, Answer)> {
        self.answers.try_iter().last()
    }
}
