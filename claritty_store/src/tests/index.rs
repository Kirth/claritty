//! The index over the output: migration, interruptions, deletions.

use rusqlite::Connection;

use super::*;

/// A database as the first version of the schema left it.
fn old_database(path: &Path, rows: u64) {
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL").unwrap();
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(())).unwrap();
    conn.execute_batch(crate::store::COMMANDS).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    for n in 1..=rows {
        conn.execute(
            "INSERT INTO commands (session_id, block_id, command, started_at, duration_ms, output, \
             total_lines) VALUES ('old', ?1, ?2, ?3, 5, ?4, 1)",
            rusqlite::params![n, format!("old {n}"), n * 1000, format!("result {n:04} of old\n")],
        )
        .unwrap();
    }
}

fn found(store: &Store, text: &str) -> usize {
    store.query(&typed(text)).unwrap().len()
}

/// Check the index against the output in the table. It has to be complete.
fn check_integrity(store: &Store) {
    store
        .conn
        .execute("INSERT INTO output_fts (output_fts, rank) VALUES ('integrity-check', 1)", [])
        .unwrap();
}

fn index_all(store: &mut Store) {
    while store.index_outputs().unwrap() {}
}

/// Trigrams in the index.
fn terms(store: &Store) -> i64 {
    store
        .conn
        .execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp.vocab USING fts5vocab(main, output_fts, row)",
        )
        .unwrap();
    store.conn.query_row("SELECT COUNT(*) FROM temp.vocab", [], |row| row.get(0)).unwrap()
}

#[test]
fn old_databases_are_migrated_and_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    old_database(&path, 1000);

    // Reading works before anybody migrated it.
    let reader = Store::open_read_only(&path).unwrap();
    assert_eq!(reader.output_index().unwrap(), OutputIndex::Off);
    assert_eq!((found(&reader, "\"old 1000\""), found(&reader, "out:0999")), (1, 1));

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.conn_user_version(), SCHEMA_VERSION);
    assert_eq!(store.output_index().unwrap(), OutputIndex::Building { percent: 0 });
    assert_eq!(reader.output_index().unwrap(), OutputIndex::Building { percent: 0 });
    assert_eq!(found(&store, "out:result"), 0);
    let note = store.search(&typed("out:result")).unwrap().note;
    assert_eq!(note, Some(SearchNote::Indexing { percent: 0 }));
    // What is not in the index yet is read.
    assert_eq!(found(&store, "-out:result"), 0);
    assert_eq!(found(&store, "-out:0999"), 999);

    // New commands are found right away, then the newest old ones.
    store.insert(&new(record("fresh", "/", Some(0), 5000))).unwrap();
    assert_eq!(found(&store, "out:\"out of fresh\""), 1);
    assert!(store.index_outputs().unwrap());
    assert_eq!((found(&store, "out:1000"), found(&store, "out:0001")), (1, 0));
    let OutputIndex::Building { percent } = store.output_index().unwrap() else { panic!() };
    assert!((1..99).contains(&percent), "{percent}");

    // Interrupted, and continued by another process.
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let mut batches = 1;
    while store.index_outputs().unwrap() {
        batches += 1;
    }
    assert!((3..6).contains(&batches), "{batches}");
    assert_eq!(store.output_index().unwrap(), OutputIndex::Ready);
    assert_eq!(found(&reader, "out:result"), 1000);
    assert_eq!(found(&reader, "out:0001"), 1);
    assert_eq!(reader.search(&typed("out:0001")).unwrap().note, None);
    check_integrity(&store);
}

#[test]
fn deletions_reach_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    old_database(&path, 600);
    let mut store = Store::open(&path).unwrap();
    assert!(store.index_outputs().unwrap());

    // Some of them are in the index already, others are not.
    let id = |store: &Store, text: &str| store.query(&typed(text)).unwrap()[0].id;
    let (indexed, not_indexed) = (id(&store, "\"old 600\""), id(&store, "\"old 5\"$"));
    assert!(store.delete(indexed).unwrap() && store.delete(not_indexed).unwrap());
    assert_eq!(found(&store, "out:0600"), 0);
    // Ends in the middle of what is indexed.
    assert_eq!(store.purge(Some(t(400))).unwrap(), 398);
    index_all(&mut store);
    assert_eq!(found(&store, "out:result"), 200);
    check_integrity(&store);

    // A few are removed from the index.
    assert_eq!(store.apply_retention(None, Some(190), t(1000)).unwrap(), 10);
    assert_eq!(store.output_index().unwrap(), OutputIndex::Ready);
    assert_eq!(found(&store, "out:result"), 190);
    check_integrity(&store);
    // For many it starts over.
    assert_eq!(store.apply_retention(None, Some(50), t(1000)).unwrap(), 140);
    assert!(matches!(store.output_index().unwrap(), OutputIndex::Building { .. }));
    index_all(&mut store);
    assert_eq!(found(&store, "out:result"), 50);
    check_integrity(&store);
    assert_eq!(store.apply_retention(Some(Duration::from_secs(20)), None, t(600)).unwrap(), 30);
    index_all(&mut store);
    assert_eq!(found(&store, "out:result"), 20);
    check_integrity(&store);

    // Nothing is left behind, not even marked as deleted.
    let mut secret = record("x", "/", Some(0), 9999);
    secret.output.text = "qzjx".into();
    let before = terms(&store);
    let id = store.insert(&new(secret)).unwrap();
    assert_eq!(terms(&store), before + 2);
    store.delete(id).unwrap();
    assert_eq!(terms(&store), before);

    store.purge(None).unwrap();
    assert_eq!(terms(&store), 0);
    assert_eq!(store.output_index().unwrap(), OutputIndex::Ready);
    store.insert(&new(record("again", "/", Some(0), 1))).unwrap();
    assert_eq!(found(&store, "out:again"), 1);
    check_integrity(&store);
}

