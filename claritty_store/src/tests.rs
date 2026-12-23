use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use claritty_core::{BlockId, CapturedOutput, CommandRecord};

use crate::*;

fn t(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn record(command: &str, cwd: &str, exit: Option<i32>, started: u64) -> CommandRecord {
    CommandRecord {
        block: BlockId(started),
        command: command.into(),
        cwd: Some(PathBuf::from(cwd)),
        host: Some("laptop".into()),
        exit_code: exit,
        started_at: t(started),
        duration: Duration::from_millis(1500),
        output: CapturedOutput {
            text: format!("out of {command}\n"),
            truncated_bytes: 0,
            total_lines: 1,
        },
    }
}

fn new(record: CommandRecord) -> NewCommand {
    NewCommand { record, session_id: "s1".into(), git: None }
}

fn temp_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state/history.db")).unwrap();
    (dir, store)
}

fn ids(results: &[CommandSummary]) -> Vec<String> {
    results.iter().map(|r| r.command.clone()).collect()
}

/// A store with a spread of commands for the filter tests.
fn populated() -> (tempfile::TempDir, Store) {
    let (dir, mut store) = temp_store();
    let mut rows = vec![
        ("cargo build", "/home/u/proj", Some(0), 100, "laptop", Some("main")),
        ("cargo test", "/home/u/proj", Some(101), 200, "laptop", Some("main")),
        ("cargo test --release", "/home/u/proj/sub", Some(0), 300, "laptop", Some("feature")),
        ("ls", "/home/u/projector", Some(0), 400, "laptop", None),
        ("make deploy", "/srv/app", Some(2), 500, "build-02", Some("main")),
        ("sleep 1", "/srv/app", None, 600, "build-02", None),
    ];
    for (command, cwd, exit, started, host, branch) in rows.drain(..) {
        let mut rec = record(command, cwd, exit, started);
        rec.host = Some(host.into());
        let git = branch.map(|b| GitContext { branch: Some(b.into()), commit: Some("abc".into()) });
        store.insert(&NewCommand { record: rec, session_id: "s1".into(), git }).unwrap();
    }
    (dir, store)
}

#[test]
fn round_trip() {
    let (_dir, mut store) = temp_store();
    let mut rec = record("echo héllo", "/tmp/a b", Some(3), 1_700_000_000);
    rec.output =
        CapturedOutput { text: "héllo\nworld\n".into(), truncated_bytes: 77, total_lines: 9000 };
    let git = GitContext { branch: Some("main".into()), commit: Some("deadbeef".into()) };
    let id = store
        .insert(&NewCommand { record: rec.clone(), session_id: "sess".into(), git: Some(git) })
        .unwrap();

    let stored = store.get(id).unwrap().unwrap();
    let s = &stored.summary;
    assert_eq!(s.id, id);
    assert_eq!(s.session_id, "sess");
    assert_eq!(s.block, rec.block);
    assert_eq!(s.command, "echo héllo");
    assert_eq!(s.cwd.as_deref(), Some(Path::new("/tmp/a b")));
    assert_eq!(s.host.as_deref(), Some("laptop"));
    assert_eq!(s.git_branch.as_deref(), Some("main"));
    assert_eq!(s.git_commit.as_deref(), Some("deadbeef"));
    assert_eq!(s.exit_code, Some(3));
    assert_eq!(s.started_at, rec.started_at);
    assert_eq!(s.duration, Duration::from_millis(1500));
    assert_eq!(s.output_truncated_bytes, 77);
    assert_eq!(s.total_lines, 9000);
    assert_eq!(stored.output, "héllo\nworld\n");
    assert_eq!(store.output(id).unwrap().as_deref(), Some("héllo\nworld\n"));
    assert_eq!(store.summary(id).unwrap().as_ref(), Some(s));
    assert_eq!(store.get(id + 1).unwrap(), None);
    assert_eq!(store.output(id + 1).unwrap(), None);
    assert_eq!(store.count().unwrap(), 1);
}

#[test]
fn nullable_fields() {
    let (_dir, mut store) = temp_store();
    let mut rec = record("true", "/", None, 5);
    rec.cwd = None;
    rec.host = None;
    let id = store.insert(&new(rec)).unwrap();
    let s = store.summary(id).unwrap().unwrap();
    assert_eq!((s.cwd, s.host, s.exit_code, s.git_branch), (None, None, None, None));
}

