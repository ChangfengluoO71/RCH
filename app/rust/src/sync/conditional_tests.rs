use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Barrier, Mutex},
    thread,
    time::Duration,
};
type FaultHook = (
    Fault,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[derive(Default)]
struct Store {
    url: String,
    files: HashMap<String, Vec<u8>>,
    writes: Vec<String>,
    methods: Vec<String>,
    attempts: usize,
    fault: Option<FaultHook>,
}
fn server(ignore: &str) -> (WebDavClient, Arc<Mutex<Store>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let store = Arc::new(Mutex::new(Store {
        url: url.clone(),
        ..Store::default()
    }));
    let shared = store.clone();
    let ignore = ignore.to_owned();
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        while Arc::strong_count(&shared) > 1 {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let half = matches!(shared.lock().unwrap().fault, Some((Fault::HalfEntity, ..)));
            let mut reader = BufReader::with_capacity(if half { 1 } else { 8192 }, &stream);
            let mut lines = reader.by_ref().lines().map(Result::unwrap);
            let start = lines.next().unwrap();
            let mut parts = start.split_whitespace();
            let method = parts.next().unwrap();
            let path = parts.next().unwrap().to_string();
            let headers: HashMap<_, _> = lines
                .take_while(|l| !l.is_empty())
                .map(|l| {
                    let (k, v) = l.split_once(':').unwrap();
                    (k.to_lowercase(), v.trim().to_string())
                })
                .collect();
            let mut body = vec![
                0;
                headers
                    .get("content-length")
                    .map_or(0, |s| s.parse().unwrap())
            ];
            if half && method == "PUT" && path.starts_with("/sync/state/") {
                let n = body.len() / 2;
                assert!(n > 0);
                reader.read_exact(&mut body[..n]).unwrap();
                let (_, notify, _) = shared.lock().unwrap().fault.take().unwrap();
                notify.send(()).unwrap();
                continue;
            }
            reader.read_exact(&mut body).unwrap();
            let manifest = path == "/sync/manifest.json";
            let mut db = shared.lock().unwrap();
            db.methods.push(method.to_owned());
            let mut output = Vec::new();
            let tag = db
                .files
                .get(&path)
                .map(|b| format!("\"{}\"", state::entity_hash(b)));
            let status = match method {
                "MKCOL" => 201,
                "DELETE" => {
                    db.files.remove(&path);
                    204
                }
                "GET" => {
                    if let Some(b) = db.files.get(&path) {
                        output = b.clone();
                        200
                    } else {
                        404
                    }
                }
                "PROPFIND" => {
                    output = b"<multistatus xmlns='DAV:'/>".to_vec();
                    207
                }
                "PUT" if path.starts_with("/sync/devices/") => {
                    db.files.insert(path, body);
                    201
                }
                "PUT"
                    if path.ends_with("manifest.json")
                        && (ignore == "conflict" || (ignore == "retry" && db.attempts == 0)) =>
                {
                    db.attempts += 1;
                    412
                }
                "PUT" => {
                    let create = headers.get("if-none-match").is_some_and(|v| v == "*");
                    if (create && tag.is_some() && ignore != "create")
                        || (!create
                            && ignore != "match"
                            && (tag.is_none() || headers.get("if-match") != tag.as_ref()))
                    {
                        412
                    } else {
                        db.writes.push(path.clone());
                        db.files.insert(path, body);
                        201
                    }
                }
                _ => 405,
            };
            if manifest && method == "PUT" && status == 201 {
                if let Some((fault, notify, wait)) = db.fault.take() {
                    drop(db);
                    notify.send(()).unwrap();
                    if fault == Fault::Kill {
                        let _ = wait.recv_timeout(Duration::from_secs(30));
                    }
                    continue;
                }
            }
            let tag = if ignore == "duplicate" {
                "\"a\"\r\nETag: \"b\"".into()
            } else if ignore == "invalid" {
                "*".into()
            } else if ignore == "weak" {
                "W/\"weak\"".to_string()
            } else {
                tag.unwrap_or_default()
            };
            write!(stream,"HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\nETag: {tag}\r\n\r\n",output.len()).unwrap();
            stream.write_all(&output).unwrap();
        }
    });
    (WebDavClient::new(&url, "", "").unwrap().0, store)
}
#[test]
fn ignored_conditions_stop_before_state_writes() {
    for mode in ["create", "match", "weak", "duplicate", "invalid"] {
        let (client, store) = server(mode);
        assert!(download_state(&client, "sync").is_err());
        let db = store.lock().unwrap();
        assert!(db.files.is_empty());
        assert!(db.writes.iter().all(|p| p.starts_with("/sync/rch-probe-")));
    }
}
#[test]
fn two_writers_create_then_update_one_wins() {
    let (client, store) = server("");
    for rev in 1..=2 {
        let barrier = Arc::new(Barrier::new(2));
        let jobs: Vec<_> = (0..2)
            .map(|id| {
                let barrier = barrier.clone();
                let url = store.lock().unwrap().url.clone();
                let client = WebDavClient::new(&url, "", "").unwrap().0;
                thread::spawn(move || {
                    let result = download_state(&client, "sync");
                    barrier.wait();
                    let (remote, tag) = result.unwrap();
                    assert_eq!(remote.map(|(m, _)| m.revision).unwrap_or(0), rev - 1);
                    let mut m = Manifest::new("lib", rev);
                    let path = format!("state/tags-{rev}-{id:032x}.jsonl");
                    m.files.insert("tags".into(), path.clone());
                    let files = HashMap::from([("tags".into(), vec![id])]);
                    match upload_state(&client, "sync", &m, &files, tag.as_deref()) {
                        Ok(()) => Some((path, id)),
                        Err(e) => {
                            assert!(e.to_string().contains("revision 冲突"));
                            None
                        }
                    }
                })
            })
            .collect();
        let winners: Vec<_> = jobs.into_iter().filter_map(|j| j.join().unwrap()).collect();
        assert_eq!(winners.len(), 1);
        let (m, files) = download_state(&client, "sync").unwrap().0.unwrap();
        assert_eq!(m.files["tags"], winners[0].0);
        assert_eq!(files["tags"], vec![winners[0].1]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .writes
                .iter()
                .filter(|p| p.ends_with("manifest.json"))
                .count(),
            rev as usize
        );
    }
}
#[test]
fn dropping_preview_only_reads_selected_files() {
    use crate::sync::{merge::SyncEntry, preview};
    let (client, store) = server("");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::init_tables(&conn).unwrap();
    conn.execute_batch("PRAGMA query_only=ON").unwrap();
    let mut m = Manifest::new("lib", 2);
    m.history.push("state/tags-1.jsonl".into());
    m.files.insert("tags".into(), "state/tags-2.jsonl".into());
    let mut db = store.lock().unwrap();
    db.files.insert(
        "/sync/manifest.json".into(),
        serde_json::to_vec(&m).unwrap(),
    );
    let old = SyncEntry::live("a", 1, serde_json::json!(1));
    let tomb = SyncEntry::tombstone("a", 2, serde_json::json!(1));
    db.files.insert(
        "/sync/state/tags-1.jsonl".into(),
        serde_json::to_vec(&old).unwrap(),
    );
    db.files.insert(
        "/sync/state/tags-2.jsonl".into(),
        serde_json::to_vec(&tomb).unwrap(),
    );
    let original = db.files.clone();
    drop(db);
    let result = preview::preview_history(&client, "sync", &conn, "tags", 1).unwrap();
    assert_eq!(result.differences.len(), 1);
    drop(result);
    let db = store.lock().unwrap();
    assert_eq!(db.files, original);
    assert_eq!(db.methods, vec!["GET"; 3]);
}
fn seeded() -> (rusqlite::Connection, Manifest, Vec<u8>) {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::init_tables(&conn).unwrap();
    let mut m = Manifest::new("lib", 1);
    m.files.insert("tags".into(), "state/tags-1.jsonl".into());
    let entry = crate::sync::merge::SyncEntry::live(
        "a",
        10,
        serde_json::json!({"id":"a","name":"remote","createdAt":1}),
    );
    (conn, m, serde_json::to_vec(&entry).unwrap())
}
#[test]
fn exhausted_conflicts_never_apply_remote_rows() {
    let (client, store) = server("conflict");
    let (mut conn, m, row) = seeded();
    let mut db = store.lock().unwrap();
    db.files.insert(
        "/sync/manifest.json".into(),
        serde_json::to_vec(&m).unwrap(),
    );
    db.files.insert("/sync/state/tags-1.jsonl".into(), row);
    drop(db);
    let err = crate::sync::sync_with_webdav(&mut conn, &client, "sync", "test")
        .err()
        .unwrap();
    assert!(err.to_string().contains("重试次数过多"), "{err:#}");
    assert_eq!(store.lock().unwrap().attempts, 3);
    assert_eq!(
        conn.query_row(
            "SELECT (SELECT count(*) FROM tags)+(SELECT count(*) FROM sync_base)",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn local_edit_during_upload_blocks_finalize() {
    use crate::sync::{actor, finalize_sync, prepare_sync};
    for edited in [false, true] {
        let (mut conn, m, row) = seeded();
        crate::sync::base::set_meta_on(&conn, "library_id", "lib").unwrap();
        let own = actor::own_device(&conn, "test").unwrap();
        let remote = (m, HashMap::from([("tags".into(), row)]));
        let p = prepare_sync(&mut conn, "lib", &own, Some(&remote))
            .unwrap()
            .unwrap();
        if edited {
            conn.execute("INSERT INTO tags(id,name,created_at,updated_at,deleted) VALUES('a','local',1,20,0)",[]).unwrap();
        }
        let result = finalize_sync(&conn, &p, &own, &[]);
        assert_eq!(result.is_err(), edited, "{result:?}");
        assert_eq!(
            conn.query_row("SELECT name FROM tags WHERE id='a'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            if edited { "local" } else { "remote" }
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM sync_base WHERE entity_type='tags'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            if edited { 0 } else { 1 }
        );
    }
}
#[test]
fn preview_rejects_another_library_before_entity_reads() {
    let (client, store) = server("");
    let (conn, m, _) = seeded();
    crate::sync::base::set_meta_on(&conn, "library_id", "other").unwrap();
    store.lock().unwrap().files.insert(
        "/sync/manifest.json".into(),
        serde_json::to_vec(&m).unwrap(),
    );
    let err = crate::sync::preview::preview_history(&client, "sync", &conn, "tags", 1).unwrap_err();
    assert!(err.to_string().contains("身份不匹配"));
    assert_eq!(store.lock().unwrap().methods, vec!["GET"]);
}
#[test]
fn two_databases_converge_after_retry() {
    use crate::sync::sync_with_webdav;
    let (client, store) = server("retry");
    let (mut a, _, _) = seeded();
    let (mut b, _, _) = seeded();
    for (conn, id) in [(&a, "first"), (&b, "second")] {
        conn.execute(
            "INSERT INTO tags(id,name,created_at,updated_at,deleted) VALUES(?1,?1,1,10,0)",
            [id],
        )
        .unwrap();
    }
    let first = sync_with_webdav(&mut a, &client, "sync", "a").unwrap();
    assert_eq!(first.conflict_retries, 1);
    sync_with_webdav(&mut b, &client, "sync", "b").unwrap();
    sync_with_webdav(&mut a, &client, "sync", "a").unwrap();
    for conn in [a, b] {
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM tags WHERE id IN ('first','second') AND deleted=0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }
    let (m, files) = download_state(&client, "sync").unwrap().0.unwrap();
    assert!(m.revision >= 2);
    assert_eq!(
        crate::sync::parse_remote_entity(&files["tags"])
            .unwrap()
            .len(),
        2
    );
    assert_eq!(store.lock().unwrap().attempts, 1);
}
#[test]
fn invalid_library_never_binds_or_finalizes() {
    use crate::sync::{actor, base, finalize_sync, prepare_sync, resolve_library_id};
    let (mut conn, mut m, row) = seeded();
    m.library_id = " ".into();
    let remote = (m, HashMap::from([("tags".into(), row)]));
    assert!(resolve_library_id(&conn, Some(&remote)).is_err());
    assert_eq!(base::get_meta_on(&conn, base::META_LIBRARY_ID), None);
    let own = actor::own_device(&conn, "test").unwrap();
    base::set_meta_on(&conn, base::META_LIBRARY_ID, "other").unwrap();
    let prepared = prepare_sync(&mut conn, "lib", &own, None).unwrap().unwrap();
    assert!(finalize_sync(&conn, &prepared, &own, &[]).is_err());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    HalfEntity,
    LostReply,
    Kill,
}

fn baseline(conn: &rusqlite::Connection) -> (String, String, Vec<Vec<rusqlite::types::Value>>) {
    use crate::sync::base;
    let mut stmt = conn
        .prepare("SELECT * FROM sync_base ORDER BY entity_type, entity_key")
        .unwrap();
    let columns = stmt.column_count();
    let rows = stmt
        .query_map([], |row| {
            (0..columns)
                .map(|i| row.get(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    (
        base::get_meta_on(conn, base::META_LAST_REVISION).unwrap(),
        base::get_meta_on(conn, base::META_LAST_SYNC_AT).unwrap(),
        rows,
    )
}

fn check_remote(client: &WebDavClient, ids: &[&str]) -> i64 {
    let (manifest, files) = download_state(client, "sync").unwrap().0.unwrap();
    let tags = crate::sync::parse_remote_entity(&files["tags"]).unwrap();
    assert_eq!(tags.len(), ids.len());
    for &id in ids {
        assert!(!tags[id].deleted);
        assert_eq!(tags[id].data["name"], id);
    }
    manifest.revision
}

fn recover(fault: Fault) {
    use crate::sync::{base, sync_with_webdav};
    use rusqlite::Connection;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "rch-sync-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir(&dir).unwrap();
    let dir = Scratch(dir);
    let path = dir.0.join("sync.sqlite");
    let (client, store) = server("");
    let mut conn = Connection::open(&path).unwrap();
    crate::db::init_tables(&conn).unwrap();
    let insert = "INSERT INTO tags(id,name,created_at,updated_at,deleted) VALUES(?1,?1,1,10,0)";
    conn.execute(insert, ["first"]).unwrap();
    sync_with_webdav(&mut conn, &client, "sync", "test").unwrap();
    let before = baseline(&conn);
    assert!(!before.2.is_empty());
    let revision = check_remote(&client, &["first"]);
    assert_eq!(before.0, revision.to_string());
    conn.execute(insert, ["second"]).unwrap();
    let (notify, reached) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    store.lock().unwrap().fault = Some((fault, notify, wait));
    if fault == Fault::Kill {
        drop(conn);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
            .env("RCH_TEST_CHILD_DB", &path)
            .env("RCH_TEST_CHILD_URL", &store.lock().unwrap().url)
            .spawn()
            .unwrap();
        let committed = reached.recv_timeout(Duration::from_secs(20));
        let running = child.try_wait();
        let killed = child.kill();
        let status = child.wait().unwrap();
        drop(release);
        committed.unwrap();
        assert!(running.unwrap().is_none());
        killed.unwrap();
        assert!(!status.success());
    } else {
        assert!(sync_with_webdav(&mut conn, &client, "sync", "test").is_err());
        reached.try_recv().unwrap();
        drop(conn);
    }
    let mut conn = Connection::open(&path).unwrap();
    assert_eq!(baseline(&conn), before);
    let check_local = |conn: &Connection| {
        for id in ["first", "second"] {
            let name: String = conn
                .query_row(
                    "SELECT name FROM tags WHERE id=?1 AND deleted=0",
                    [id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(name, id);
        }
    };
    check_local(&conn);
    let observed = if fault == Fault::HalfEntity {
        assert_eq!(check_remote(&client, &["first"]), revision);
        revision
    } else {
        assert_eq!(check_remote(&client, &["first", "second"]), revision + 1);
        revision + 1
    };
    sync_with_webdav(&mut conn, &client, "sync", "test").unwrap();
    check_local(&conn);
    let latest = check_remote(&client, &["first", "second"]);
    assert!(latest >= observed && latest > revision);
    assert_eq!(baseline(&conn).0, latest.to_string());
    for id in ["first", "second"] {
        assert_eq!(
            base::get_base_on(&conn, "tags", id).unwrap().revision,
            latest
        );
    }
}

#[test]
fn half_entity_disconnect_recovers() {
    recover(Fault::HalfEntity);
}

#[test]
fn committed_manifest_lost_reply_recovers() {
    recover(Fault::LostReply);
}

#[test]
fn killed_sync_reopens_and_recovers() {
    if let Some(path) = std::env::var_os("RCH_TEST_CHILD_DB") {
        let url = std::env::var("RCH_TEST_CHILD_URL").unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));
        let client = WebDavClient::new(&url, "", "").unwrap().0;
        let mut conn = rusqlite::Connection::open(path).unwrap();
        crate::sync::sync_with_webdav(&mut conn, &client, "sync", "test").unwrap();
        panic!("parent should kill the child before the manifest reply");
    }
    recover(Fault::Kill);
}
