use rust_lib_app::remote_scan::cover_state::CoverJobUpsertCause;
use rust_lib_app::remote_scan::{
    cover_model::{CoverJobKey, CoverJobState},
    cover_service, cover_store,
};
use rust_lib_app::{cache, db};

#[test]
fn inaccessible_cover_stays_ready_until_corruption_is_confirmed() {
    let root = std::env::temp_dir().join(format!("rch_cover_io_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    cache::set_custom_cache_root(root.to_str().unwrap());
    db::open_at(":memory:").unwrap();
    let key = CoverJobKey {
        source_id: "source".into(),
        asset_id: "asset".into(),
        content_revision: "content".into(),
        selection_revision: "page:2|crop:".into(),
        profile: "170x240@1".into(),
    };
    {
        let conn = db::get().lock().unwrap();
        cover_store::migrate(&conn).unwrap();
        cover_store::upsert_job_on(
            &conn,
            &key,
            CoverJobState::Ready,
            "background",
            10,
            1,
            "epoch",
            1,
            CoverJobUpsertCause::Demand,
        )
        .unwrap();
        conn.execute("INSERT INTO remote_cover_variant(source_id,asset_id,content_revision,selection_revision,profile,state,revision,updated_at) VALUES('source','asset','content','page:2|crop:','170x240@1','ready',1,1)", []).unwrap();
    }
    let path = cache::CacheDir::Cover.ensure().unwrap().join(cache::remote_cover_cache_filename(
        &key.source_id,
        &key.asset_id,
        &key.content_revision,
        &key.selection_revision,
        &key.profile,
    ));
    let read = || {
        cover_service::read_cached_cover("source", "asset", "page:2|crop:", "170x240@1").unwrap()
    };
    // A directory at the file path causes a deterministic read failure even as root.
    std::fs::create_dir(&path).unwrap();
    assert!(read().is_none());
    {
        let conn = db::get().lock().unwrap();
        let job = cover_store::load_job_on(&conn, &key.encode()).unwrap().unwrap();
        assert_eq!(job.state, CoverJobState::Ready);
        assert_eq!(conn.execute("UPDATE remote_cover_variant SET eviction_pending=1 WHERE state='ready'", []).unwrap(), 1);
        assert_eq!(cover_store::reconcile_interrupted_evictions_on(&conn).unwrap(), 0);
    }
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, [1, 0, 0, 0, 1, 0, 0, 0, 10, 20, 30, 40]).unwrap();
    {
        let conn = db::get().lock().unwrap();
        assert_eq!(cover_store::reconcile_interrupted_evictions_on(&conn).unwrap(), 1);
    }
    assert_eq!(read(), Some((vec![10, 20, 30, 40], 1, 1)));
    std::fs::write(&path, [1, 0, 0, 0, 1, 0, 0, 0, 10]).unwrap();
    assert!(read().is_none());
    let conn = db::get().lock().unwrap();
    let job = cover_store::load_job_on(&conn, &key.encode())
        .unwrap()
        .unwrap();
    assert_eq!(job.state, CoverJobState::Pending);
    assert_eq!(job.key.selection_revision, "page:2|crop:");
    // Close the fixture DB before removing files on Windows.
    drop(conn);
    db::open_at(":memory:").unwrap();
    cache::set_custom_cache_root("");
    std::fs::remove_dir_all(root).unwrap();
}