#[test]
fn free_text_search() {
    let (_dir, store) = populated();
    let q = |text: &str| {
        ids(&store.query(&Query { text: Some(text.into()), ..Default::default() }).unwrap())
    };
    assert_eq!(q("cargo"), ["cargo test --release", "cargo test", "cargo build"]);
    assert_eq!(q("CARGO test"), ["cargo test --release", "cargo test"]);
    // Substring, not just whole words.
    assert_eq!(q("depl"), ["make deploy"]);
    // Terms shorter than a trigram.
    assert_eq!(q("ls"), ["ls"]);
    assert_eq!(q("s 1"), ["sleep 1"]);
    assert_eq!(q("cargo --rel"), ["cargo test --release"]);
    assert_eq!(q("nothing like it"), Vec::<String>::new());
    // Quotes and LIKE wildcards are plain text.
    assert_eq!(q("\"cargo"), Vec::<String>::new());
    assert_eq!(q("%"), Vec::<String>::new());
    assert_eq!(q("_"), Vec::<String>::new());
    // Blank text means no filter.
    assert_eq!(q("   ").len(), 6);
}

#[test]
fn search_terms_are_not_operators() {
    let (_dir, mut store) = temp_store();
    for (index, command) in
        ["grep NOT file", "say \"hi there\" AND go", "grep x"].iter().enumerate()
    {
        store.insert(&new(record(command, "/", Some(0), index as u64))).unwrap();
    }
    let search = |text: &str| {
        ids(&store.query(&Query { text: Some(text.into()), ..Default::default() }).unwrap())
    };
    assert_eq!(search("grep not"), ["grep NOT file"]);
    assert_eq!(search("there\" and \"hi"), ["say \"hi there\" AND go"]);
    // Long and short terms together.
    assert_eq!(search("grep x"), ["grep x"]);
    assert_eq!(search("file rep"), ["grep NOT file"]);
}

