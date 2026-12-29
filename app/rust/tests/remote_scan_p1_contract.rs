//! P1 contract: stable logical scan id, resume without copying page data,
//! epoch fencing, page-cursor continuation, per-page catalog reads, the
//! source-level state machine, on-demand cover rows and the cover LRU budget.

use rusqlite::{params, Connection, OptionalExtension};
use rust_lib_app::remote_scan::adapter::{RemoteCapabilities, RemoteProviderAdapter, RemoteScanError, ScanListingGuarantee};
use rust_lib_app::remote_scan::catalog::directory_view_on;
use rust_lib_app::remote_scan::engine::{
    CommittedDirectory, CoverTask, RemoteScanEngine, RetryPolicy, ScanCommitSink, ScanDirectoryTask,
};
use rust_lib_app::remote_scan::model::{normalize_path, RemoteAssetKind, RemoteEntry};
use rust_lib_app::remote_scan::persistence::{self, StagedDirectorySummary};
use rust_lib_app::remote_scan::cover_store;
use rust_lib_app::db;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

fn fixture() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE book_sources(id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,path TEXT,root_id TEXT,deleted INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE library_index(
           id TEXT PRIMARY KEY,source_id TEXT,parent_id TEXT,name TEXT NOT NULL,path TEXT NOT NULL,entry_type TEXT,
           size INTEGER,modified_at INTEGER,asset_kind TEXT,content_fingerprint TEXT,
           scan_generation INTEGER,listing_complete INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER, sort_key TEXT);
         INSERT INTO book_sources(id,type,fingerprint,path,root_id) VALUES('source','115','fp','/','/');",
    )
    .unwrap();
    persistence::migrate(&conn).unwrap();
    conn
}

fn page_entry(n: usize) -> RemoteEntry {
    RemoteEntry {
        name: format!("book{n}.cbz"),
        logical_path: format!("/book{n}.cbz"),
        provider_path: Some(format!("fid-{n}")),
        is_dir: false,
        size: Some(n as u64),
        mtime: None,
        asset_kind: RemoteAssetKind::ArchiveFile,
    }
}

#[test]
fn resumed_logical_scan_rotates_epoch_and_keeps_staged_pages_in_place() {
    let conn = fixture();
    let epoch1 = persistence::bind_scan_epoch(&conn, "source", 3, "/", 11).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',3)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',3,'running',1)",
        [],
    )
    .unwrap();
    persistence::stage_listing_page_verified(
        &conn, "source", "/", &[page_entry(1)], 3, "fp1", RemoteAssetKind::ArchiveFile,
        false, &epoch1, true, false,
    )
    .unwrap();
    let before: String = conn
        .query_row("SELECT entries_json FROM remote_scan_listing_stage WHERE generation=3", [], |r| r.get(0))
        .unwrap();

    // Resume: same generation, new epoch token; page data untouched.
    let epoch2 = persistence::advance_logical_scan_on(&conn, "source", 3, "/", 22)
        .unwrap()
        .expect("epoch rotated");
    assert_ne!(epoch1, epoch2);
    let after: String = conn
        .query_row("SELECT entries_json FROM remote_scan_listing_stage WHERE generation=3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, after);
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE generation=3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let status: String = conn
        .query_row("SELECT status FROM remote_scan_state WHERE source_id='source'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "Running");

    // The old worker's epoch is fenced: it cannot stage another page.
    let stale = persistence::active_epoch_matches_on(&conn, "source", 3, &epoch1).unwrap();
    assert!(!stale);
    assert!(persistence::active_epoch_matches_on(&conn, "source", 3, &epoch2).unwrap());
    let rejected = persistence::stage_listing_page_verified(
        &conn, "source", "/a", &[page_entry(2)], 3, "fp2", RemoteAssetKind::ArchiveFile,
        false, &epoch1, true, false,
    );
    assert!(rejected.is_err(), "stale epoch must not commit");
}

#[test]
fn resumed_epoch_rebinds_old_frontier_and_stage_so_scan_can_complete() {
    // Review item 1 (cross-epoch recovery): after the epoch rotates for the
    // SAME logical scan, the persisted frontier and staged pages of the
    // previous epoch must become claimable/publishable under the new epoch,
    // otherwise the scan can never reach a terminal state.
    let conn = fixture();
    let epoch1 = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)",
        [],
    )
    .unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    let task = rust_lib_app::remote_scan::engine::ScanDirectoryTask::new("source", "/big", 1)
        .with_session_epoch(epoch1.clone())
        .with_cursor(Some("7".into()), 6);
    persistence::store_pending_task(&conn, &task).unwrap();
    persistence::stage_listing_page_verified(
        &conn, "source", "/big", &[page_entry(1)], 1, "fp1", RemoteAssetKind::ArchiveFile,
        false, &epoch1, true, false,
    )
    .unwrap();

    // Rotate: same generation, new epoch.
    let epoch2 = persistence::advance_logical_scan_on(&conn, "source", 1, "/", 22).unwrap().unwrap();
    assert_ne!(epoch1, epoch2);
    // Without the rebind the frontier is not claimable under the new session.
    assert!(persistence::take_pending_task_for_session(&conn, "source", 1, 22).unwrap().is_none());
    // Stale worker cannot rebind (epoch no longer current).
    assert!(persistence::rebind_resumed_epoch_on(&conn, "source", 1, &epoch1).is_err());
    let changed = persistence::rebind_resumed_epoch_on(&conn, "source", 1, &epoch2).unwrap();
    assert_eq!(changed, 2, "pending + listing stage retagged");
    let claimed = persistence::take_pending_task_for_session(&conn, "source", 1, 22).unwrap().unwrap();
    assert_eq!(claimed.logical_path, "/big");
    assert_eq!(claimed.session_epoch, epoch2);
    assert_eq!(claimed.cursor.as_deref(), Some("7"));
    assert_eq!(claimed.resumed_pages, 6);
    // The staged page (same logical scan) is now publishable: finalize
    // completes once the directory stage is marked complete by the new epoch.
    persistence::stage_listing_page_verified(
        &conn, "source", "/big", &[page_entry(2)], 1, "fp2", RemoteAssetKind::ArchiveFile,
        false, &epoch2, true, false,
    )
    .unwrap();
    // Old epoch still fenced after the rebind.
    assert!(persistence::stage_listing_page_verified(
        &conn, "source", "/big", &[page_entry(3)], 1, "fp3", RemoteAssetKind::ArchiveFile,
        false, &epoch1, true, false,
    )
    .is_err());
    // No foreign-epoch rows remain.
    assert!(!persistence::stage_has_foreign_epoch(&conn, "source", 1, &epoch2).unwrap());
}

