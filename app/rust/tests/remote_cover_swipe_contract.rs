use rust_lib_app::remote_scan::{
    cover_model::{CoverJobKey, CoverJobState},
    cover_service,
    cover_state::CoverJobUpsertCause,
    cover_store, persistence,
};
use rust_lib_app::{cache, db};

#[test]
fn swipe_reopen_keeps_198_ready_of_360_jobs() {
    let root = std::env::temp_dir().join(format!(
        "rch_swipe_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    cache::set_custom_cache_root(root.to_str().unwrap());
    let path = root.join("test.db");
    let reopen = || db::open_at(path.to_str().unwrap()).unwrap();
    reopen();
    let profile = "170x240@1";
    {
        let conn = db::get().lock().unwrap();
        conn.execute("INSERT INTO book_sources(id,type,name,path,fingerprint) VALUES('swipe','115','test','/','fingerprint')", []).unwrap();
        persistence::mark_full_scan_succeeded(&conn, "swipe", 1).unwrap();
        let epoch = persistence::bind_scan_epoch(&conn, "swipe", 2, "/", 1).unwrap();
        conn.execute("INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('swipe','Running','Incremental',2)", []).unwrap();
        persistence::set_scan_run_state_on(&conn, "swipe", 2, "SCANNING", None, 0, false).unwrap();
        for n in 0..360 {
            let key = CoverJobKey {
                source_id: "swipe".into(),
                asset_id: format!("asset-{n}"),
                content_revision: "v1".into(),
                selection_revision: "default".into(),
                profile: profile.into(),
            };
            let state = if n < 198 {
                cache::remote_cover_cache_write(
                    "swipe",
                    &key.asset_id,
                    "v1",
                    "default",
                    profile,
                    170,
                    240,
                    &vec![n as u8; 170 * 240 * 4],
                )
                .unwrap();
                CoverJobState::Ready
            } else {
                CoverJobState::Pending
            };
            cover_store::upsert_job_on(
                &conn,
                &key,
                state,
                "background",
                10,
                2,
                &epoch,
                1,
                CoverJobUpsertCause::Demand,
            )
            .unwrap();
        }
    }
    for session in 2..=21 {
        reopen();
        {
            let conn = db::get().lock().unwrap();
            assert_eq!(
                persistence::recover_all_interrupted_scans(&conn).unwrap(),
                1
            );
            assert!(persistence::has_full_scan_baseline(&conn, "swipe").unwrap());
            let epoch = persistence::advance_logical_scan_on(&conn, "swipe", 2, "/", session)
                .unwrap()
                .unwrap();
            persistence::rebind_resumed_epoch_on(&conn, "swipe", 2, &epoch).unwrap();
            let counts: (i64, i64) = conn.query_row("SELECT COUNT(*),SUM(state='ready') FROM remote_cover_job WHERE source_id='swipe'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(counts, (360, 198));
        }
        for n in 0..198 {
            let (rgba, w, h) = cover_service::read_cached_cover(
                "swipe",
                &format!("asset-{n}"),
                "default",
                profile,
            )
            .unwrap()
            .unwrap();
            assert_eq!((w, h), (170, 240));
            assert!(rgba.iter().all(|b| *b == n as u8));
        }
    }
    db::open_at(":memory:").unwrap();
    cache::set_custom_cache_root("");
    std::fs::remove_dir_all(root).unwrap();
}