#[test]
fn search_follows_deletes() {
    let (_dir, mut store) = populated();
    let found = store.query(&Query { text: Some("deploy".into()), ..Default::default() }).unwrap();
    assert_eq!(found.len(), 1);
    store.delete(found[0].id).unwrap();
    assert!(
        store
            .query(&Query { text: Some("deploy".into()), ..Default::default() })
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cwd_filters() {
    let (_dir, store) = populated();
    let q = |cwd| ids(&store.query(&Query { cwd: Some(cwd), ..Default::default() }).unwrap());

    assert_eq!(q(CwdFilter::Exact("/home/u/proj".into())), ["cargo test", "cargo build"]);
    // Prefix includes subdirectories but not siblings that merely share the name prefix.
    assert_eq!(
        q(CwdFilter::Prefix("/home/u/proj".into())),
        ["cargo test --release", "cargo test", "cargo build"]
    );
    assert_eq!(q(CwdFilter::Prefix("/home/u/proj/".into())).len(), 3);
    assert_eq!(q(CwdFilter::Prefix("/home/u".into())).len(), 4);
    assert_eq!(q(CwdFilter::Prefix("/".into())).len(), 6);
    assert_eq!(q(CwdFilter::Exact("/home/u/projector".into())), ["ls"]);
    assert_eq!(q(CwdFilter::Exact("/nope".into())), Vec::<String>::new());
}

#[test]
fn exit_filters() {
    let (_dir, store) = populated();
    let q = |exit| ids(&store.query(&Query { exit, ..Default::default() }).unwrap());
    assert_eq!(q(ExitFilter::Failed), ["make deploy", "cargo test"]);
    assert_eq!(q(ExitFilter::Succeeded), ["ls", "cargo test --release", "cargo build"]);
    assert_eq!(q(ExitFilter::Any).len(), 6);
}

#[test]
fn host_branch_and_time_filters() {
    let (_dir, store) = populated();
    let run = |q: Query| ids(&store.query(&q).unwrap());

    assert_eq!(
        run(Query { host: Some("build-02".into()), ..Default::default() }),
        ["sleep 1", "make deploy"]
    );
    assert_eq!(
        run(Query { branch: Some("main".into()), ..Default::default() }),
        ["make deploy", "cargo test", "cargo build"]
    );
    assert_eq!(
        run(Query { branch: Some("feature".into()), ..Default::default() }),
        ["cargo test --release"]
    );

    // `since` is inclusive, `until` exclusive.
    assert_eq!(
        run(Query { since: Some(t(400)), ..Default::default() }),
        ["sleep 1", "make deploy", "ls"]
    );
    assert_eq!(run(Query { until: Some(t(200)), ..Default::default() }), ["cargo build"]);
    assert_eq!(
        run(Query { since: Some(t(200)), until: Some(t(500)), ..Default::default() }),
        ["ls", "cargo test --release", "cargo test"]
    );
}

#[test]
fn combined_filters() {
    let (_dir, store) = populated();
    let run = |q: Query| ids(&store.query(&q).unwrap());

    let q = Query {
        text: Some("cargo".into()),
        cwd: Some(CwdFilter::Prefix("/home/u/proj".into())),
        exit: ExitFilter::Failed,
        branch: Some("main".into()),
        host: Some("laptop".into()),
        since: Some(t(0)),
        until: Some(t(1000)),
        ..Default::default()
    };
    assert_eq!(run(q.clone()), ["cargo test"]);

    // Flip one condition at a time and the result is empty.
    assert!(run(Query { text: Some("make".into()), ..q.clone() }).is_empty());
    assert!(
        run(Query {
            exit: ExitFilter::Succeeded,
            branch: Some("feature".into()),
            cwd: Some(CwdFilter::Exact("/srv/app".into())),
            ..q.clone()
        })
        .is_empty()
    );
    assert!(run(Query { host: Some("build-02".into()), ..q.clone() }).is_empty());
    assert!(run(Query { since: Some(t(250)), ..q }).is_empty());
}

#[test]
fn ordering_and_paging() {
    let (_dir, mut store) = temp_store();
    for i in 0..10 {
        store.insert(&new(record(&format!("cmd {i}"), "/w", Some(0), 1000 + i))).unwrap();
    }
    // Same timestamp: the later insert is newer.
    store.insert(&new(record("tie a", "/w", Some(0), 5))).unwrap();
    store.insert(&new(record("tie b", "/w", Some(0), 5))).unwrap();

    let all = ids(&store.query(&Query::default()).unwrap());
    assert_eq!(all.len(), 12);
    assert_eq!(all[0], "cmd 9");
    assert_eq!(all[9], "cmd 0");
    assert_eq!(&all[10..], ["tie b", "tie a"]);

    let page = |offset, limit| {
        ids(&store.query(&Query { limit: Some(limit), offset, ..Default::default() }).unwrap())
    };
    assert_eq!(page(0, 3), ["cmd 9", "cmd 8", "cmd 7"]);
    assert_eq!(page(3, 3), ["cmd 6", "cmd 5", "cmd 4"]);
    assert_eq!(page(10, 5), ["tie b", "tie a"]);
    assert!(page(12, 5).is_empty());
    assert_eq!(page(0, 0).len(), 0);
    // Offset without a limit.
    assert_eq!(ids(&store.query(&Query { offset: 9, ..Default::default() }).unwrap()).len(), 3);
}

#[test]
fn previous_run() {
    let (_dir, mut store) = temp_store();
    let a1 = store.insert(&new(record("make", "/a", Some(1), 10))).unwrap();
    let other_dir = store.insert(&new(record("make", "/b", Some(0), 15))).unwrap();
    let other_cmd = store.insert(&new(record("make test", "/a", Some(0), 18))).unwrap();
    let a2 = store.insert(&new(record("make", "/a", Some(0), 20))).unwrap();
    let a3 = store.insert(&new(record("make", "/a", Some(0), 30))).unwrap();
    let mut nocwd = record("make", "/a", Some(0), 40);
    nocwd.cwd = None;
    let n1 = store.insert(&new(nocwd.clone())).unwrap();
    nocwd.started_at = t(50);
    let n2 = store.insert(&new(nocwd)).unwrap();

    assert_eq!(store.previous_run(a3).unwrap().unwrap().id, a2);
    assert_eq!(store.previous_run(a2).unwrap().unwrap().id, a1);
    assert_eq!(store.previous_run(a1).unwrap(), None);
    assert_eq!(store.previous_run(other_dir).unwrap(), None);
    assert_eq!(store.previous_run(other_cmd).unwrap(), None);
    // Commands without a directory pair up with each other only.
    assert_eq!(store.previous_run(n2).unwrap().unwrap().id, n1);
    assert_eq!(store.previous_run(n1).unwrap(), None);
    assert_eq!(store.previous_run(9999).unwrap(), None);
}

#[test]
fn delete_and_purge() {
    let (_dir, mut store) = populated();
    let first = store.query(&Query { limit: Some(1), ..Default::default() }).unwrap()[0].id;
    assert!(store.delete(first).unwrap());
    assert!(!store.delete(first).unwrap());
    assert_eq!(store.count().unwrap(), 5);

    // Remaining start times: 100..=500.
    assert_eq!(store.count_before(t(300)).unwrap(), 2);
    assert_eq!(store.purge(Some(t(300))).unwrap(), 2);
    assert_eq!(store.count().unwrap(), 3);
    assert_eq!(
        ids(&store.query(&Query::default()).unwrap()),
        ["make deploy", "ls", "cargo test --release"]
    );

    assert_eq!(store.purge(None).unwrap(), 3);
    assert_eq!(store.count().unwrap(), 0);
    assert!(
        store
            .query(&Query { text: Some("cargo".into()), ..Default::default() })
            .unwrap()
            .is_empty()
    );
    // Still usable afterwards.
    store.insert(&new(record("again", "/", Some(0), 1))).unwrap();
    assert_eq!(store.count().unwrap(), 1);
}

#[test]
fn retention_by_age_and_rows() {
    let (_dir, mut store) = temp_store();
    for i in 0..10u64 {
        store.insert(&new(record(&format!("c{i}"), "/", Some(0), 1000 + i * 10))).unwrap();
    }
    // Nothing configured, nothing deleted.
    assert_eq!(store.apply_retention(None, None, t(2000)).unwrap(), 0);

    // now = 1100, keep 50 s: starts >= 1050 survive: c5..c9.
    assert_eq!(store.apply_retention(Some(Duration::from_secs(50)), None, t(1100)).unwrap(), 5);
    assert_eq!(store.count().unwrap(), 5);

    assert_eq!(store.apply_retention(None, Some(2), t(1100)).unwrap(), 3);
    assert_eq!(ids(&store.query(&Query::default()).unwrap()), ["c9", "c8"]);

    // Both at once, and a huge age that predates the epoch.
    assert_eq!(store.apply_retention(Some(Duration::MAX), Some(10), t(1)).unwrap(), 0);
    assert_eq!(store.count().unwrap(), 2);
}

#[cfg(unix)]
#[test]
fn permissions() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a/b");
    let path = nested.join("history.db");
    let mut store = Store::open(&path).unwrap();
    assert_eq!(mode(&nested), 0o700);
    assert_eq!(mode(nested.parent().unwrap()), 0o700);
    assert_eq!(mode(&path), 0o600);

    store.insert(&new(record("ls", "/", Some(0), 1))).unwrap();
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
        assert!(sidecar.exists(), "{sidecar:?} should exist while the database is open");
        assert_eq!(mode(&sidecar), 0o600, "{sidecar:?}");
    }
    drop(store);

    // A pre-existing, too permissive file is tightened.
    let loose = dir.path().join("loose.db");
    std::fs::write(&loose, b"").unwrap();
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
    Store::open(&loose).unwrap();
    assert_eq!(mode(&loose), 0o600);
    // An existing parent directory is left alone.
    assert_eq!(
        mode(dir.path()),
        std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777
    );
}