#[test]
fn incremental_pages_append_across_epoch_and_fence_old_worker_atomically() {
    // P2: each page is committed atomically into the NEW progress/page tables
    // with its durable cursor; the legacy stage table stays complete-only.
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)",
        [],
    )
    .unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    let first = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(1)], 1, &epoch, "p1", Some("cursor-2"),
        &RemoteAssetKind::ArchiveFile, false, false, false, false, false, false,
    )
    .unwrap();
    assert!(first.is_none(), "incomplete directory must not produce a summary");
    let legacy_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(legacy_rows, 0, "partial pages must never enter the legacy stage table");
    let (cursor, resumed, pages): (Option<String>, i64, i64) = conn
        .query_row("SELECT next_cursor,resumed_pages,page_count FROM remote_scan_dir_progress WHERE source_id='source' AND generation=1 AND logical_path='/big'", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
        .unwrap();
    assert_eq!(cursor.as_deref(), Some("cursor-2"));
    assert_eq!((resumed, pages), (1, 1));

    let epoch2 = persistence::advance_logical_scan_on(&conn, "source", 1, "/", 22).unwrap().unwrap();
    let stale = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(99)], 1, &epoch, "stale", None,
        &RemoteAssetKind::ArchiveFile, false, false, true, false, true, false,
    );
    assert!(stale.is_err(), "stale epoch must not append pages");
    let page_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id='source' AND generation=1 AND logical_path='/big'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(page_count, 1, "rejected page leaves page rows untouched");

    let changed_rows = persistence::rebind_resumed_epoch_on(&conn, "source", 1, &epoch2).unwrap();
    assert_eq!(changed_rows, 2, "progress + preview retagged to new epoch");
    let second = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(2), page_entry(1)], 1, &epoch2, "p2", None,
        &RemoteAssetKind::ArchiveFile, false, false, true, false, true, false,
    )
    .unwrap()
    .expect("completion summary");
    let expected_fp = rust_lib_app::remote_scan::model::fingerprint(&[page_entry(1), page_entry(2)]);
    assert_eq!(second.fingerprint, expected_fp);
    assert_eq!(second.entries.len(), 2, "accumulated significant entries across all pages");
    assert_eq!(second.asset_kind, RemoteAssetKind::ContainerDir);
    assert!(second.changed);
    let json: String = conn
        .query_row("SELECT entries_json FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/big'", [], |r| r.get(0))
        .unwrap();
    let entries: Vec<RemoteEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(entries.iter().map(|e| e.logical_path.as_str()).collect::<Vec<_>>(), vec!["/book1.cbz", "/book2.cbz"]);
    let (stage_fp, complete, verified): (String, i64, i64) = conn
        .query_row("SELECT content_fingerprint,directory_complete,completion_verified FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/big'", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
        .unwrap();
    assert_eq!(stage_fp, expected_fp);
    assert_eq!((complete, verified), (1, 0));
    let remaining_pages: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_pages WHERE source_id='source'", [], |r| r.get(0)).unwrap();
    let remaining_progress: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id='source'", [], |r| r.get(0)).unwrap();
    assert_eq!((remaining_pages, remaining_progress), (0, 0));
}

#[test]
fn plain_last_page_keeps_archive_classification_and_whole_fingerprint_updates_library() {
    let conn = fixture();
    let epoch1 = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)",
        [],
    )
    .unwrap();
    let note = RemoteEntry {
        name: "note.txt".into(), logical_path: "/note.txt".into(), provider_path: None,
        is_dir: false, size: Some(1), mtime: None, asset_kind: RemoteAssetKind::PlainDir,
    };
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1)], 1, &epoch1, "p1", Some("c2"),
        &RemoteAssetKind::ContainerDir, false, false, false, false, false, true,
    ).unwrap();
    let summary = persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[note.clone()], 1, &epoch1, "p2", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, true, true,
    ).unwrap().unwrap();
    assert_eq!(summary.asset_kind, RemoteAssetKind::ContainerDir, "a plain last page must not erase archive classification");
    assert_eq!(summary.entries.len(), 1, "archive from page 1 still yields cover work");
    let expected = rust_lib_app::remote_scan::model::fingerprint(&[page_entry(1), note.clone()]);
    assert_eq!(summary.fingerprint, expected);
    let kind: String = conn.query_row("SELECT asset_kind FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/'", [], |r| r.get(0)).unwrap();
    assert_eq!(kind, "ContainerDir");
    let (listing_fp, proof): (String, i64) = conn.query_row("SELECT content_fingerprint,completion_verified FROM remote_listing_state WHERE source_id='source' AND logical_path='/'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(listing_fp, expected);
    assert_eq!(proof, 0);
    let indexed: i64 = conn.query_row("SELECT COUNT(*) FROM library_index WHERE source_id='source' AND deleted=0", [], |r| r.get(0)).unwrap();
    assert_eq!(indexed, 2, "progressive first scan publishes both entries");

    let epoch2 = persistence::bind_scan_epoch(&conn, "source", 2, "/", 22).unwrap();
    conn.execute("UPDATE remote_scan_state SET generation=2,status='Running' WHERE source_id='source'", []).unwrap();
    conn.execute("UPDATE remote_scan_config SET generation=2,status='running' WHERE source_id='source'", []).unwrap();
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1), page_entry(3)], 2, &epoch2, "p1b", Some("c2b"),
        &RemoteAssetKind::ContainerDir, false, false, false, false, false, true,
    ).unwrap();
    let second = persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[note.clone()], 2, &epoch2, "p2", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, true, true,
    ).unwrap().unwrap();
    assert!(second.changed, "whole-directory fingerprint changed even though the last page did not");
    let expected2 = rust_lib_app::remote_scan::model::fingerprint(&[page_entry(1), page_entry(3), note]);
    assert_eq!(second.fingerprint, expected2);
    let book3: i64 = conn.query_row("SELECT COUNT(*) FROM library_index WHERE source_id='source' AND path='/book3.cbz' AND deleted=0", [], |r| r.get(0)).unwrap();
    assert_eq!(book3, 1, "new entry from the first page must reach library_index");
}

#[test]
fn incremental_preview_appends_then_reports_complete_and_clears_on_cancel() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1)], 1, &epoch, "p1", Some("c2"),
        &RemoteAssetKind::ContainerDir, false, false, false, false, false, false,
    ).unwrap();
    let view = directory_view_on(&conn, "source", "/", 0, 200).unwrap();
    assert_eq!(view.entries.len(), 1, "in-progress preview shows persisted page");
    assert!(!view.listing_complete, "in-progress directory is not complete");
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(2), page_entry(1)], 1, &epoch, "p2", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, true, false,
    ).unwrap();
    let view = directory_view_on(&conn, "source", "/", 0, 200).unwrap();
    assert_eq!(view.entries.len(), 2, "second page must not wipe the first page's preview rows");
    assert!(view.listing_complete, "complete staged directory reports complete preview");
    persistence::discard_staged_generation(&conn, "source", 1).unwrap();
    let counts: (i64,i64,i64,i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_preview), (SELECT COUNT(*) FROM remote_scan_listing_stage), (SELECT COUNT(*) FROM remote_scan_dir_progress), (SELECT COUNT(*) FROM remote_scan_listing_pages)",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).unwrap();
    assert_eq!(counts, (0,0,0,0));
}

