//! Fill a history database with generated commands and time searches on it.
//!
//! ```text
//! history_fixture DB [ROWS] [DIR]       add ROWS (default 200000) commands, a tenth of them in DIR
//! history_fixture --old DB [ROWS] [DIR] the same, with the first version of the schema
//! history_fixture --add DB              add commands described by lines of tab separated fields on
//!                                       stdin: age in seconds, host, directory, branch, exit
//!                                       status, duration in ms, command, output
//! history_fixture --time DB [DIR]       time searches on an existing database
//! history_fixture --index DB            add old output to the index, and time that
//! history_fixture --drop-index DB       turn the index over the output off, and time that
//! history_fixture --write DB ROWS       time the recorder with single commands
//! ```
//!
//! The commands are made up and the same on every run, apart from their start times, which end
//! now.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use claritty_core::{BlockId, CapturedOutput, CommandRecord};
use claritty_store::{
    Context, GitContext, NewCommand, OutputIndex, Query, Recorder, Result, Store, StoreConfig,
    local_hostname, parse,
};

const COMMANDS: &[&str] = &[
    "cargo test -p alacritty_terminal",
    "cargo build --release",
    "cargo clippy --workspace --all-targets",
    "git status",
    "git log --oneline -n 20",
    "git rebase -i origin/master",
    "git push origin HEAD",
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

const BRANCHES: &[&str] =
    &["master", "scroll-region-fix", "overlay", "release/0.18", "feat/search", "feat/links"];

const HOSTS: &[&str] = &["build-02", "controller-01", "controller-02", "worker-01.lan"];

/// Parts of the lines commands print.
const WORDS: &[&str] = &[
    "Compiling",
    "Finished",
    "Checking",
    "warning:",
    "unused",
    "variable",
    "running",
    "test",
    "ok",
    "drwxr-xr-x",
    "-rw-r--r--",
    "root",
    "demo",
    "modified:",
    "src/main.rs",
    "src/lib.rs",
    "Cargo.toml",
    "target/release",
    "INFO",
    "DEBUG",
    "request",
    "response",
    "GET",
    "/api/v1/items",
    "HTTP/1.1",
    "connection",
    "from",
    "127.0.0.1",
    "Running",
    "monitoring",
    "prometheus",
    "0/1",
    "origin/master",
    "commit",
    "Author:",
    "Merge",
    "branch",
    "layer",
    "sha256:",
    "downloading",
];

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

fn output(random: &mut Random, failed: bool) -> (String, u64) {
    let lines = match random.below(1000) {
        0 => 4000,
        1..50 => 200,
        _ => random.below(20),
    };
    let mut text = String::new();
    for _ in 0..lines {
        for _ in 0..3 + random.below(6) {
            text.push_str(random.pick(WORDS));
            text.push(' ');
        }
        // Numbers and hashes are different in every line.
        text.push_str(&format!("{:x} {}\n", random.below(1 << 28), random.below(100_000)));
    }
    if failed {
        text.push_str(match random.below(4) {
            0 => "thread 'main' panicked at src/main.rs:42:5:\n",
            1 => "error: no such file or directory\n",
            _ => "error: process exited with code 42\n",
        });
    }
    let lines = text.lines().count() as u64;
    (text, lines)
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
        1 => PathBuf::from(format!("/srv/foo{}/data", random.below(5))),
        _ => PathBuf::from(format!("/home/demo/project-{}/src", random.below(400))),
    };
    let exit_code = match random.below(8) {
        0 => 1 + random.below(120) as i32,
        _ => 0,
    };
    let (text, total_lines) = output(random, exit_code != 0);
    let git = (random.below(4) != 0).then(|| GitContext {
        branch: Some(random.pick(BRANCHES).to_owned()),
        commit: Some(format!("{:08x}{:032x}", random.below(1 << 32), index)),
    });

    // One command every 90 seconds, the last one just now.
    let age = Duration::from_secs((rows - index) * 90);
    let host = if random.below(10) == 0 { random.pick(HOSTS) } else { host };
    let record = CommandRecord {
        block: BlockId(index),
        command,
        cwd: Some(cwd),
        host: Some(host.into()),
        scopes: Default::default(),
        is_scope_uncertain: false,
        exit_code: Some(exit_code),
        started_at: SystemTime::now() - age,
        duration: Duration::from_millis(random.below(60) * random.below(1200)),
        output: CapturedOutput { text, truncated_bytes: 0, total_lines },
        flags: Default::default(),
    };
    NewCommand { record, session_id: "fixture".into(), git }
}

