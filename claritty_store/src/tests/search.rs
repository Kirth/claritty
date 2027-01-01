//! Searches on commands with known answers, for everything in the search language.

use claritty_core::{CommandFlags, ScopeKind, ScopeLevel, ScopeTarget};

use super::*;

/// Newest last: command, directory, exit status, host, branch, seconds it ran, output.
type Row = (
    &'static str,
    &'static str,
    Option<i32>,
    &'static str,
    Option<&'static str>,
    u64,
    &'static str,
);

/// Row `n` (from 1) started `n` hours after the epoch.
const ROWS: &[Row] = &[
    (
        "git push origin",
        "/home/k/proj",
        Some(0),
        "angar",
        Some("main"),
        2,
        "Everything up-to-date\n",
    ),
    ("git status", "/home/k/proj/src", Some(0), "angar", Some("feat/a"), 0, "clean\n"),
    ("cargo test", "/home/k/foobar", Some(101), "angar", Some("feat/b/c"), 40, "x panicked at\n"),
    (
        "cargo test --release",
        "/srv/foo1",
        Some(1),
        "controller-1",
        None,
        90,
        "error: no such file\n",
    ),
    (
        "cargo build -release",
        "/srv/foo1/sub",
        Some(0),
        "controller-2.lan",
        None,
        31,
        "err 1\nis 42\n",
    ),
    ("test cargo", "/tmp", None, "worker-1", Some("main"), 1, "error code 42\nwarning\n"),
    ("echo 100%_[x]'\"q", "/tmp/[a]_%'\"", Some(2), "ANGAR", Some("it's"), 0, "50%_['\"]\n"),
    ("Make V1.txt", "/tmp/Foo", Some(0), "worker-2", Some("Feat/X"), 3, "Panicked\n"),
    ("ls v2.txt", "/home/k/proj", Some(0), "angar", None, 0, ""),
];

fn context() -> Context {
    Context {
        cwd: Some("/home/k/proj".into()),
        home: Some("/home/k".into()),
        host: Some("angar.example.org".into()),
        branch: Some("main".into()),
        now: t(10 * 3600),
        utc_offset: |_| 0,
    }
}

fn store(index: bool) -> (tempfile::TempDir, Store) {
    let (dir, mut store) = temp_store();
    store.set_output_index(index).unwrap();
    for (n, (command, cwd, exit, host, branch, seconds, output)) in ROWS.iter().enumerate() {
        let mut record = record(command, cwd, *exit, (n as u64 + 1) * 3600);
        record.host = Some((*host).into());
        record.duration = Duration::from_secs(*seconds);
        record.output.text = (*output).into();
        let git = branch.map(|b| GitContext { branch: Some(b.into()), commit: None });
        store.insert(&NewCommand { record, session_id: "s".into(), git }).unwrap();
    }
    (dir, store)
}

/// Numbers of the rows that are found, sorted.
fn find(store: &Store, text: &str) -> Vec<i64> {
    let parsed = parse(text, &context());
    assert_eq!(parsed.diagnostics, [], "{text}");
    let rows = store.query(&parsed.query).unwrap();
    assert!(rows.is_sorted_by(|a, b| a.started_at > b.started_at));
    assert_eq!(store.count_matching(&parsed.query).unwrap(), rows.len() as u64, "{text}");

    // Pages are parts of the whole.
    for (offset, row) in rows.iter().enumerate() {
        let page = Query { offset, limit: Some(1), ..parsed.query.clone() };
        assert_eq!(store.query(&page).unwrap(), std::slice::from_ref(row), "{text}");
    }
    let mut ids: Vec<_> = rows.iter().map(|row| row.id).collect();
    ids.reverse();
    ids
}

const ALL: [i64; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];

/// All rows but some.
fn but(rows: &[i64]) -> Vec<i64> {
    ALL.into_iter().filter(|id| !rows.contains(id)).collect()
}