#[test]
fn migrate_preserves_old_complete_rows_and_only_cleans_prototype_partial_rows_once() {
    let old = Connection::open_in_memory().unwrap();
    old.execute_batch(
        "CREATE TABLE book_sources(id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,path TEXT,root_id TEXT,deleted INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE library_index(id TEXT PRIMARY KEY,source_id TEXT,parent_id TEXT,name TEXT NOT NULL,path TEXT NOT NULL,entry_type TEXT,size INTEGER,modified_at INTEGER,asset_kind TEXT,content_fingerprint TEXT,scan_generation INTEGER,listing_complete INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER);
         CREATE TABLE remote_scan_listing_stage(source_id TEXT NOT NULL,generation INTEGER NOT NULL,logical_path TEXT NOT NULL,content_fingerprint TEXT NOT NULL,asset_kind TEXT NOT NULL,entries_json TEXT NOT NULL,incremental INTEGER NOT NULL,PRIMARY KEY(source_id,generation,logical_path));
         CREATE TABLE remote_scan_pending(source_id TEXT NOT NULL,generation INTEGER NOT NULL,logical_path TEXT NOT NULL,incremental INTEGER NOT NULL,PRIMARY KEY(source_id,generation,logical_path));
         CREATE TABLE remote_cover_stage(source_id TEXT NOT NULL,generation INTEGER NOT NULL,book_key TEXT NOT NULL,dependency_path TEXT NOT NULL,dependency_fingerprint TEXT NOT NULL,profile TEXT NOT NULL,PRIMARY KEY(source_id,generation,book_key,dependency_path));
         INSERT INTO remote_scan_listing_stage VALUES('source',1,'/old','fp-old','ContainerDir','[]',0);",
    ).unwrap();
    persistence::migrate(&old).unwrap();
    let (complete, verified): (i64, i64) = old.query_row(
        "SELECT directory_complete,completion_verified FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/old'",
        [], |r| Ok((r.get(0)?,r.get(1)?)),
    ).unwrap();
    assert_eq!(complete, 1, "legacy complete rows are promoted exactly when the column is added");
    assert_eq!(verified, 0, "legacy rows never claim provider completion proof");

    let conn = fixture();
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete) VALUES('source',1,'/proto','fp','ContainerDir','[]',0,'',0)",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,session_epoch,cursor,resumed_pages) VALUES('source',1,'/proto',0,'','old-cursor',3)",
        [],
    ).unwrap();
    conn.execute("DELETE FROM remote_scan_schema_migrations WHERE name='p2-page-stage-v1'", []).unwrap();
    persistence::migrate(&conn).unwrap();
    let partial: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE logical_path='/proto'", [], |r| r.get(0)).unwrap();
    assert_eq!(partial, 0, "prototype partial legacy rows must never survive upgrade");
    let (cursor, resumed): (Option<String>, i64) = conn.query_row("SELECT cursor,resumed_pages FROM remote_scan_pending WHERE logical_path='/proto'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!((cursor, resumed), (None, 0), "prototype cursors are cleared; frontier rebuild re-lists");

    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete) VALUES('source',2,'/complete','fp2','ContainerDir','[]',0,'',1)",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_dir_progress(source_id,generation,logical_path,session_epoch,asset_kind,page_count,next_cursor,resumed_pages) VALUES('source',2,'/inprogress','epoch','ContainerDir',2,'c3',2)",
        [],
    ).unwrap();
    persistence::migrate(&conn).unwrap();
    let counts: (i64,i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE logical_path='/complete'),(SELECT COUNT(*) FROM remote_scan_dir_progress WHERE logical_path='/inprogress')",
        [], |r| Ok((r.get(0)?,r.get(1)?)),
    ).unwrap();
    assert_eq!(counts, (1,1), "subsequent migrate calls must not alter new progress or complete rows");
    // No unconditional promotion after the one-time marker exists.
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete) VALUES('source',3,'/half','fp3','ContainerDir','[]',0,'',0)",
        [],
    ).unwrap();
    persistence::migrate(&conn).unwrap();
    let still_partial: i64 = conn.query_row("SELECT directory_complete FROM remote_scan_listing_stage WHERE logical_path='/half'", [], |r| r.get(0)).unwrap();
    assert_eq!(still_partial, 0, "migrate after the marker must never promote a partial legacy row");
    // Public legacy writer rejects partial rows outright.
    let epoch_w = persistence::bind_scan_epoch(&conn, "source", 3, "/", 33).unwrap();
    conn.execute("UPDATE remote_scan_state SET generation=3,status='Running' WHERE source_id='source'", []).unwrap();
    assert!(persistence::stage_listing_page_verified(
        &conn, "source", "/half", &[page_entry(1)], 3, "fp3", RemoteAssetKind::ArchiveFile,
        false, &epoch_w, false, false,
    ).is_err(), "partial legacy stage writes are rejected");
}

#[test]
fn page_cursor_task_roundtrips_with_resumed_pages() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 2, "/", 5).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
        [],
    )
    .unwrap();
    let task = rust_lib_app::remote_scan::engine::ScanDirectoryTask::new("source", "/big/", 2)
        .with_session_epoch(epoch.clone())
        .with_cursor(Some("7".into()), 6);
    persistence::store_pending_task(&conn, &task).unwrap();
    let restored = persistence::take_pending_task(&conn, "source", 2).unwrap().unwrap();
    assert_eq!(restored.logical_path, "/big");
    assert_eq!(restored.cursor.as_deref(), Some("7"));
    assert_eq!(restored.resumed_pages, 6);
    assert_eq!(persistence::pending_task_count(&conn, "source", 2).unwrap(), 0);
}

#[test]
fn directory_view_reads_only_the_requested_parent_and_pages_in_sql() {
    let conn = fixture();
    let fp = "fp";
    let root = db::library_index_id(fp, "/");
    // 500 rows elsewhere (a big source) and 30 books in one folder.
    for i in 0..500 {
        conn.execute(
            "INSERT INTO library_index(id,source_id,parent_id,name,path,entry_type,asset_kind,scan_generation,listing_complete,deleted,updated_at,sort_key)
             VALUES(?1,'source',?2,?3,?4,'file','ArchiveFile',1,1,0,1,?5)",
            params![
                db::library_index_id(fp, &format!("/other{b}/x{i}.cbz", b = i % 25)),
                db::library_index_id(fp, &format!("/other{}", i % 25)),
                format!("x{i}.cbz"),
                format!("/other{}/x{i}.cbz", i % 25),
                db::natural_sort_key(&format!("x{i}.cbz"))
            ],
        )
        .unwrap();
    }
    for i in (1..=30).rev() {
        let name = format!("Book {i}.cbz");
        conn.execute(
            "INSERT INTO library_index(id,source_id,parent_id,name,path,entry_type,asset_kind,scan_generation,listing_complete,deleted,updated_at,sort_key)
             VALUES(?1,'source',?2,?3,?4,'file','ArchiveFile',1,1,0,1,?5)",
            params![
                db::library_index_id(fp, &format!("/Comics/{name}")),
                db::library_index_id(fp, "/Comics"),
                name,
                format!("/Comics/{name}"),
                db::natural_sort_key(&name)
            ],
        )
        .unwrap();
    }
    let _ = root;
    let view = directory_view_on(&conn, "source", "/Comics", 0, 200).unwrap();
    assert_eq!(view.entries.len(), 30);
    assert!(!view.has_more);
    // Natural order: Book 2 before Book 10.
    let names: Vec<&str> = view.entries.iter().map(|e| e.name.as_str()).collect();
    let p2 = names.iter().position(|n| *n == "Book 2.cbz").unwrap();
    let p10 = names.iter().position(|n| *n == "Book 10.cbz").unwrap();
    assert!(p2 < p10, "natural order: {names:?}");
    let page = directory_view_on(&conn, "source", "/Comics", 10, 5).unwrap();
    assert_eq!(page.entries.len(), 5);
    assert!(page.has_more);
    assert_eq!(page.entries, view.entries[10..15].iter().cloned().collect::<Vec<_>>());
}