fn generate(rows: u64, dir: &Path) -> impl Iterator<Item = NewCommand> {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let host = local_hostname().unwrap_or_else(|| "localhost".into());
    (0..rows).map(move |index| command(&mut random, index, rows, dir, &host))
}

fn fill(path: &Path, rows: u64, dir: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    let mut commands = generate(rows, dir);
    loop {
        let batch: Vec<_> = commands.by_ref().take(1000).collect();
        if batch.is_empty() {
            return Ok(());
        }
        store.insert_batch(&batch)?;
    }
}

/// Undo all but the first version of the schema, before anything uses it.
fn fill_old(path: &Path, rows: u64, dir: &Path) -> Result<()> {
    drop(Store::open(path)?);
    let conn = rusqlite::Connection::open(path)?;
    conn.execute_batch(
        "DROP TRIGGER output_fts_insert; DROP TRIGGER output_fts_delete; DROP TABLE output_fts; \
         DROP TABLE output_index; DROP TRIGGER scope_chains_delete; DROP INDEX commands_scope_chain; \
         ALTER TABLE commands DROP COLUMN scope_chain; DROP INDEX scope_chains_hash; \
         DROP TABLE scope_chains; DROP INDEX commands_flags; \
         ALTER TABLE commands DROP COLUMN flags;",
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO commands (session_id, block_id, command, cwd, host, git_branch, git_commit, \
         exit_code, started_at, duration_ms, output, total_lines) VALUES ('fixture', ?1, ?2, ?3, \
         ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    conn.execute_batch("BEGIN")?;
    for NewCommand { record, git, .. } in generate(rows, dir) {
        let started = record.started_at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        insert.execute(rusqlite::params![
            record.block.0 as i64,
            record.command,
            record.cwd.map(|cwd| cwd.to_string_lossy().into_owned()),
            record.host,
            git.as_ref().and_then(|git| git.branch.as_deref()),
            git.as_ref().and_then(|git| git.commit.as_deref()),
            record.exit_code,
            started.as_millis() as i64,
            record.duration.as_millis() as i64,
            record.output.text,
            record.output.total_lines as i64,
        ])?;
    }
    conn.execute_batch("COMMIT")?;
    conn.pragma_update(None, "user_version", 1)?;
    Ok(())
}

/// Add the commands described on stdin, see the module documentation.
fn add(path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    for (index, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line?;
        let fields: Vec<&str> = line.split('\t').collect();
        let [age, host, cwd, branch, exit_code, duration, command, output] = fields[..] else {
            panic!("8 fields expected in line {}: {line}", index + 1);
        };
        let text = output.replace("\\n", "\n");
        let record = CommandRecord {
            block: BlockId(index as u64),
            command: command.into(),
            cwd: Some(cwd.into()),
            host: Some(host.into()),
            scopes: Default::default(),
            is_scope_uncertain: false,
            exit_code: exit_code.parse().ok(),
            started_at: SystemTime::now() - Duration::from_secs(age.parse().expect("age")),
            duration: Duration::from_millis(duration.parse().expect("duration")),
            output: CapturedOutput {
                total_lines: text.lines().count() as u64,
                text,
                truncated_bytes: 0,
            },
            flags: Default::default(),
        };
        let branch = (!branch.is_empty()).then(|| branch.to_owned());
        let git = Some(GitContext { branch, commit: None });
        store.insert(&NewCommand { record, session_id: "added".into(), git })?;
    }
    Ok(())
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.
}

fn megabytes(path: &Path) -> f64 {
    std::fs::metadata(path).map_or(0., |metadata| metadata.len() as f64 / 1e6)
}

fn time_queries(path: &Path, dir: &Path) -> Result<()> {
    let context = Context {
        cwd: Some(dir.to_owned()),
        home: Some("/home/demo".into()),
        host: local_hostname(),
        branch: Some("overlay".into()),
        ..Context::default()
    };
    let searches = [
        "",
        "dir:.",
        "dir:/none",
        "dir:/",
        "dir:. exit:fail",
        "dir:. since:7d",
        "exit:fail",
        "exit:ok",
        "host:.",
        "branch:.",
        "branch:none",
        "cargo test",
        "job 12345",
        "zzzzzz",
        "ca",
        "zq",
        "dir:. cargo",
        "dir:. exit:fail cargo",
        "\"cargo test\"",
        "git*push",
        "-release cargo",
        "-cargo",
        "^git",
        "HEAD$",
        "Cargo",
        "dir:foo*",
        "dir:foo*/",
        "dir:project-1*/src",
        "-dir:project-*/",
        "host:controller-*",
        "-host:controller-*",
        "branch:feat/*",
        "since:2d exit:fail",
        "time:1h",
        "time:today",
        "time:7d",
        "time:30d exit:fail",
        "-time:1h",
        "-time:30d",
        "-time:2026-01-01..2026-01-02",
        "time:2026-01-01..2026-01-02,1h",
        "time:30d cargo test",
        "dir:. time:7d",
        "dir:=.",
        "branch:overlay time:7d",
        "branch:feat/* time:30d exit:fail",
        "-branch:master",
        "dir:. branch:feat/* time:30d",
        "exit:1,2",
        "took:>30s",
        "took:>10h",
        "out:panicked",
        "out:\"no such file\"",
        "out:err*42 dir:.",
        "out:err*42",
        "out:compiling",
        "out:compiling dir:. -cargo",
        "-out:compiling",
        "-out:e",
        "out:ok",
        "out:src*zzz",
        "out:nothinglikethis",
        "out:error*exited*43",
        "out:Compiling*zfinishedz",
        "-out:src -out:test",
        "-git -cargo -ls took:>10h",
    ];

    let text = "cargo -release git*push dir:foo*/ host:controller-*,build-* since:2d out:err*42";
    let start = Instant::now();
    for _ in 0..1000 {
        parse(text, &context);
    }
    println!("{:<32} {:>8.3} ms", "parse 7 terms", ms(start) / 1000.);
    let start = Instant::now();
    let store = Store::open_read_only(path)?;
    println!("{:<32} {:>8.1} ms", "open", ms(start));
    let start = Instant::now();
    let count = store.count()?;
    println!("{:<32} {:>8.1} ms  {count} rows", "count", ms(start));

    for _ in 0..2 {
        let start = Instant::now();
        let hosts = store.hosts(8)?.len();
        println!("{:<32} {:>8.1} ms  {hosts} results", "hosts to choose from", ms(start));
        for dir in [dir, Path::new("/")] {
            let start = Instant::now();
            let branches = store.branches(dir, 8)?.len();
            let what = format!("branches in {}", dir.display());
            println!("{what:<32} {:>8.1} ms  {branches} results", ms(start));
        }
    }

    for search in searches {
        let parsed = parse(search, &context);
        assert!(parsed.diagnostics.is_empty(), "{search}: {:?}", parsed.diagnostics);
        let query = Query { limit: Some(100), ..parsed.query };
        let start = Instant::now();
        let found = store.search(&query)?;
        let first = ms(start);
        let mut best = f64::INFINITY;
        for _ in 0..5 {
            let start = Instant::now();
            store.search(&query)?;
            best = best.min(ms(start));
        }
        let note = found.note.map(|note| format!(" ({note})")).unwrap_or_default();
        println!(
            "{search:<32} {first:>8.1} ms  best {best:>8.1} ms  {} results{note}",
            found.rows.len()
        );
    }
    Ok(())
}

fn time_index(path: &Path) -> Result<()> {
    let before = megabytes(path);
    let mut store = Store::open(path)?;
    store.set_output_index(true)?;
    let start = Instant::now();
    let (mut batches, mut longest) = (0, 0.);
    loop {
        let batch = Instant::now();
        let more = store.index_outputs()?;
        batches += 1;
        longest = f64::max(longest, ms(batch));
        if !more {
            break;
        }
    }
    let seconds = start.elapsed().as_secs_f64();
    assert_eq!(store.output_index()?, OutputIndex::Ready);
    drop(store);
    let after = megabytes(path);
    println!(
        "indexed in {seconds:.1} s, {batches} batches, longest {longest:.0} ms, {before:.0} MB -> \
         {after:.0} MB"
    );
    Ok(())
}

fn time_drop(path: &Path) -> Result<()> {
    let mut store = Store::open(path)?;
    let start = Instant::now();
    store.set_output_index(false)?;
    println!("index removed in {:.0} ms", ms(start));
    Ok(())
}

/// Commands per second when each of them is written by itself, as in a terminal, and in batches.
fn time_writes(path: &Path, rows: u64) -> Result<()> {
    for index_output in [false, true] {
        let mut path = path.as_os_str().to_owned();
        path.push(if index_output { "-indexed" } else { "-plain" });
        let config =
            StoreConfig { path: Some(path.into()), index_output, ..StoreConfig::default() };
        let commands: Vec<_> = generate(rows, "/home/demo/alacritty".as_ref()).collect();
        let bytes: usize = commands.iter().map(|command| command.record.output.text.len()).sum();

        let mut store = Store::open(&config.resolved_path())?;
        store.set_output_index(index_output)?;
        let start = Instant::now();
        for command in &commands {
            store.insert(command)?;
        }
        let single = start.elapsed().as_secs_f64();
        drop(store);

        let recorder = Recorder::start(&config)?;
        let handle = recorder.handle();
        let start = Instant::now();
        for command in commands {
            handle.record(command);
        }
        handle.flush()?;
        let batched = start.elapsed().as_secs_f64();
        println!(
            "index {index_output}: {rows} commands, {:.1} MB output: {:.0} us each alone, {:.0} us \
             each in the recorder",
            bytes as f64 / 1e6,
            single * 1e6 / rows as f64,
            batched * 1e6 / rows as f64
        );
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let default_dir = "/home/demo/alacritty";
    let rows = |rows: &str| rows.parse().expect("ROWS");
    let result = match args[..] {
        ["--time", db] => time_queries(db.as_ref(), default_dir.as_ref()),
        ["--time", db, dir] => time_queries(db.as_ref(), dir.as_ref()),
        ["--index", db] => time_index(db.as_ref()),
        ["--drop-index", db] => time_drop(db.as_ref()),
        ["--write", db, count] => time_writes(db.as_ref(), rows(count)),
        ["--add", db] => add(db.as_ref()),
        ["--old", db] => fill_old(db.as_ref(), 200_000, default_dir.as_ref()),
        ["--old", db, count] => fill_old(db.as_ref(), rows(count), default_dir.as_ref()),
        ["--old", db, count, dir] => fill_old(db.as_ref(), rows(count), dir.as_ref()),
        [db] => fill(db.as_ref(), 200_000, default_dir.as_ref()),
        [db, count] => fill(db.as_ref(), rows(count), default_dir.as_ref()),
        [db, count, dir] => fill(db.as_ref(), rows(count), dir.as_ref()),
        _ => {
            eprintln!("usage: history_fixture [--old | --time | --index | ...] DB [ROWS] [DIR]");
            std::process::exit(2);
        },
    };
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