#[test]
fn commands() {
    let (_dir, store) = store(true);
    let find = |text| find(&store, text);
    assert_eq!(find(""), ALL);
    assert_eq!(find("cargo test"), [3, 4, 6]);
    assert_eq!(find("\"cargo test\""), [3, 4]);
    assert_eq!(find("-cargo"), but(&[3, 4, 5, 6]));
    assert_eq!(find("!cargo"), but(&[3, 4, 5, 6]));
    assert_eq!(find("cargo -release"), [3, 6]);
    assert_eq!(find("cargo -\"cargo test\" -build"), [6]);
    assert_eq!(find("-ls -\"it\" -git"), [3, 4, 5, 6, 7, 8]);
    assert_eq!(find("^cargo"), [3, 4, 5]);
    assert_eq!(find("cargo$"), [6]);
    assert_eq!(find("^\"git status\"$"), [2]);
    assert_eq!(find("-^cargo cargo"), [6]);
    assert_eq!(find("^ls"), [9]);
    assert_eq!(find("git*push"), [1]);
    assert_eq!(find("push*git"), [] as [i64; 0]);
    assert_eq!(find("v?.txt"), [8, 9]);
    assert_eq!(find("-v?.txt"), but(&[8, 9]));
    assert_eq!(find("\"v?.txt\""), [] as [i64; 0]);
    // Smart case.
    assert_eq!(find("make"), [8]);
    assert_eq!(find("Make"), [8]);
    assert_eq!(find("MAKE"), [] as [i64; 0]);
    assert_eq!(find("V?.txt"), [8]);
    assert_eq!(find("-V1"), but(&[8]));
    // Too short for the index.
    assert_eq!(find("ls"), [9]);
    assert_eq!(find("-ls"), but(&[9]));
    assert_eq!(find("*"), ALL);
}

#[test]
fn directories() {
    let (_dir, store) = store(true);
    let find = |text| find(&store, text);
    assert_eq!(find("dir:."), [1, 2, 9]);
    assert_eq!(find("dir:./src"), [2]);
    assert_eq!(find("dir:~/proj"), [1, 2, 9]);
    assert_eq!(find("dir:.."), [1, 2, 3, 9]);
    assert_eq!(find("dir:/srv"), [4, 5]);
    assert_eq!(find("dir:/srv/*/sub"), [5]);
    assert_eq!(find("dir:/"), ALL);
    assert_eq!(find("dir:*"), ALL);
    assert_eq!(find("dir:foo*"), [3, 4, 8]);
    assert_eq!(find("dir:foo*/"), [3, 4, 5, 8]);
    assert_eq!(find("dir:Foo*/"), [8]);
    assert_eq!(find("dir:proj/src"), [2]);
    assert_eq!(find("dir:k/**/src"), [2]);
    assert_eq!(find("-dir:foo*/"), [1, 2, 6, 7, 9]);
    assert_eq!(find("-dir:."), but(&[1, 2, 9]));
    assert_eq!(find("dir:.,foo1/ -dir:src,sub"), [1, 4, 9]);
    assert_eq!(find("dir:/srv dir:/tmp dir:foobar -dir:Foo"), [3, 4, 5, 6, 7]);
    assert_eq!(find("dir:nowhere"), [] as [i64; 0]);
    assert_eq!(find("-dir:nowhere"), ALL);
}

#[test]
fn hosts_and_branches() {
    let (_dir, store) = store(true);
    let find = |text| find(&store, text);
    assert_eq!(find("host:."), [1, 2, 3, 7, 9]);
    assert_eq!(find("host:angar"), [1, 2, 3, 7, 9]);
    assert_eq!(find("host:ANGAR"), [7]);
    assert_eq!(find("host:controller-*"), [4, 5]);
    // With or without the domain.
    assert_eq!(find("host:controller-2"), [5]);
    assert_eq!(find("host:controller-2.lan"), [5]);
    assert_eq!(find("host:controller-*,worker-*"), [4, 5, 6, 8]);
    assert_eq!(find("host:controller-* host:worker-*"), [4, 5, 6, 8]);
    assert_eq!(find("-host:worker-?"), but(&[6, 8]));
    assert_eq!(find("host:worker-* -host:worker-1"), [8]);
    assert_eq!(find("host:control"), [] as [i64; 0]);

    assert_eq!(find("branch:."), [1, 6]);
    assert_eq!(find("branch:main"), [1, 6]);
    assert_eq!(find("branch:feat/*"), [2, 3, 8]);
    assert_eq!(find("branch:Feat/*"), [8]);
    assert_eq!(find("branch:mai"), [] as [i64; 0]);
    // Also what has no branch.
    assert_eq!(find("-branch:main"), but(&[1, 6]));
}