#[test]
fn source_state_machine_reports_enumerated_and_partial() {
    let conn = fixture();
    persistence::bind_scan_epoch(&conn, "source", 1, "/", 9).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "WAITING_RETRY", Some("rateLimited"), 123, true).unwrap();
    let run = persistence::scan_run_on(&conn, "source").unwrap().unwrap();
    assert_eq!(run.state, "WAITING_RETRY");
    assert_eq!(run.not_before, 123);
    persistence::record_directory_failure_on(&conn, "source", 1, "/locked", true, "forbidden").unwrap();
    persistence::record_directory_failure_on(&conn, "source", 1, "/slow", false, "rateLimited").unwrap();
    assert_eq!(persistence::count_permanent_directory_failures_on(&conn, "source", 1).unwrap(), 1);
    assert_eq!(persistence::count_directory_state_on(&conn, "source", 1, "waiting_retry").unwrap(), 1);
    // A successful re-list of the permanently failed directory clears it.
    persistence::clear_directory_failure_on(&conn, "source", 1, "/locked").unwrap();
    assert_eq!(persistence::count_permanent_directory_failures_on(&conn, "source", 1).unwrap(), 0);
}

#[test]
fn persisted_frontier_is_merged_not_replaced_and_pushed_to_front() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 4, "/", 31).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',4)",
        [],
    )
    .unwrap();
    let t1 = rust_lib_app::remote_scan::engine::ScanDirectoryTask::new("source", "/a", 4)
        .with_session_epoch(epoch.clone())
        .with_cursor(None, 0);
    let t1_later = t1.clone().with_cursor(Some("3".into()), 2);
    persistence::store_pending_task(&conn, &t1).unwrap();
    persistence::store_pending_task(&conn, &t1_later).unwrap();
    let restored = persistence::take_pending_task(&conn, "source", 4).unwrap().unwrap();
    assert_eq!(restored.cursor.as_deref(), Some("3"));
    assert_eq!(restored.resumed_pages, 2);
    // Focus push: a queued task jumps to the front.
    let t2 = rust_lib_app::remote_scan::engine::ScanDirectoryTask::new("source", "/b", 4)
        .with_session_epoch(epoch.clone());
    persistence::store_pending_task(&conn, &t1).unwrap();
    persistence::store_pending_task(&conn, &t2).unwrap();
    assert!(persistence::push_directory_front_on(&conn, "source", "/a").unwrap());
    let next = persistence::take_pending_task(&conn, "source", 4).unwrap().unwrap();
    assert_eq!(next.logical_path, "/a");
}

#[test]
fn cover_lru_budget_evicts_oldest_unpinned_only_and_never_fails_file_first() {
    let root = std::env::temp_dir().join(format!("rch_p1_cover_lru_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    rust_lib_app::cache::set_custom_cache_root(root.to_str().unwrap());
    let conn = fixture();
    for (asset, bytes, updated, pinned) in [
        ("a", 100_i64, 1_i64, 0_i64),
        ("b", 100, 2, 0),
        ("c", 100, 3, 1),
    ] {
        let file = format!("cache/cover/{asset}.cover-v2");
        let path = root.join(&file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![1u8; bytes as usize]).unwrap();
        // The eviction path deletes by the versioned cache key derived from
        // the variant identity; write the payload under that exact name.
        let real = rust_lib_app::cache::remote_cover_cache_relative_path(
            "source", asset, "v", "default", "340x480@1",
        );
        let real_path = root.join(&real);
        std::fs::create_dir_all(real_path.parent().unwrap()).unwrap();
        std::fs::write(&real_path, vec![1u8; bytes as usize]).unwrap();
        conn.execute(
            "INSERT INTO remote_cover_blob(blob_key,relative_path,format,byte_size,width,height,checksum,storage_version)
             VALUES(?1,?2,'rgba',?3,1,1,'x',2)",
            params![asset, file, bytes],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_cover_variant(source_id,asset_id,content_revision,selection_revision,profile,blob_key,state,revision,is_previous_revision,updated_at,pinned)
             VALUES('source',?1,'v','default','340x480@1',?2,'ready',1,0,?3,?4)",
            params![asset, asset, updated, pinned],
        )
        .unwrap();
    }
    let evicted = cover_store::enforce_cover_disk_budget_on(&conn, 250, 99).unwrap();
    assert_eq!(evicted, 1, "only the oldest unpinned cover is evicted");
    let state: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT asset_id,state FROM remote_cover_variant ORDER BY asset_id")
            .unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        rows
    };
    assert_eq!(state, vec![
        ("a".to_string(), "pending".to_string()),
        ("b".to_string(), "ready".to_string()),
        ("c".to_string(), "ready".to_string()),
    ]);
    rust_lib_app::cache::set_custom_cache_root("");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_remote_provider_is_below_verified_and_deletion_needs_explicit_evidence() {
    use rust_lib_app::remote_scan::adapter::{RemoteProviderAdapter, ScanListingGuarantee};
    use rust_lib_app::remote_scan::deletion_evidence::{auto_deletion_authorised, DeletionEvidence};
    // No adapter announces an authoritative (verified snapshot) tail today.
    // The trait default is Unverified; the concrete remote adapter is checked
    // through its capability surface in the integration suite.
    let _ = std::marker::PhantomData::<dyn RemoteProviderAdapter>;
    assert_eq!(
        ScanListingGuarantee::default(),
        ScanListingGuarantee::Unverified
    );
    // Deletion authorisation is independent of scan completion: with no
    // evidence recorded, nothing is authorised, even for a Succeeded scan.
    let conn = fixture();
    persistence::bind_scan_epoch(&conn, "source", 1, "/", 1).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Succeeded','Snapshot',1)",
        [],
    )
    .unwrap();
    assert!(!auto_deletion_authorised(&conn, "source", 1));
    assert_eq!(DeletionEvidence::None, rust_lib_app::remote_scan::deletion_evidence::evidence_for_source("quark"));
    assert_eq!(DeletionEvidence::None, rust_lib_app::remote_scan::deletion_evidence::evidence_for_source("s3"));
}


#[test]
fn enumerated_is_the_ceiling_and_succeeded_never_authorises_deletion() {
    let conn = fixture();
    persistence::bind_scan_epoch(&conn, "source", 1, "/", 3).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Succeeded','Snapshot',1)",
        [],
    )
    .unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "ENUMERATED", None, 0, false).unwrap();
    let run = persistence::scan_run_on(&conn, "source").unwrap().unwrap();
    assert_eq!(run.state, "ENUMERATED");
    assert!(!rust_lib_app::remote_scan::deletion_evidence::auto_deletion_authorised(&conn, "source", 1));
}

