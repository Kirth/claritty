//! Searches on commands with known answers, for everything in the search language.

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

    assert_eq!(find("took:>30s"), [3, 4, 5]);
    assert_eq!(find("took:<1s"), [2, 7, 9]);
    assert_eq!(find("took:>=90s"), [4]);
    assert_eq!(find("took:<=1000ms"), [2, 6, 7, 9]);
    assert_eq!(find("took:<1s,>1m"), [2, 4, 7, 9]);
    assert_eq!(find("-took:<1s -took:>30s"), [1, 6, 8]);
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
