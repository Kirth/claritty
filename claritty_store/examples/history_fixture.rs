//! Fill a history database with generated commands and time the queries of the history palette.
//!
//! ```text
//! history_fixture DB [ROWS] [DIR]    add ROWS (default 200000) commands, a tenth of them in DIR
//! history_fixture --time DB [DIR]    time queries on an existing database
//! ```
//!
//! The commands are made up and the same on every run, apart from their start times, which end
//! now.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use claritty_core::{BlockId, CapturedOutput, CommandRecord};
use claritty_store::{
    CwdFilter, ExitFilter, GitContext, NewCommand, Query, Result, Store, local_hostname,
};

const COMMANDS: &[&str] = &[
    "cargo test -p alacritty_terminal",
    "cargo build --release",
    "cargo clippy --workspace --all-targets",
    "git status",
    "git log --oneline -n 20",
    "git rebase -i origin/master",
    "ls -la",
    "rg --files-with-matches TODO src",
    "kubectl get pods -n monitoring",
    "ssh build-02 systemctl status nginx",
    "vim src/main.rs",
    "make deploy ENV=staging",
    "docker compose up -d",
    "nix build .#default",
    "python3 -m http.server 8000",
];

const BRANCHES: &[&str] = &["master", "scroll-region-fix", "overlay", "release/0.18"];

/// Small deterministic generator (xorshift), good enough to shuffle fixtures.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }
}

fn command(random: &mut Random, index: u64, rows: u64, dir: &Path, host: &str) -> NewCommand {
    let base = random.pick(COMMANDS);
    // Most command lines of a real history occur only a few times.
    let command = match random.below(3) {
        0 => base.to_owned(),
        _ => format!("{base} --job {}", random.below(rows)),
    };
    let cwd = match random.below(10) {
        0 => dir.to_owned(),
        _ => PathBuf::from(format!("/home/demo/project-{}/src", random.below(60))),
    };
    let lines = match random.below(1000) {
        0 => 6000,
        1..50 => 200,
        _ => random.below(20),
    };
    let text: String = (0..lines).map(|line| format!("{line:05} {base}: some output\n")).collect();
    let exit_code = match random.below(8) {
        0 => Some(1 + random.below(120) as i32),
        _ => Some(0),
    };
    let git = (random.below(4) != 0).then(|| GitContext {
        branch: Some(random.pick(BRANCHES).to_owned()),
        commit: Some(format!("{:08x}{:032x}", random.below(1 << 32), index)),
    });

    // One command every 90 seconds, the last one just now.
    let age = Duration::from_secs((rows - index) * 90);
    let record = CommandRecord {
        block: BlockId(index),
        command,
        cwd: Some(cwd),
        host: Some(if random.below(10) == 0 { "build-02".into() } else { host.into() }),
        exit_code,
        started_at: SystemTime::now() - age,
        duration: Duration::from_millis(random.below(90_000)),
        output: CapturedOutput { text, truncated_bytes: 0, total_lines: lines },
    };
    NewCommand { record, session_id: "fixture".into(), git }
}

fn fill(path: &Path, rows: u64, dir: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let host = local_hostname().unwrap_or_else(|| "localhost".into());
    let mut index = 0;
    while index < rows {
        let end = (index + 1000).min(rows);
        let batch: Vec<_> =
            (index..end).map(|index| command(&mut random, index, rows, dir, &host)).collect();
        store.insert_batch(&batch)?;
        index = end;
    }
    Ok(())
}

fn time_queries(path: &Path, dir: &Path) -> Result<()> {
    let page = || Query { limit: Some(100), ..Query::default() };
    let text = |text: &str| Query { text: Some(text.into()), ..page() };
    let here = || Some(CwdFilter::Prefix(dir.to_owned()));
    let host = local_hostname();
    let week = SystemTime::now() - Duration::from_secs(7 * 86_400);

    let queries = [
        ("everything", page()),
        ("page 1000", Query { offset: 100_000, ..page() }),
        ("dir", Query { cwd: here(), ..page() }),
        ("dir without commands", Query { cwd: Some(CwdFilter::Prefix("/none".into())), ..page() }),
        (
            "all directories (prefix /)",
            Query { cwd: Some(CwdFilter::Prefix("/".into())), ..page() },
        ),
        ("dir, failed", Query { cwd: here(), exit: ExitFilter::Failed, ..page() }),
        ("dir, last week", Query { cwd: here(), since: Some(week), ..page() }),
        ("failed", Query { exit: ExitFilter::Failed, ..page() }),
        ("succeeded", Query { exit: ExitFilter::Succeeded, ..page() }),
        ("host", Query { host, ..page() }),
        ("branch", Query { branch: Some("overlay".into()), ..page() }),
        ("branch without commands", Query { branch: Some("none".into()), ..page() }),
        ("text: cargo test", text("cargo test")),
        ("text: job 12345", text("job 12345")),
        ("text: no match", text("zzzzzz")),
        ("text: ca (LIKE)", text("ca")),
        ("text: zq (LIKE, no match)", text("zq")),
        ("dir, text: cargo", Query { cwd: here(), ..text("cargo") }),
        (
            "dir, failed, text: cargo",
            Query { cwd: here(), exit: ExitFilter::Failed, ..text("cargo") },
        ),
    ];

    let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.;
    let start = Instant::now();
    let store = Store::open_read_only(path)?;
    println!("{:<32} {:>8.1} ms", "open", ms(start));
    let start = Instant::now();
    let count = store.count()?;
    println!("{:<32} {:>8.1} ms  {count} rows", "count", ms(start));

    for (name, query) in &queries {
        let start = Instant::now();
        let first = store.query(query)?;
        let cold = ms(start);
        let mut best = f64::INFINITY;
        for _ in 0..5 {
            let start = Instant::now();
            store.query(query)?;
            best = best.min(ms(start));
        }
        println!("{name:<32} {cold:>8.1} ms  best {best:>8.1} ms  {} results", first.len());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let default_dir = "/home/demo/alacritty";
    let result = match args[..] {
        ["--time", db] => time_queries(db.as_ref(), default_dir.as_ref()),
        ["--time", db, dir] => time_queries(db.as_ref(), dir.as_ref()),
        [db] => fill(db.as_ref(), 200_000, default_dir.as_ref()),
        [db, rows] => fill(db.as_ref(), rows.parse().expect("ROWS"), default_dir.as_ref()),
        [db, rows, dir] => fill(db.as_ref(), rows.parse().expect("ROWS"), dir.as_ref()),
        _ => {
            eprintln!("usage: history_fixture DB [ROWS] [DIR] | --time DB [DIR]");
            std::process::exit(2);
        },
    };
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