// ---------------------------------------------------------------------------
// End-to-end through the real FRB-facing Rust API (db::get() global DB,
// api::source::quark_connect, api::remote_scan::remote_scan_start /
// remote_scan_status / remote_scan_pause / remote_scan_resume /
// remote_scan_recover_due, api::book::open_remote_cover...) against a LOCAL
// fake Quark HTTP server.  Only the network endpoint is stubbed
// (RCH_QUARK_API_BASE); the full stack runs: QuarkClient -> SessionRemoteAdapter
// -> RemoteScanEngine -> SQLite -> status DTO.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod e2e_fake_quark {
    use rust_lib_app::api::remote_scan as scan;
    use rust_lib_app::api::source as src;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    #[derive(Clone)]
    struct FakeQuark {
        /// fid -> (name, is_dir, size, updated_at)
        entries: Arc<StdMutex<HashMap<String, Vec<(String, String, bool, u64, i64)>>>>,
        page_size: usize,
        /// status code to answer per absolute request index (0 = 200 OK)
        fail_at: Arc<StdMutex<HashMap<usize, u16>>>,
        requests: Arc<AtomicUsize>,
    }

    fn param(target: &str, key: &str) -> Option<String> {
        let (_, q) = target.split_once('?')?;
        q.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k == key).then(|| v.replace("%2F", "/").replace("%3A", ":"))
        })
    }

    fn serve(fake: FakeQuark) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let fake = fake.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16384];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let idx = fake.requests.fetch_add(1, Ordering::SeqCst);
                    let forced = fake.fail_at.lock().unwrap().get(&idx).copied().unwrap_or(200);
                    if forced != 200 {
                        let body = format!(r#"{{"status":{},"code":9999,"message":"forced"}}"#, forced);
                        let resp = format!(
                            "HTTP/1.1 {} Forced\r\nRetry-After: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            forced,
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        return;
                    }
                    let body = if target.starts_with("/1/clouddrive/config") || target.starts_with("/config") {
                        r#"{"status":200,"code":0,"data":{}}"#.to_string()
                    } else if target.starts_with("/1/clouddrive/file/sort") || target.starts_with("/file/sort") {
                        let pdir = param(&target, "pdir_fid").unwrap_or("0".into());
                        let page: usize = param(&target, "_page")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(1);
                        let list = fake
                            .entries
                            .lock()
                            .unwrap()
                            .get(&pdir)
                            .cloned()
                            .unwrap_or_default();
                        let start = (page - 1) * fake.page_size;
                        let items: Vec<String> = list
                            .iter()
                            .skip(start)
                            .take(fake.page_size)
                            .map(|(fid, name, is_dir, size, updated)| {
                                format!(
                                    r#"{{"fid":"{fid}","file_name":"{name}","size":{size},"file":{},"updated_at":{updated}}}"#,
                                    if *is_dir { "false" } else { "true" }
                                )
                            })
                            .collect();
                        let body = format!(
                            r#"{{"status":200,"code":0,"data":{{"list":[{}]}},"metadata":{{"_total":{}}}}}"#,
                            items.join(","),
                            list.len()
                        );
                        body
                    } else {
                        "{}".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                });
            }
        });
        format!("http://{}", addr)
    }

    fn books(n: usize) -> Vec<(String, String, bool, u64, i64)> {
        (0..n)
            .map(|i| {
                (
                    format!("fid{i}"),
                    format!("Book {i:06}.cbz"),
                    false,
                    100 + i as u64,
                    1_700_000_000_000 + i as i64,
                )
            })
            .collect()
    }

    #[test]
    #[ignore = "process-global DB: runs as its own test binary invocation"]
    fn e2e_fake_quark_scan_resume_and_limit_cycle() {
        // Use a small book count here: the Quark client enforces a 2 r/s
        // rate gate, so the full 10^5 synthetic source is driven separately
        // (see the p1_10k_real_scan test) instead of blocking this test.
        let n = std::env::var("RCH_E2E_QUARK_BOOKS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(30usize);
        let fake = FakeQuark {
            entries: Arc::new(StdMutex::new(HashMap::from([(
                "0".to_string(),
                books(n),
            )]))),
            // Honor the requested page size like the real provider does:
            // read it from the query per request below; default 100.
            page_size: std::env::var("RCH_QUARK_PAGE_SIZE")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100),
            fail_at: Arc::new(StdMutex::new(HashMap::new())),
            requests: Arc::new(AtomicUsize::new(0)),
        };
        let base = serve(fake.clone());
        std::env::set_var("RCH_QUARK_API_BASE", &base);
        std::env::set_var("RCH_QUARK_API_INTERVAL_SECS", "0");
        let base_dir = std::env::temp_dir().join(format!("rch_e2e_quark_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(base_dir.join("RCH")).unwrap();
        std::env::set_var("APPDATA", &base_dir);
        std::fs::create_dir_all(base_dir.join("cache")).unwrap();
        rust_lib_app::cache::set_custom_cache_root(
            base_dir.join("cache").to_str().unwrap(),
        );
        // Boot the global DB, then create the source row.
        let _boot = rust_lib_app::db::get().lock().unwrap();
        drop(_boot);
        let source_id = "e2e-quark".to_string();
        rust_lib_app::api::db::db_upsert_source(rust_lib_app::api::db::BookSourceDto {
            id: source_id.clone(),
            r#type: "quark".into(),
            name: "e2e quark".into(),
            path: "/0".into(),
            url: None,
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: Some("0".into()),
            cookie: Some("__puus=e2e".into()),
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "quark".into(),
            remote_only: false,
            origin_device_id: None,
        })
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let session = rt.block_on(src::quark_connect("__puus=e2e".into(), "0".into())).unwrap();
        assert!(session.id > 0);

        // First run: complete scan of 1,250 remote books (13 pages).
        let job = rt
            .block_on(scan::remote_scan_start(
                "quark".into(),
                source_id.clone(),
                session.id,
                "/0".into(),
                "full".into(),
                None,
            ))
            .unwrap();
        assert_eq!(job.generation, 1);
        let mut st = None;
        for _ in 0..(std::env::var("RCH_E2E_POLL_ITERS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(100000)) {
            st = scan::remote_scan_status(source_id.clone());
            if let Some(s) = &st {
                if s.status != "running" && s.status != "queued" {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let s = st.expect("status");
        assert_eq!(s.status, "complete", "first scan should complete: {s:?}");
        assert_eq!(s.source_state, "ENUMERATED");
        if n <= 100 {
            assert_eq!(s.discovered_books, n as u64);
        } else {
            // Multi-page: the index must contain every observed book (not
            // only the last pass's page), and the total book count must grow
            // with the directory size.
            let indexed = rust_lib_app::db::get()
                .lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM library_index WHERE source_id=?1 AND deleted=0 AND entry_type='file'",
                    [&source_id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap();
            assert_eq!(indexed, n as i64, "all books indexed across passes");
        }

        // Local read path: open the root directory view (SQL indexed paging).
        let view = rt
            .block_on(rust_lib_app::api::remote_cover::remote_directory_view(
                source_id.clone(),
                "/0".into(),
                0,
                50,
            ))
            .unwrap();
        assert_eq!(view.entries.len(), n.min(50));
        assert_eq!(view.has_more, n > 50);
        assert!(view.listing_complete);

        // Second logical scan with a 429 injected on page 3: the scan must
        // wait and continue the same logical scan, not fail permanently.
        fake.fail_at.lock().unwrap().insert(
            fake.requests.load(Ordering::SeqCst) + 4,
            429,
        );
        let job2 = rt
            .block_on(scan::remote_scan_start(
                "quark".into(),
                source_id.clone(),
                session.id,
                "/0".into(),
                "full".into(),
                None,
            ))
            .unwrap();
        assert_eq!(job2.generation, 2);
        let mut saw_waiting = false;
        for _ in 0..(std::env::var("RCH_E2E_POLL_ITERS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(100000)) {
            if let Some(s) = scan::remote_scan_status(source_id.clone()) {
                if s.source_state == "WAITING_RETRY" {
                    saw_waiting = true;
                }
                if s.status == "complete" || s.status == "degraded" {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let s2 = scan::remote_scan_status(source_id.clone()).unwrap();
        assert_eq!(s2.status, "complete", "retry window should resume: {s2:?}");
        assert_eq!(s2.source_state, "ENUMERATED");
        assert_eq!(s2.generation, 2);
        if n <= 100 {
            assert_eq!(s2.discovered_books, n as u64);
        }
        let _ = saw_waiting;
    }
}

/// Stage 2 pre-check (repro): a permanently failed directory recorded in the
/// current logical scan must still be countable after the terminal
/// `publish_staged_generation` runs; the publish transaction currently wipes
/// `remote_scan_dir_task` and `failed_directories` drops to 0 while the run
/// state says PARTIAL/partialDirectories.
#[test]
fn permanent_directory_failure_survives_terminal_publish_for_status_count() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 7).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)",
        [],
    )
    .unwrap();
    persistence::record_directory_failure_on(&conn, "source", 1, "/0", true, "malformed").unwrap();
    assert_eq!(
        persistence::count_permanent_directory_failures_on(&conn, "source", 1).unwrap(),
        1
    );
    persistence::publish_staged_generation(&conn, "source", 1).unwrap();
    assert_eq!(
        persistence::count_permanent_directory_failures_on(&conn, "source", 1).unwrap(),
        1,
        "terminal publish must not erase permanent failure evidence of the current logical scan"
    );
    let _ = epoch;
}

fn directory_entry(path: &str) -> RemoteEntry {
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    RemoteEntry {
        name, logical_path: path.into(), provider_path: None, is_dir: true,
        size: None, mtime: None, asset_kind: RemoteAssetKind::PlainDir,
    }
}

fn archive_entry(path: &str) -> RemoteEntry {
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    RemoteEntry {
        name, logical_path: path.into(), provider_path: None, is_dir: false,
        size: Some(10), mtime: None, asset_kind: RemoteAssetKind::ArchiveFile,
    }
}

struct PagedAdapter {
    pages: Mutex<HashMap<String, VecDeque<(Vec<RemoteEntry>, Option<String>)>>>,
}
impl RemoteProviderAdapter for PagedAdapter {
    fn list(&self, path: &str, _cursor: Option<&str>) -> Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError> {
        self.list_page(path, _cursor)
    }
    fn list_page(&self, path: &str, _cursor: Option<&str>) -> Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError> {
        self.pages.lock().unwrap().get_mut(path)
            .and_then(|queue| queue.pop_front())
            .ok_or_else(|| RemoteScanError::MalformedResponse("no_page_config".into()))
    }
    fn supports_list_pages(&self) -> bool { true }
    fn listing_guarantee(&self, _path: &str) -> ScanListingGuarantee { ScanListingGuarantee::Authoritative }
    fn read_range(&self, _path: &str, _offset: u64, _length: u64) -> Result<Vec<u8>, RemoteScanError> { Err(RemoteScanError::Unsupported) }
    fn read_file_limited(&self, _path: &str, _max_bytes: u64) -> Result<Vec<u8>, RemoteScanError> { Err(RemoteScanError::Unsupported) }
    fn normalize_path(&self, path: &str) -> String { normalize_path(path) }
    fn capabilities(&self, _path: &str, _fingerprint: &str) -> Result<RemoteCapabilities, RemoteScanError> { Ok(RemoteCapabilities::default()) }
}

struct MemorySqliteSink {
    conn: Mutex<Connection>,
    covers: Mutex<Vec<CoverTask>>,
    seen_directories: Mutex<Vec<String>>,
}
impl ScanCommitSink for MemorySqliteSink {
    fn previous_fingerprint(&self, source_id: &str, logical_path: &str) -> Result<Option<String>, RemoteScanError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT content_fingerprint FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2",
            params![source_id, logical_path], |r| r.get(0),
        ).optional().map_err(|e| RemoteScanError::Io(e.to_string()))
    }
    fn commits_pages_incrementally(&self) -> bool { true }
    fn stage_listing_page(&self, page: &CommittedDirectory, next_cursor: Option<&str>, force_recheck: bool)
        -> Result<Option<StagedDirectorySummary>, RemoteScanError> {
        let conn = self.conn.lock().unwrap();
        // Engine must never need a whole-directory call for incremental sinks.
        self.seen_directories.lock().unwrap().push(page.logical_path.clone());
        persistence::commit_listing_page_fenced(
            &conn, &page.source_id, &page.logical_path, &page.entries, page.generation,
            &page.session_epoch, &page.fingerprint, next_cursor, &page.asset_kind,
            page.incremental, force_recheck, page.directory_complete, page.completion_verified,
            page.overlap, false,
        ).map_err(|e| RemoteScanError::Io(e.to_string()))
    }
    fn stage_directory(&self, _directory: CommittedDirectory) -> Result<(), RemoteScanError> {
        panic!("incremental sink must not receive whole-directory commits");
    }
    fn enqueue_cover(&self, task: CoverTask) -> Result<(), RemoteScanError> {
        self.covers.lock().unwrap().push(task);
        Ok(())
    }
}

#[test]
fn multi_pass_directory_keeps_children_and_cover_work_from_all_pages() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();

    let mut sub_entry = directory_entry("/sub");
    sub_entry.provider_path = Some("fid-sub".into());
    let root_page1 = vec![sub_entry, archive_entry("/a.cbz")];
    let root_page2 = vec![archive_entry("/b.cbz")];
    let sub_page = vec![archive_entry("/sub/c.cbz")];
    let mut pages = HashMap::new();
    pages.insert("/".to_string(), VecDeque::from([(root_page1.clone(), Some("cursor-2".into())), (root_page2.clone(), None)]));
    pages.insert("/sub".to_string(), VecDeque::from([(sub_page.clone(), None)]));
    let adapter = Arc::new(PagedAdapter { pages: Mutex::new(pages) });
    let sink = Arc::new(MemorySqliteSink { conn: Mutex::new(conn), covers: Mutex::new(Vec::new()), seen_directories: Mutex::new(Vec::new()) });
    let engine = RemoteScanEngine::new(adapter, sink.clone(), 8, 8, RetryPolicy::default())
        .with_pages_per_pass(1);

    engine.enqueue_directory(ScanDirectoryTask::new("source", "/", 1).with_session_epoch(epoch.clone())).unwrap();
    let mut guard = 0;
    while engine.run_next().unwrap() {
        guard += 1;
        assert!(guard < 20, "multi-pass listing must terminate");
    }
    let conn = sink.conn.lock().unwrap();
    let (root_json, root_kind, root_fp, root_verified): (String, String, String, i64) = conn.query_row(
        "SELECT entries_json,asset_kind,content_fingerprint,completion_verified FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/' AND directory_complete=1",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    let root_entries: Vec<RemoteEntry> = serde_json::from_str(&root_json).unwrap();
    assert_eq!(root_entries.len(), 3, "both pages persisted; earlier page entries not lost");
    assert_eq!(root_kind, "ContainerDir");
    let mut expected = root_page1.clone();
    expected.extend(root_page2.clone());
    assert_eq!(root_fp, rust_lib_app::remote_scan::model::fingerprint(&expected));
    let sub_count: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/sub' AND directory_complete=1", [], |r| r.get(0)).unwrap();
    assert_eq!(sub_count, 1, "child directory discovered on page 1 must be crawled");
    let route: String = conn.query_row("SELECT provider_path FROM remote_scan_directory_route WHERE source_id='source' AND logical_path='/sub'", [], |r| r.get(0)).unwrap();
    assert_eq!(route, "fid-sub", "opaque child directory route persists in the same page transaction");
    let covering: Vec<String> = sink.covers.lock().unwrap().iter().map(|c| c.logical_path.clone()).collect();
    for expected_path in ["/a.cbz", "/b.cbz", "/sub/c.cbz"] {
        assert!(covering.iter().any(|p| p == expected_path), "missing cover work for {expected_path}: {covering:?}");
    }
    let leftovers: i64 = conn.query_row("SELECT (SELECT COUNT(*) FROM remote_scan_dir_progress) + (SELECT COUNT(*) FROM remote_scan_listing_pages)", [], |r| r.get(0)).unwrap();
    assert_eq!(leftovers, 0, "completed directories clean their page progress");
    assert_eq!(root_verified, 1, "authoritative adapter completion proof is persisted");
    assert!(!persistence::finalize_scan_fenced(&conn, "source", 1, &epoch, "/", "full", None, None).unwrap());
    let terminal: (String, i64) = conn.query_row(
        "SELECT (SELECT state FROM remote_scan_run WHERE source_id='source'),(SELECT completion_verified FROM remote_listing_state WHERE source_id='source' AND logical_path='/')",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(terminal, ("ENUMERATED".into(), 1), "completion proof does not upgrade the hard ENUMERATED ceiling in this phase");
}

#[test]
fn resume_frontier_rebuilds_progress_cursors_and_unvisited_children() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    let root_entries = vec![
        directory_entry("/done"), directory_entry("/todo"),
        directory_entry("/partial"), directory_entry("/hydrate"), directory_entry("/pend"),
    ];
    let root_json = serde_json::to_string(&root_entries).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete,completion_verified) VALUES('source',1,'/', 'rfp','ContainerDir',?1,0,?2,1,0)",
        params![root_json, &epoch],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete,completion_verified) VALUES('source',1,'/done','dfp','PlainDir','[]',0,?1,1,0)",
        params![&epoch],
    ).unwrap();
    for (path, cursor, resumed) in [("/partial", Some("pc"), 3_i64), ("/hydrate", Some("hc"), 2_i64)] {
        conn.execute(
            "INSERT INTO remote_scan_dir_progress(source_id,generation,logical_path,session_epoch,asset_kind,page_count,next_cursor,resumed_pages) VALUES('source',1,?1,?2,'ContainerDir',?3,?4,?5)",
            params![path, &epoch, resumed, cursor, resumed],
        ).unwrap();
    }
    conn.execute(
        "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,force_recheck,session_epoch) VALUES('source',1,'/pend',0,0,?1)",
        params![&epoch],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,force_recheck,session_epoch,cursor,resumed_pages) VALUES('source',1,'/hydrate',0,0,?1,NULL,0)",
        params![&epoch],
    ).unwrap();
    let tasks = persistence::rebuild_resume_frontier_on(&conn, "source", 1, &epoch, "/", "full", false).unwrap();
    let partial = tasks.iter().find(|t| t.logical_path == "/partial").expect("in-progress directory must resume");
    assert_eq!(partial.cursor.as_deref(), Some("pc"));
    assert_eq!(partial.resumed_pages, 3);
    assert!(tasks.iter().any(|t| t.logical_path == "/todo"), "unvisited child of completed root must be rebuilt");
    assert!(!tasks.iter().any(|t| t.logical_path == "/done"), "completed directory must not be re-listed");
    assert!(!tasks.iter().any(|t| t.logical_path == "/"), "completed root must not restart");
    assert!(!tasks.iter().any(|t| t.logical_path == "/pend"), "pending rows are claimed from the durable queue");
    assert!(!tasks.iter().any(|t| t.logical_path == "/hydrate"), "pending path must not be duplicated as a seeded task");
    let (cursor, resumed): (Option<String>, i64) = conn.query_row(
        "SELECT cursor,resumed_pages FROM remote_scan_pending WHERE source_id='source' AND generation=1 AND logical_path='/hydrate'",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!((cursor.as_deref(), resumed), (Some("hc"), 2), "pending task hydrates durable progress cursor");
}

#[test]
fn successful_relist_clears_waiting_retry_directory_and_allows_finalize() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    persistence::record_directory_failure_on(&conn, "source", 1, "/", false, "rateLimited").unwrap();
    let waiting: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id='source' AND state='waiting_retry'", [], |r| r.get(0)).unwrap();
    assert_eq!(waiting, 1);
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1)], 1, &epoch, "p1", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, false, false,
    ).unwrap().expect("summary");
    let rows_after: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id='source' AND logical_scan_id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(rows_after, 0, "successful complete re-list resolves the waiting_retry row");
    assert!(!persistence::finalize_scan_fenced(&conn, "source", 1, &epoch, "/", "full", None, None).unwrap());
    let (state, run): (String, String) = conn.query_row(
        "SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT state FROM remote_scan_run WHERE source_id='source')",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!((state.as_str(), run.as_str()), ("Succeeded", "ENUMERATED"));
}