#[test]
fn migration_from_empty_file_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    std::fs::write(&path, b"").unwrap();

    let mut store = Store::open(&path).unwrap();
    let id = store.insert(&new(record("ls", "/", Some(0), 1))).unwrap();
    drop(store);

    let store = Store::open(&path).unwrap();
    assert_eq!(store.count().unwrap(), 1);
    assert_eq!(store.get(id).unwrap().unwrap().summary.command, "ls");
    let version: i64 = store.conn_user_version();
    assert_eq!(version, SCHEMA_VERSION);
}

impl Store {
    fn conn_user_version(&self) -> i64 {
        let conn = rusqlite::Connection::open(self.path()).unwrap();
        conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }
}

#[test]
fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(Store::open(&path), Err(StoreError::SchemaTooNew { found: 99, .. })));
    assert!(matches!(Store::open_read_only(&path), Err(StoreError::SchemaTooNew { .. })));
}

#[test]
fn read_only_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    assert!(Store::open_read_only(&path).is_err(), "missing file");

    // An empty database was never initialised.
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE x (a)").unwrap();
    assert!(matches!(
        Store::open_read_only(&path),
        Err(StoreError::SchemaNotCurrent { found: 0, .. })
    ));
    std::fs::remove_file(&path).unwrap();

    let mut store = Store::open(&path).unwrap();
    store.insert(&new(record("ls", "/", Some(0), 1))).unwrap();
    let mut ro = Store::open_read_only(&path).unwrap();
    assert_eq!(ro.count().unwrap(), 1);
    assert!(matches!(ro.insert(&new(record("x", "/", None, 2))), Err(StoreError::ReadOnly)));
    assert!(matches!(ro.purge(None), Err(StoreError::ReadOnly)));
    assert!(matches!(ro.delete(1), Err(StoreError::ReadOnly)));
}