#[test]
fn exit_times_and_durations() {
    let (_dir, store) = store(true);
    let find = |text| find(&store, text);
    assert_eq!(find("exit:fail"), [3, 4, 7]);
    assert_eq!(find("exit:ok"), [1, 2, 5, 8, 9]);
    assert_eq!(find("exit:101"), [3]);
    assert_eq!(find("exit:1,2"), [4, 7]);
    assert_eq!(find("exit:1 exit:2"), [4, 7]);
    assert_eq!(find("exit:>0"), [3, 4, 7]);
    assert_eq!(find("exit:>1"), [3, 7]);
    // An unknown status is not 0, and not known to be a failure.
    assert_eq!(find("-exit:0"), [3, 4, 6, 7]);
    assert_eq!(find("-exit:fail"), [1, 2, 5, 6, 8, 9]);
    assert_eq!(find("exit:>0 -exit:101"), [4, 7]);

    // It is 10:00, the first command started at 1:00.
    assert_eq!(find("since:2h"), [8, 9]);
    assert_eq!(find("before:2h"), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(find("since:7h before:4h"), [3, 4, 5]);
    assert_eq!(find("since:today"), ALL);
    assert_eq!(find("since:1970-01-01T08:00"), [8, 9]);
    assert_eq!(find("since:2h since:4h"), [6, 7, 8, 9]);
    assert_eq!(find("-since:2h"), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(find("before:1h -before:3h"), [7, 8]);

    assert_eq!(find("time:2h"), [8, 9]);
    assert_eq!(find("-time:2h"), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(find("time:today"), ALL);
    assert_eq!(find("time:1970-01-01"), ALL);
    assert_eq!(find("time:1970-01-01..1970-01-03"), ALL);
    assert_eq!(find("-time:1970-01-01"), [] as [i64; 0]);
    assert_eq!(find("-time:1970-01-02..1970-01-03"), ALL);
    assert_eq!(find("time:1970-01-02"), [] as [i64; 0]);
    assert_eq!(find("time:1970-01-02,1h"), [9]);
    assert_eq!(find("time:1970-01-02,1970-01-01"), ALL);
    assert_eq!(find("time:5h -time:2h exit:>0"), [7]);
    assert_eq!(find("time:5h before:4h"), [5]);

    assert_eq!(find("took:>30s"), [3, 4, 5]);
    assert_eq!(find("took:<1s"), [2, 7, 9]);
    assert_eq!(find("took:>=90s"), [4]);
    assert_eq!(find("took:<=1000ms"), [2, 6, 7, 9]);
    assert_eq!(find("took:<1s,>1m"), [2, 4, 7, 9]);
    assert_eq!(find("-took:<1s -took:>30s"), [1, 6, 8]);
}

#[test]
fn directories_without_those_below() {
    let (_dir, store) = store(true);
    assert_eq!(find(&store, "dir:."), [1, 2, 9]);
    assert_eq!(find(&store, "dir:=."), [1, 9]);
    assert_eq!(find(&store, "dir:=/srv/foo1"), [4]);
    assert_eq!(find(&store, "-dir:=."), but(&[1, 9]));
}

#[test]
fn hosts_and_branches_to_choose_from() {
    let (_dir, store) = store(true);
    let hosts = store.hosts(10).unwrap();
    let expected = ["angar", "worker-2", "ANGAR", "worker-1", "controller-2.lan", "controller-1"];
    assert_eq!(hosts, expected);
    assert_eq!(store.hosts(2).unwrap(), expected[..2]);

    let branches = |directory: &str| store.branches(directory.as_ref(), 10).unwrap();
    assert_eq!(branches("/home/k/proj"), ["feat/a", "main"]);
    assert_eq!(branches("/home/k"), ["feat/b/c", "feat/a", "main"]);
    assert_eq!(branches("/"), ["Feat/X", "it's", "main", "feat/b/c", "feat/a"]);
    assert!(branches("/home/k/pro").is_empty());
    assert_eq!(store.branches("/".as_ref(), 1).unwrap(), ["Feat/X"]);
}

#[test]
fn output() {
    // The same answers with and without an index.
    for index in [true, false] {
        let (_dir, store) = store(index);
        let find = |text| find(&store, text);
        assert_eq!(find("out:panicked"), [3, 8]);
        assert_eq!(find("out:Panicked"), [8]);
        assert_eq!(find("out:\"no such file\""), [4]);
        // Within a line.
        assert_eq!(find("out:err*42"), [6]);
        assert_eq!(find("out:\"err*42\""), [] as [i64; 0]);
        assert_eq!(find("out:err"), [4, 5, 6]);
        assert_eq!(find("out:42"), [5, 6]);
        assert_eq!(find("out:panicked,42"), [3, 5, 6, 8]);
        assert_eq!(find("-out:error"), but(&[4, 6]));
        assert_eq!(find("-out:42"), but(&[5, 6]));
        assert_eq!(find("out:err -out:warning"), [4, 5]);
        assert_eq!(find("out:err cargo exit:fail host:controller-*"), [4]);
        assert_eq!(find("out:nothing"), [] as [i64; 0]);
        // Parts of it are there, but not next to each other.
        assert_eq!(find("out:panicked-at"), [] as [i64; 0]);

        let note = |text| store.search(&parse(text, &context()).query).unwrap().note;
        if index {
            assert_eq!(note("out:err -out:warning"), None);
            assert_eq!(note("-out:42"), None);
            assert_eq!(note("out:42"), Some(SearchNote::TooShort { searched: 2000 }));
        } else {
            assert_eq!(note("out:err"), Some(SearchNote::NotIndexed { searched: 2000 }));
            assert_eq!(note("-out:err"), Some(SearchNote::NotIndexed { searched: 2000 }));
        }
        assert_eq!(note("err"), None);
    }
}

#[test]
fn everything_at_once() {
    let (_dir, store) = store(true);
    let text = "cargo -build ^c* exit:fail dir:foo*/ -dir:sub host:angar,controller-* since:1d \
                before:1h took:>1s out:panicked,error -out:warning";
    assert_eq!(find(&store, text), [3, 4]);
}

/// Characters that mean something to SQL, `LIKE`, `GLOB`, FTS5 or regular expressions.
#[test]
fn special_characters() {
    let (_dir, mut store) = temp_store();
    for (n, special) in ["%", "_", "[", "]", "'", "\"", "\\", "(", "\"\"", "%_["].iter().enumerate()
    {
        for text in [
            format!("{special}abc"),
            format!("ab{special}cd"),
            format!("abc{special}"),
            (*special).to_owned(),
        ] {
            let mut row = record(&text, &format!("/{text}"), Some(0), n as u64);
            row.host = Some(text.clone());
            row.output.text = format!("{text}\n");
            let git = Some(GitContext { branch: Some(text.clone()), commit: None });
            store.insert(&NewCommand { record: row, session_id: "s".into(), git }).unwrap();
        }
    }
    let mut all: Vec<String> = ids(&store.query(&Query::default()).unwrap());
    all.sort();
    all.dedup();

    for special in &all {
        let quoted = format!("\"{}\"", special.replace('\\', "\\\\").replace('"', "\\\""));
        let commands = |text: &str| {
            let parsed = parse(text, &Context::default());
            assert_eq!(parsed.diagnostics, [], "{text}");
            let mut found = ids(&store.query(&parsed.query).unwrap());
            found.sort();
            found
        };
        let matching = |f: &dyn Fn(&str) -> bool| -> Vec<String> {
            all.iter().filter(|text| f(text)).cloned().collect()
        };
        let containing = matching(&|text| text.contains(special.as_str()));
        assert!(!containing.is_empty());
        assert_eq!(commands(&quoted), containing);
        assert_eq!(commands(&format!("out:{quoted}")), containing);
        assert_eq!(
            commands(&format!("^{quoted}")),
            matching(&|text| text.starts_with(special.as_str()))
        );
        assert_eq!(
            commands(&format!("{quoted}$")),
            matching(&|text| text.ends_with(special.as_str()))
        );
        assert_eq!(
            commands(&format!("-{quoted}")),
            matching(&|text| !text.contains(special.as_str()))
        );
        for key in ["host", "branch", "dir"] {
            assert_eq!(commands(&format!("{key}:{quoted}")), [special.as_str()], "{key}:{quoted}");
        }
        assert_eq!(commands(&format!("dir:\"/\"{quoted}")), [special.as_str()]);
        assert!(commands(&format!("host:{quoted}*")).contains(special));
    }
}

#[test]
fn hostile_queries_run() {
    let (_dir, store) = store(true);
    for text in [
        "a ".repeat(3000),
        "abc ".repeat(3000),
        "-abcd ".repeat(3000),
        "x".repeat(1999),
        format!("out:{}", "abc,".repeat(3000)),
        format!("exit:{}", "1,>5,".repeat(3000)),
        format!("dir:{}", "a*/b?,/x/**/y*,".repeat(3000)),
        format!("a{}b", "*?".repeat(900)),
        "\" AND NOT (".into(),
        "NEAR(a b) command:x {a}".into(),
    ] {
        store.search(&parse(&text, &context()).query).unwrap();
    }
}

#[test]
fn many_different_directories() {
    let (_dir, mut store) = temp_store();
    let batch: Vec<_> =
        (0..4500).map(|n| new(record("ls", &format!("/d{n:04}/x"), Some(0), n))).collect();
    store.insert_batch(&batch).unwrap();
    assert_eq!(store.count_matching(&typed("dir:d*/x")).unwrap(), 4500);
    assert_eq!(store.count_matching(&typed("dir:d44*/")).unwrap(), 100);
}

/// Commands with the scopes they ran in.
fn scoped_store(dir: &Path) -> Store {
    let level = |kind, user: &str, host: &str, address: &str, via: &[&str]| {
        let some = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
        let target = ScopeTarget {
            user: some(user),
            host: some(host),
            address: some(address),
            via: via.iter().map(|host| host.to_string()).collect(),
            context: some("prod").filter(|_| kind == ScopeKind::Kube),
            ..Default::default()
        };
        ScopeLevel::new(kind, &target)
    };
    let nix = || level(ScopeKind::Nix, "", "", "", &[]);
    let jump = || level(ScopeKind::Ssh, "deploy", "jump-1", "10.0.0.1", &["me@Bastion.lan:22"]);
    let worker = || level(ScopeKind::Ssh, "", "worker-1.lan", "", &[]);
    let sudo = |user| level(ScopeKind::Sudo, user, "", "", &[]);
    let kube = || level(ScopeKind::Kube, "", "", "", &[]);
    let chains = [
        vec![],
        vec![nix()],
        vec![nix(), jump()],
        vec![nix(), jump(), worker()],
        vec![jump(), sudo("root"), nix()],
        vec![worker(), kube()],
        vec![sudo("postgres")],
    ];
    let mut store = Store::open(&dir.join("h.db")).unwrap();
    for (n, chain) in chains.into_iter().enumerate() {
        let mut record = record("id", "/", Some(0), n as u64 + 1);
        record.scopes = chain.into();
        store.insert(&new(record.clone())).unwrap();
        let id = store.conn.last_insert_rowid();
        assert_eq!(store.summary(id).unwrap().unwrap().scopes, record.scopes);
    }
    store
}

#[test]
fn scopes() {
    let dir = tempfile::tempdir().unwrap();
    let store = scoped_store(dir.path());
    let find = |text| find(&store, text);
    assert_eq!(find("in:ssh"), [3, 4, 5, 6]);
    assert_eq!(find("in:NIX"), [2, 3, 4, 5]);
    assert_eq!(find("in:nix in:kube"), [2, 3, 4, 5, 6]);
    assert_eq!(find("in:sudo,kube"), [5, 6, 7]);
    assert_eq!(find("-in:nix"), [1, 6, 7]);
    assert_eq!(find("in:ssh -in:nix,kube"), [] as [i64; 0]);
    assert_eq!(find("in:docker"), [] as [i64; 0]);
    assert_eq!(find("in:*"), [1, 2, 3, 4, 5, 6, 7]);

    // Hosts on the way, but not the one at the end of it.
    assert_eq!(find("via:jump-1"), [4]);
    assert_eq!(find("via:10.0.0.*"), [4]);
    assert_eq!(find("via:bastion"), [3, 4, 5]);
    assert_eq!(find("via:bastion.lan"), [3, 4, 5]);
    assert_eq!(find("via:worker-1"), [6]);
    assert_eq!(find("via:jump-?,worker-*"), [4, 6]);
    assert_eq!(find("-via:jump-*"), [1, 2, 3, 5, 6, 7]);

    // The innermost user, if that is known.
    assert_eq!(find("as:root"), [5]);
    assert_eq!(find("as:deploy"), [3]);
    assert_eq!(find("as:root,post*"), [5, 7]);
    assert_eq!(find("-as:root in:ssh"), [3, 4, 6]);
    assert_eq!(find("in:nix via:jump-1 -as:root"), [4]);
}

#[test]
fn unknown_scopes_are_explained() {
    let parsed = parse("in:mars,ssh", &context());
    assert_eq!(parsed.query.scope.include, [ScopeKind::Ssh]);
    assert!(parsed.diagnostics[0].message.contains("nix, kube"), "{:?}", parsed.diagnostics);
    assert_eq!(parse("-in:*", &context()).diagnostics.len(), 1);
    let query = parse("in:ssh via:a* -as:root", &context()).query;
    let words = query.describe(|_| String::new());
    assert_eq!(
        words,
        [
            "scope is ssh",
            "connected through host matching a*",
            "not: user of the scope matches root"
        ]
    );
}

/// Turn a new database into one of an earlier version.
fn downgrade(store: Store, version: usize) {
    let mut sql = String::from(
        "DROP INDEX commands_flags; ALTER TABLE commands DROP COLUMN flags; \
         DROP TRIGGER scope_chains_delete; DROP INDEX commands_scope_chain; ALTER TABLE commands \
         DROP COLUMN scope_chain; DROP TABLE scope_chains;",
    );
    for migration in &crate::store::MIGRATIONS[2..version] {
        sql.push_str(migration);
    }
    sql.push_str(&format!("PRAGMA user_version = {version};"));
    store.conn.execute_batch(&sql).unwrap();
}

fn chain_count(store: &Store) -> i64 {
    store.conn.query_row("SELECT COUNT(*) FROM scope_chains", [], |row| row.get(0)).unwrap()
}

/// The second version of the schema had no scopes.
#[test]
fn scopes_are_added_to_old_databases() {
    let dir = tempfile::tempdir().unwrap();
    let store = scoped_store(dir.path());
    let path = store.path().to_owned();
    downgrade(store, 2);

    // Reading works before anybody migrated it, and goes on after that.
    let reader = Store::open_read_only(&path).unwrap();
    let check = |store: &Store| {
        assert_eq!(find(store, "id"), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(find(store, "in:ssh"), [] as [i64; 0]);
        assert_eq!(find(store, "-in:ssh -via:x -as:y"), [1, 2, 3, 4, 5, 6, 7]);
        assert!(store.get(3).unwrap().unwrap().summary.scopes.is_empty());
        assert_eq!(store.get(3).unwrap().unwrap().output, "out of id\n");
        assert_eq!(store.previous_run(3).unwrap().unwrap().id, 2);
    };
    check(&reader);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.conn_user_version(), SCHEMA_VERSION);
    check(&store);
    check(&reader);

    let mut record = record("id", "/", Some(0), 100);
    record.scopes = [ScopeLevel::new(ScopeKind::Ssh, &ScopeTarget::default())].into();
    let id = store.insert(&new(record)).unwrap();
    assert_eq!(find(&store, "in:ssh"), [id]);
    assert_eq!(find(&reader, "in:ssh"), [id]);
}

/// The third version had them in every command.
#[test]
fn scopes_move_to_a_table_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let store = scoped_store(dir.path());
    let path = store.path().to_owned();
    let summaries = |store: &Store| -> Vec<_> {
        (1..=9).map(|id| store.get(id).unwrap().map(|command| command.summary)).collect()
    };
    let before = summaries(&store);
    downgrade(store, 3);

    let conn = rusqlite::Connection::open(&path).unwrap();
    for (id, command) in before.iter().enumerate() {
        let Some(command) = command else { continue };
        let scopes: Vec<_> = command.scopes.iter().map(crate::scope_to_json).collect();
        let scopes = (!scopes.is_empty()).then(|| serde_json::to_string(&scopes).unwrap());
        let sql = "UPDATE commands SET scopes = ?1 WHERE id = ?2";
        conn.execute(sql, rusqlite::params![scopes, id as i64 + 1]).unwrap();
    }
    // One more with the same scopes, and one with far too much.
    let copy = |id: i64, scopes: &str| {
        let sql = format!(
            "INSERT INTO commands (id, session_id, block_id, command, started_at, duration_ms, \
             scopes) SELECT {id}, 's', 1, 'copy', 1000 * {id}, 1, {scopes} FROM commands WHERE id = 3"
        );
        conn.execute(&sql, []).unwrap();
    };
    copy(8, "scopes");
    let host = "h".repeat(4000);
    copy(9, &format!(r#"'[{{"kind":"ssh","host":"{host}"}},{{"kind":"sudo","user":"root"}}]'"#));
    drop(conn);

    // It has no scopes before it is migrated.
    let reader = Store::open_read_only(&path).unwrap();
    assert_eq!(find(&reader, "in:ssh"), [] as [i64; 0]);
    assert!(reader.get(3).unwrap().unwrap().summary.scopes.is_empty());

    let mut store = Store::open(&path).unwrap();
    for store in [&reader, &store] {
        assert_eq!(summaries(store)[..7], before[..7]);
        assert_eq!(
            summaries(store)[7].as_ref().unwrap().scopes,
            before[2].as_ref().unwrap().scopes
        );
        assert_eq!(find(store, "in:ssh"), [3, 4, 5, 6, 8, 9]);
        assert_eq!(find(store, "copy"), [8, 9]);
        let long = store.get(9).unwrap().unwrap().summary.scopes;
        assert_eq!(long.len(), 2);
        assert!(long[0].host.as_ref().unwrap().starts_with("hhh"));
    }
    assert_eq!(chain_count(&store), 7);

    // The last command takes its chain along.
    store.delete(8).unwrap();
    assert_eq!(chain_count(&store), 7);
    store.delete(3).unwrap();
    assert_eq!(chain_count(&store), 6);
    store.purge(None).unwrap();
    assert_eq!(chain_count(&store), 0);
}

/// Commands with the ids 1 to 4: none, in production, confirmed there, and without a question.
fn flagged_store(dir: &std::path::Path) -> Store {
    let mut store = Store::open(&dir.join("history.db")).unwrap();
    for (time, (is_production, is_confirmed, is_unguarded)) in
        [(false, false, false), (true, false, false), (true, true, false), (true, false, true)]
            .into_iter()
            .enumerate()
    {
        let mut record = record("rm -rf x", "/", Some(0), time as u64);
        record.flags =
            CommandFlags { is_production, is_confirmed, is_unguarded, is_uncertain: is_unguarded };
        store.insert(&new(record)).unwrap();
    }
    store
}

#[test]
fn commands_in_production() {
    let dir = tempfile::tempdir().unwrap();
    let store = flagged_store(dir.path());
    for (search, expected) in [
        ("is:prod", &[2, 3, 4][..]),
        ("is:production", &[2, 3, 4]),
        ("-is:prod", &[1]),
        ("is:confirmed", &[3]),
        ("is:confirmed,unguarded", &[3, 4]),
        ("is:prod -is:confirmed", &[2, 4]),
        ("is:unguarded", &[4]),
        ("is:uncertain", &[4]),
        ("rm is:prod exit:ok", &[2, 3, 4]),
    ] {
        assert_eq!(find(&store, search), expected, "{search}");
    }
    let flags = store.get(3).unwrap().unwrap().summary.flags;
    assert!(flags.is_production && flags.is_confirmed && !flags.is_unguarded);
    assert_eq!(parse("is:x", &Context::default()).diagnostics.len(), 1);
}

#[test]
fn flags_are_added_to_old_databases() {
    let dir = tempfile::tempdir().unwrap();
    let store = flagged_store(dir.path());
    let path = store.path().to_owned();
    store
        .conn
        .execute_batch(
            "DROP INDEX commands_flags; ALTER TABLE commands DROP COLUMN flags; PRAGMA \
             user_version = 4;",
        )
        .unwrap();
    drop(store);

    let reader = Store::open_read_only(&path).unwrap();
    let check = |store: &Store| {
        assert_eq!(find(store, "rm"), [1, 2, 3, 4]);
        assert_eq!(find(store, "is:prod"), [] as [i64; 0]);
        assert_eq!(find(store, "-is:prod"), [1, 2, 3, 4]);
        assert_eq!(store.get(3).unwrap().unwrap().summary.flags, CommandFlags::default());
        assert_eq!(store.get(3).unwrap().unwrap().output, "out of rm -rf x\n");
    };
    check(&reader);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.conn_user_version(), SCHEMA_VERSION);
    check(&store);
    check(&reader);

    let mut record = record("reboot", "/", Some(0), 100);
    record.flags.is_production = true;
    let id = store.insert(&new(record)).unwrap();
    assert_eq!(find(&reader, "is:prod"), [id]);
}

/// Without reading all commands.
#[test]
fn scopes_use_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let store = scoped_store(dir.path());
    for (sql, index) in [
        (
            "SELECT id FROM commands WHERE scope_chain = 1 ORDER BY started_at DESC, id DESC",
            "commands_scope_chain",
        ),
        ("SELECT 1 FROM commands WHERE scope_chain = 1", "commands_scope_chain"),
        ("SELECT id FROM scope_chains WHERE hash = 1 AND chain = 'x'", "scope_chains_hash"),
    ] {
        let mut plan = store.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan: Vec<String> = plan
            .query_map([], |row| row.get("detail"))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert!(plan.iter().any(|step| step.contains(index)), "{sql}: {plan:?}");
    }
}

/// Any program can open scopes with long texts in every fact.
#[test]
fn forged_scopes_take_little_space() {
    let long = |n: usize| Some(format!("{n}\"é{}", "x".repeat(230)));
    let level = |n: usize| {
        let target = ScopeTarget {
            label: long(n),
            user: long(n),
            host: long(n),
            address: long(n),
            via: vec![long(n).unwrap(); 8],
            context: long(n),
            namespace: long(n),
            ..Default::default()
        };
        ScopeLevel::new(ScopeKind::ALL[n % ScopeKind::ALL.len()], &target)
    };
    let deep: Arc<[ScopeLevel]> = (0..15).map(level).collect();
    let size = |scopes: Arc<[ScopeLevel]>| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        let mut store = Store::open(&path).unwrap();
        let commands = |range: std::ops::Range<u64>| -> Vec<_> {
            let command = |n| {
                let record = CommandRecord { scopes: scopes.clone(), ..record("a", "/", None, n) };
                NewCommand { git: None, ..new(record) }
            };
            range.map(command).collect()
        };
        for start in (0..2000).step_by(100) {
            store.insert_batch(&commands(start..start + 100)).unwrap();
        }
        store.shrink().unwrap();
        let stored = store.get(1).unwrap().unwrap().summary.scopes;
        assert_eq!(chain_count(&store), i64::from(!scopes.is_empty()));
        (std::fs::metadata(&path).unwrap().len(), stored)
    };
    let (without, _) = size(Default::default());
    let (with, stored) = size(deep.clone());
    assert!(with < without + 128 * 1024, "{with} {without}");

    // Where that was is still there.
    let kinds = |scopes: &[ScopeLevel]| scopes.iter().map(|level| level.kind).collect::<Vec<_>>();
    assert_eq!(kinds(&stored), kinds(&deep));
    for (n, level) in stored.iter().enumerate() {
        assert!(level.host.as_ref().unwrap().starts_with(&format!("{n}\"é")), "{level:?}");
    }
    for count in 1..=15 {
        let chain = crate::scopes::encode(&deep[..count]).unwrap();
        assert!(chain.len() <= crate::scopes::MAX_CHAIN_BYTES, "{count}: {}", chain.len());
        assert_eq!(crate::scopes::decode(&chain).len(), count);
    }
    // Hosts go last.
    let mut one = level(0);
    one.host = Some("prod-1.example.org".into());
    let stored = crate::scopes::decode(&crate::scopes::encode(&[one]).unwrap());
    assert_eq!(stored[0].host.as_deref(), Some("prod-1.example.org"));

    // They count while they wait to be written.
    assert!(crate::scopes::size(&deep) > 15 * 14 * 230);
}

/// Searching does not take longer with a chain per command.
#[test]
fn many_different_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("h.db")).unwrap();
    let command = |n: u64| {
        let target = ScopeTarget { host: Some(format!("host-{n}")), ..Default::default() };
        let scopes = [ScopeLevel::new(ScopeKind::Ssh, &target)].into();
        new(CommandRecord { scopes, ..record("a", "/", Some(0), n) })
    };
    let commands: Vec<_> = (1..=10_000).map(command).collect();
    store.insert_batch(&commands).unwrap();
    for (text, count) in [("in:ssh", 10_000), ("-in:ssh", 0), ("in:nix", 0), ("-in:nix", 10_000)] {
        let query = parse(text, &context()).query;
        let start = std::time::Instant::now();
        assert_eq!(store.count_matching(&query).unwrap(), count, "{text}");
        assert!(start.elapsed() < Duration::from_secs(5), "{text}: {:?}", start.elapsed());
    }
}