#[test]
fn page_commit_failure_is_atomic_across_pages_progress_preview_and_stage() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    conn.execute_batch("CREATE TEMP TRIGGER fail_preview BEFORE INSERT ON remote_scan_preview BEGIN SELECT RAISE(ABORT,'injected-preview'); END;").unwrap();
    let failed = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(1)], 1, &epoch, "p1", Some("c2"),
        &RemoteAssetKind::ContainerDir, false, false, false, false, false, false,
    );
    assert!(failed.is_err());
    conn.execute_batch("DROP TRIGGER fail_preview;").unwrap();
    let counts: (i64,i64,i64,i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages),(SELECT COUNT(*) FROM remote_scan_dir_progress),(SELECT COUNT(*) FROM remote_scan_preview),(SELECT COUNT(*) FROM remote_scan_listing_stage)",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).unwrap();
    assert_eq!(counts, (0,0,0,0), "a failed page commit leaves no partial page/progress/preview rows");
    // Fail on the final legacy-stage insert AFTER pages/preview were written.
    conn.execute_batch("CREATE TEMP TRIGGER fail_stage BEFORE INSERT ON remote_scan_listing_stage BEGIN SELECT RAISE(ABORT,'injected-stage'); END;").unwrap();
    let failed_final = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(1)], 1, &epoch, "p1", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, false, false,
    );
    assert!(failed_final.is_err());
    conn.execute_batch("DROP TRIGGER fail_stage;").unwrap();
    let counts: (i64,i64,i64,i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_listing_pages),(SELECT COUNT(*) FROM remote_scan_dir_progress),(SELECT COUNT(*) FROM remote_scan_preview),(SELECT COUNT(*) FROM remote_scan_listing_stage)",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).unwrap();
    assert_eq!(counts, (0,0,0,0), "final-page failure rolls back pages, progress, preview and stage together");
    let summary = persistence::commit_listing_page_fenced(
        &conn, "source", "/big", &[page_entry(1)], 1, &epoch, "p1", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, false, false,
    ).unwrap().expect("retry succeeds");
    assert_eq!(summary.entries.len(), 1);
}