// ------------------------------------------------------------------------------------ recorder

fn config_in(dir: &Path) -> StoreConfig {
    StoreConfig { path: Some(dir.join("history.db")), ..Default::default() }
}

#[test]
fn recorder_stores_redacted_records_with_git_context() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo/sub");
    std::fs::create_dir_all(&repo).unwrap();
    let git = dir.path().join("repo/.git");
    std::fs::create_dir_all(git.join("refs/heads")).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/dev\n").unwrap();
    let hash = "0123456789abcdef0123456789abcdef01234567";
    std::fs::write(git.join("refs/heads/dev"), hash).unwrap();

    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();
    let mut rec = record("deploy --password hunter2", repo.to_str().unwrap(), Some(0), 10);
    rec.host = None;
    rec.output.text = "token=abc123\nall good\n".into();
    handle.record(new(rec));
    handle.flush().unwrap();

    let store = Store::open_read_only(&dir.path().join("history.db")).unwrap();
    let rows = store.query(&Query::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].command, "deploy --password [REDACTED]");
    assert_eq!(rows[0].git_branch.as_deref(), Some("dev"));
    assert_eq!(rows[0].git_commit.as_deref(), Some(hash));
    assert_eq!(store.output(rows[0].id).unwrap().unwrap(), "token=[REDACTED]\nall good\n");
    assert!(
        !std::fs::read(dir.path().join("history.db")).unwrap().windows(7).any(|w| w == b"hunter2")
    );
}

#[test]
fn recorder_skips_remote_git_lookup_and_explicit_context_wins() {
    let dir = tempfile::tempdir().unwrap();
    let git = dir.path().join(".git");
    std::fs::create_dir_all(&git).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/local\n").unwrap();

    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();
    let mut remote = record("remote cmd", dir.path().to_str().unwrap(), Some(0), 1);
    remote.host = Some("some-other-host.example".into());
    handle.record(new(remote));
    let explicit = NewCommand {
        record: record("explicit", dir.path().to_str().unwrap(), Some(0), 2),
        session_id: "s".into(),
        git: Some(GitContext { branch: Some("given".into()), commit: None }),
    };
    handle.record(explicit);
    handle.flush().unwrap();

    let store = Store::open(&dir.path().join("history.db")).unwrap();
    let rows = store.query(&Query::default()).unwrap();
    assert_eq!(rows[0].git_branch.as_deref(), Some("given"));
    assert_eq!(rows[1].git_branch, None);
}

#[test]
fn space_prefix_and_empty_commands_are_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();
    handle.record(new(record(" secret thing", "/", Some(0), 1)));
    handle.record(new(record("   ", "/", Some(0), 2)));
    handle.record(new(record("", "/", Some(0), 3)));
    handle.record(new(record("visible", "/", Some(0), 4)));
    handle.flush().unwrap();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(ids(&store.query(&Query::default()).unwrap()), ["visible"]);
    drop(recorder);

    // Configurable.
    let dir = tempfile::tempdir().unwrap();
    let config = StoreConfig { ignore_space_prefix: false, ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().record(new(record(" kept", "/", Some(0), 1)));
    recorder.shutdown();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(ids(&store.query(&Query::default()).unwrap()), [" kept"]);
}

