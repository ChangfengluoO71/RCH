//! Non-FRB cover actions (budget / pin / user-requested pre-generation).
//! Kept outside `crate::api` until the next codegen run.

pub fn set_remote_cover_disk_budget(bytes: u64) -> Result<(), String> {
    let conn = crate::db::get().lock().map_err(|error| error.to_string())?;
    crate::remote_scan::persistence::set_cover_disk_budget_bytes_on(&conn, bytes)
        .map_err(|error| error.to_string())
}

pub fn remote_cover_disk_budget() -> Result<u64, String> {
    let conn = crate::db::get().lock().map_err(|error| error.to_string())?;
    Ok(crate::remote_scan::persistence::cover_disk_budget_bytes_on(&conn))
}

pub fn set_remote_cover_pinned(source_id: &str, asset_id: &str, pinned: bool) -> Result<u32, String> {
    let conn = crate::db::get().lock().map_err(|error| error.to_string())?;
    let changed = crate::remote_scan::cover_store::set_variant_pinned(&conn, source_id, asset_id, pinned)
        .map_err(|error| error.to_string())? as u32;
    Ok(changed)
}

pub fn pregenerate_missing_covers(source_id: &str, limit: u32) -> Result<u64, String> {
    let conn = crate::db::get().lock().map_err(|error| error.to_string())?;
    let profile = crate::api::remote_scan::cover_quality_profile_on(&conn);
    let created = crate::remote_scan::persistence::queue_full_cover_pregeneration_on(
        &conn, source_id, &profile, limit,
    )
    .map_err(|error| error.to_string())?;
    drop(conn);
    if created > 0 {
        crate::api::remote_scan::wake_cover_worker_for_source(source_id);
    }
    Ok(created)
}