#[test]
fn index_can_be_turned_off_and_on() {
    let (_dir, mut store) = temp_store();
    for n in 0..5 {
        store.insert(&new(record(&format!("cmd {n}"), "/", Some(0), n))).unwrap();
    }
    store.set_output_index(true).unwrap();
    assert_eq!(store.output_index().unwrap(), OutputIndex::Ready);

    store.set_output_index(false).unwrap();
    assert_eq!((store.output_index().unwrap(), terms(&store)), (OutputIndex::Off, 0));
    assert!(!store.index_outputs().unwrap());
    let id = store.insert(&new(record("cmd 5", "/", Some(0), 5))).unwrap();
    store.insert(&new(record("cmd 6", "/", Some(0), 6))).unwrap();
    store.delete(id).unwrap();
    assert_eq!(terms(&store), 0);
    assert_eq!(found(&store, "out:\"of cmd\""), 6);

    // Stays off when everything is deleted.
    store.set_output_index(true).unwrap();
    assert_eq!(store.output_index().unwrap(), OutputIndex::Building { percent: 0 });
    assert_eq!(found(&store, "out:\"of cmd\""), 0);
    index_all(&mut store);
    assert_eq!(found(&store, "out:\"of cmd\""), 6);
    check_integrity(&store);
    store.set_output_index(false).unwrap();
    store.purge(None).unwrap();
    assert_eq!(store.output_index().unwrap(), OutputIndex::Off);
}

#[test]
fn scans_are_limited() {
    let (_dir, mut store) = temp_store();
    store.set_output_index(false).unwrap();
    let batch: Vec<_> = (0..2500).map(|n| new(record("cmd", "/", Some(0), n))).collect();
    store.insert_batch(&batch).unwrap();
    let mut other = record("other", "/x", Some(0), 1);
    other.output.text = "needle".into();
    store.insert(&new(other)).unwrap();

    assert_eq!(found(&store, "out:\"out of\""), 2000);
    assert_eq!(found(&store, "out:needle"), 0);
    // Filters come first.
    assert_eq!(found(&store, "out:needle dir:x"), 1);
    assert_eq!(found(&store, "out:needle -cmd"), 1);
}

#[test]
fn recorder_indexes_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    old_database(&path, 2000);
    let config = StoreConfig { max_age: None, ..config_in(dir.path()) };

    // Stopping does not wait for all of it, and nothing is lost.
    let recorder = Recorder::start(&config).unwrap();
    recorder.handle().record(new(record("fresh", "/", Some(0), 5000)));
    recorder.shutdown();
    let store = Store::open_read_only(&path).unwrap();
    assert_eq!(found(&store, "out:fresh"), 1);
    assert!(matches!(store.output_index().unwrap(), OutputIndex::Building { .. }));

    let recorder = Recorder::start(&config).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while store.output_index().unwrap() != OutputIndex::Ready {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    recorder.shutdown();
    assert_eq!(found(&store, "out:result"), 2000);
    check_integrity(&Store::open(&path).unwrap());

    // Turned off in the configuration.
    let config = StoreConfig { index_output: false, ..config };
    Recorder::start(&config).unwrap().shutdown();
    assert_eq!(store.output_index().unwrap(), OutputIndex::Off);
}

#[test]
fn deleted_space_is_returned() {
    let (_dir, mut store) = temp_store();
    let batch: Vec<_> = (0..2000).map(|n| new(record("some command", "/", Some(0), n))).collect();
    store.insert_batch(&batch).unwrap();
    let pages = |store: &Store, pragma: &str| -> i64 {
        store.conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0)).unwrap()
    };
    let before = pages(&store, "page_count");
    store.purge(Some(t(1900))).unwrap();
    assert_eq!(pages(&store, "freelist_count"), 0);
    assert!(pages(&store, "page_count") < before);
}

#[test]
fn recorder_deletes_many_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    old_database(&path, 3000);
    let config = StoreConfig { max_age: None, max_rows: Some(100), ..config_in(dir.path()) };
    let recorder = Recorder::start(&config).unwrap();
    let store = Store::open_read_only(&path).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while store.count().unwrap() > 100 || store.output_index().unwrap() != OutputIndex::Ready {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    recorder.shutdown();
    assert_eq!(found(&store, "out:result"), 100);
    check_integrity(&Store::open(&path).unwrap());
}

#[test]
fn index_has_only_what_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Recorder::start(&config_in(dir.path())).unwrap();
    let mut secret = record("deploy", "/", Some(0), 1);
    secret.output.text = "password=hunter2\n".into();
    recorder.handle().record(new(secret));
    recorder.shutdown();
    let store = Store::open(&dir.path().join("history.db")).unwrap();
    assert_eq!(found(&store, "out:password"), 1);
    assert_eq!(found(&store, "out:hunter2"), 0);
    terms(&store);
    let secret: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM temp.vocab WHERE term = 'hun'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(secret, 0);
}