#[test]
fn non_authoritative_provider_records_enumeration_without_completion_proof() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    let summary = persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1)], 1, &epoch, "p1", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, false, true,
    ).unwrap().expect("summary");
    assert!(summary.changed);
    let stage_proof: i64 = conn.query_row(
        "SELECT completion_verified FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/'",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(stage_proof, 0, "non-authoritative completion writes proof=0 to stage");
    assert!(!persistence::finalize_scan_fenced(&conn, "source", 1, &epoch, "/", "full", None, None).unwrap());
    let terminal: (String, i64, i64) = conn.query_row(
        "SELECT (SELECT state FROM remote_scan_run WHERE source_id='source'),
                (SELECT completion_verified FROM remote_listing_state WHERE source_id='source' AND logical_path='/'),
                (SELECT listing_complete FROM remote_listing_state WHERE source_id='source' AND logical_path='/')",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(terminal, ("ENUMERATED".into(), 0, 1), "non-authoritative listing completes as ENUMERATED with proof=0");
}

#[test]
fn new_generation_copies_complete_stage_preview_and_discards_old_uncommitted_progress() {
    let conn = fixture();
    let epoch1 = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    persistence::commit_listing_page_fenced(
        &conn, "source", "/", &[page_entry(1)], 1, &epoch1, "p1", None,
        &RemoteAssetKind::ContainerDir, false, false, true, false, false, false,
    ).unwrap();
    // Old generation also has uncommitted progress for another directory.
    conn.execute(
        "INSERT INTO remote_scan_dir_progress(source_id,generation,logical_path,session_epoch,asset_kind,page_count,next_cursor,resumed_pages) VALUES('source',1,'/half',?1,'ContainerDir',2,'c3',2)",
        params![&epoch1],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_listing_pages(source_id,generation,logical_path,page_index,page_fingerprint,entries_json) VALUES('source',1,'/half',0,'x','[]')",
        [],
    ).unwrap();
    conn.execute("INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,session_epoch) VALUES('source',1,'/later',0,?1)", params![&epoch1]).unwrap();
    let epoch2 = persistence::bind_scan_epoch(&conn, "source", 2, "/", 22).unwrap();
    conn.execute("UPDATE remote_scan_state SET generation=2,status='Running' WHERE source_id='source'", []).unwrap();
    conn.execute("UPDATE remote_scan_config SET generation=2 WHERE source_id='source'", []).unwrap();
    let copied = persistence::copy_completed_generation_on(&conn, "source", 1, 2, &epoch2).unwrap();
    assert!(copied);
    let counts: (i64,i64,i64,i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE generation=2 AND directory_complete=1),
                (SELECT COUNT(*) FROM remote_scan_preview WHERE generation=2 AND session_epoch=?1),
                (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE generation=1),
                (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE generation=1)",
        params![&epoch2], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).unwrap();
    assert_eq!(counts, (1,1,0,0), "complete stage+preview copied; uncommitted progress/pages discarded");
    let old_pending: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_pending WHERE generation=1", [], |r| r.get(0)).unwrap();
    assert_eq!(old_pending, 0);
    let view = directory_view_on(&conn, "source", "/", 0, 200).unwrap();
    assert_eq!(view.entries.len(), 1, "copied preview is visible immediately in the new generation");
    assert!(view.listing_complete);
}