#[test]
fn user_redaction_patterns_are_applied() {
    let dir = tempfile::tempdir().unwrap();
    let config = StoreConfig { redact: vec![r"corp-\d+".into()], ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().record(new(record("ssh corp-12", "/", Some(0), 1)));
    recorder.shutdown();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(ids(&store.query(&Query::default()).unwrap()), ["ssh [REDACTED]"]);
}

#[test]
fn invalid_user_pattern_does_not_disable_recording() {
    let dir = tempfile::tempdir().unwrap();
    let redact = vec!["(".into(), r"corp-\d+".into()];
    let config = StoreConfig { redact, ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().record(new(record("ssh corp-12 password=hunter2", "/", Some(0), 1)));
    recorder.shutdown();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(
        ids(&store.query(&Query::default()).unwrap()),
        ["ssh [REDACTED] password=[REDACTED]"]
    );
}

#[test]
fn shutdown_flushes_pending_records() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();
    for i in 0..500 {
        handle.record(new(record(&format!("cmd {i}"), "/", Some(0), i)));
    }
    // No flush(): dropping must write everything.
    drop(recorder);

    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(store.count().unwrap(), 500);
    // The handle outlives the recorder and must not panic or block.
    handle.record(new(record("late", "/", Some(0), 1)));
    assert!(handle.flush().is_err());
}

#[test]
fn disabled_recorder_discards() {
    let dir = tempfile::tempdir().unwrap();
    let config = StoreConfig { enabled: false, ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().record(new(record("ls", "/", Some(0), 1)));
    recorder.handle().flush().unwrap();
    drop(recorder);
    assert!(!dir.path().join("history.db").exists());
    RecorderHandle::disabled().record(new(record("ls", "/", Some(0), 1)));
}

#[test]
fn recorder_applies_retention_at_start() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut store = Store::open(&dir.path().join("history.db")).unwrap();
        for i in 0..5 {
            store.insert(&new(record(&format!("c{i}"), "/", Some(0), 1000 + i))).unwrap();
        }
    }
    let config = StoreConfig { max_rows: Some(2), max_age: None, ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().flush().unwrap();
    recorder.shutdown();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(ids(&store.query(&Query::default()).unwrap()), ["c4", "c3"]);
}

#[test]
fn writer_survives_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();
    handle.record(new(record("one", "/", Some(0), 1)));
    handle.flush().unwrap();

    // Break the table underneath the writer: inserts fail, the thread must carry on.
    let sabotage = rusqlite::Connection::open(&path).unwrap();
    sabotage.execute_batch("ALTER TABLE commands RENAME TO gone").unwrap();
    handle.record(new(record("lost", "/", Some(0), 2)));
    handle.flush().unwrap();
    drop(sabotage);

    assert!(handle.flush().is_ok(), "writer thread is still alive");
    drop(recorder);
}

#[test]
fn reader_queries_while_writer_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let handle = recorder.handle();

    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let (path, done) = (path.clone(), done.clone());
        std::thread::spawn(move || {
            let store = Store::open_read_only(&path).unwrap();
            let mut max_seen = 0;
            while !done.load(Ordering::Acquire) {
                let count = store.count().unwrap();
                assert!(count >= max_seen, "count went backwards");
                max_seen = count;
                let rows = store
                    .query(&Query {
                        text: Some("cmd".into()),
                        limit: Some(20),
                        ..Default::default()
                    })
                    .unwrap();
                assert!(rows.len() <= 20);
                for row in &rows {
                    store.output(row.id).unwrap();
                }
            }
            max_seen
        })
    };

    for i in 0..300 {
        handle.record(new(record(&format!("cmd {i}"), "/w", Some(0), i)));
        if i % 50 == 0 {
            handle.flush().unwrap();
        }
    }
    handle.flush().unwrap();
    done.store(true, Ordering::Release);
    let seen = reader.join().unwrap();
    assert!(seen <= 300);
    assert_eq!(Store::open_read_only(&path).unwrap().count().unwrap(), 300);
}

#[test]
fn default_path_follows_xdg_state_home() {
    // Environment variables are process global, so keep every check in this one test.
    let saved: Vec<_> =
        ["XDG_STATE_HOME", "HOME"].iter().map(|k| (*k, std::env::var_os(k))).collect();
    // SAFETY: no other test in this crate reads these variables.
    unsafe {
        std::env::set_var("XDG_STATE_HOME", "/xdg/state");
        assert_eq!(default_db_path(), Path::new("/xdg/state/claritty/history.db"));
        std::env::set_var("XDG_STATE_HOME", "relative/ignored");
        std::env::set_var("HOME", "/home/someone");
        assert_eq!(default_db_path(), Path::new("/home/someone/.local/state/claritty/history.db"));
        std::env::remove_var("XDG_STATE_HOME");
        assert_eq!(default_db_path(), Path::new("/home/someone/.local/state/claritty/history.db"));
        for (key, value) in saved {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}