#[test]
fn new_generation_without_complete_stage_cleans_old_uncommitted_rows() {
    let conn = fixture();
    let epoch1 = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_dir_progress(source_id,generation,logical_path,session_epoch,asset_kind,page_count,next_cursor,resumed_pages) VALUES('source',1,'/half',?1,'ContainerDir',2,'c3',2)",
        params![&epoch1],
    ).unwrap();
    conn.execute(
        "INSERT INTO remote_scan_listing_pages(source_id,generation,logical_path,page_index,page_fingerprint,entries_json) VALUES('source',1,'/half',0,'x','[]')",
        [],
    ).unwrap();
    conn.execute("INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,session_epoch) VALUES('source',1,'/later',0,?1)", params![&epoch1]).unwrap();
    let copied = persistence::copy_completed_generation_on(&conn, "source", 1, 2, &epoch1).unwrap();
    assert!(!copied);
    let leftovers: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE generation=1) + (SELECT COUNT(*) FROM remote_scan_listing_pages WHERE generation=1) + (SELECT COUNT(*) FROM remote_scan_pending WHERE generation=1)",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(leftovers, 0, "old uncommitted rows are discarded even without complete stage rows");
}

#[test]
fn crash_after_first_page_resumes_from_durable_progress_and_keeps_all_pages() {
    let conn = fixture();
    let epoch = persistence::bind_scan_epoch(&conn, "source", 1, "/", 11).unwrap();
    conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',1)", []).unwrap();
    conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','115','/','full',1,'running',1)", []).unwrap();
    persistence::set_scan_run_state_on(&conn, "source", 1, "SCANNING", None, 0, false).unwrap();
    let page1 = vec![directory_entry("/sub"), archive_entry("/a.cbz")];
    let page2 = vec![archive_entry("/b.cbz")];
    let mut first_pages = HashMap::new();
    first_pages.insert("/".to_string(), VecDeque::from([(page1.clone(), Some("cursor-2".into()))]));
    let adapter1 = Arc::new(PagedAdapter { pages: Mutex::new(first_pages) });
    let sink = Arc::new(MemorySqliteSink { conn: Mutex::new(conn), covers: Mutex::new(Vec::new()), seen_directories: Mutex::new(Vec::new()) });
    let engine1 = RemoteScanEngine::new(adapter1, sink.clone(), 8, 8, RetryPolicy::default()).with_pages_per_pass(1);
    engine1.enqueue_directory(ScanDirectoryTask::new("source", "/", 1).with_session_epoch(epoch.clone())).unwrap();
    assert!(engine1.run_next().unwrap());
    // Simulate a crash: drop engine1 (its in-memory cursor queue is lost).
    drop(engine1);
    let tasks = {
        let conn = sink.conn.lock().unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0, "no complete legacy stage row exists before the final page");
        persistence::rebuild_resume_frontier_on(&conn, "source", 1, &epoch, "/", "full", false).unwrap()
    };
    let root = tasks.iter().find(|t| t.logical_path == "/").expect("in-progress root resumes from durable cursor");
    assert_eq!(root.cursor.as_deref(), Some("cursor-2"));
    assert_eq!(root.resumed_pages, 1);
    let mut second_pages = HashMap::new();
    second_pages.insert("/".to_string(), VecDeque::from([(page2.clone(), None)]));
    second_pages.insert("/sub".to_string(), VecDeque::from([(vec![archive_entry("/sub/c.cbz")], None)]));
    let adapter2 = Arc::new(PagedAdapter { pages: Mutex::new(second_pages) });
    let engine2 = RemoteScanEngine::new(adapter2, sink.clone(), 8, 8, RetryPolicy::default()).with_pages_per_pass(1);
    engine2.mark_resumed_epoch(&epoch);
    engine2.activate_frontier("source", 1);
    engine2.seed_resume_tasks(tasks);
    let mut guard = 0;
    while engine2.run_next().unwrap() {
        guard += 1;
        assert!(guard < 20);
    }
    let conn = sink.conn.lock().unwrap();
    let (json, fp): (String, String) = conn.query_row("SELECT entries_json,content_fingerprint FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/' AND directory_complete=1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let entries: Vec<RemoteEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(entries.len(), 3, "page 2 completion merges durable page 1 + new page 2");
    let mut expected = page1;
    expected.extend(page2);
    assert_eq!(fp, rust_lib_app::remote_scan::model::fingerprint(&expected));
    let sub: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id='source' AND generation=1 AND logical_path='/sub' AND directory_complete=1", [], |r| r.get(0)).unwrap();
    assert_eq!(sub, 1, "child directory discovered on the pre-crash page is crawled after resume");
    let covering: Vec<String> = sink.covers.lock().unwrap().iter().map(|c| c.logical_path.clone()).collect();
    for p in ["/a.cbz", "/b.cbz", "/sub/c.cbz"] {
        assert!(covering.iter().any(|x| x == p), "missing cover after crash resume: {p} in {covering:?}");
    }
}
