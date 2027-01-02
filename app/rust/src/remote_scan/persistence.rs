use super::cover_state::CoverJobUpsertCause;
use super::engine::{CoverTask, ScanDirectoryTask};
use super::model::{
    fingerprint as entry_fingerprint, RemoteAssetKind, RemoteEntry, RemoteScanState,
};
use crate::document::remote_folder::RemoteImageEntry;
use rusqlite::{params, Connection, OptionalExtension, Result};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRemoteTombstone {
    pub logical_path: String,
    pub dependency_paths: Vec<String>,
}

#[cfg(test)]
mod session_rebind_tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(
               id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,
               path TEXT,root_id TEXT,deleted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE library_index(
               id TEXT PRIMARY KEY,source_id TEXT,parent_id TEXT,name TEXT,path TEXT,
               entry_type TEXT,size INTEGER,modified_at INTEGER,asset_kind TEXT,
               content_fingerprint TEXT,scan_generation INTEGER,
               listing_complete INTEGER NOT NULL DEFAULT 0,
               deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER);
             INSERT INTO book_sources(id,type,fingerprint,path,root_id)
               VALUES('source','115','fp','/','/');",
        )
        .unwrap();
        migrate(&conn).unwrap();
        conn
    }

    #[test]
    fn completed_generation_rebinds_routes_and_pending_jobs_once() {
        let conn = db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation)
             VALUES('source','Succeeded','Snapshot',2)",
            [],
        )
        .unwrap();
        let old_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_scan_epoch
                 WHERE source_id='source' AND generation=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        super::super::cover_store::upsert_route_on(
            &conn,
            "source",
            "asset",
            "/book.cbz",
            None,
            "115",
            Some("pickcode"),
            "fp",
            2,
            &old_epoch,
            1,
        )
        .unwrap();
        let key = super::super::cover_model::CoverJobKey {
            source_id: "source".into(),
            asset_id: "asset".into(),
            content_revision: "v1".into(),
            selection_revision: "default".into(),
            profile: "340x480@1".into(),
        };
        super::super::cover_store::upsert_job_on(
            &conn,
            &key,
            super::super::cover_model::CoverJobState::Pending,
            "background",
            10,
            2,
            &old_epoch,
            1,
            CoverJobUpsertCause::Demand,
        )
        .unwrap();

        let new_epoch = rebind_completed_generation_session(&conn, "source", 2, 22).unwrap();
        assert!(new_epoch.is_some());
        let epoch_row: (String, i64) = conn
            .query_row(
                "SELECT session_epoch,session_token FROM remote_scan_epoch
                 WHERE source_id='source' AND generation=2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(epoch_row.1, 22);
        assert_ne!(epoch_row.0, old_epoch);
        let route_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_asset_route
                 WHERE source_id='source' AND asset_id='asset'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(route_epoch, epoch_row.0);
        let job_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_cover_job WHERE job_key=?1",
                [key.encode()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(job_epoch, epoch_row.0);

        // Idempotent for the same runtime session and does not manufacture a
        // new generation or duplicate route/job rows.
        let second = rebind_completed_generation_session(&conn, "source", 2, 22).unwrap();
        assert_eq!(second, Some(epoch_row.0));
        let jobs: i64 = conn
            .query_row("SELECT COUNT(*) FROM remote_cover_job", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(jobs, 1);
    }

    #[test]
    fn running_generation_is_never_rebound() {
        let conn = db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation)
             VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        assert_eq!(
            rebind_completed_generation_session(&conn, "source", 2, 22).unwrap(),
            None
        );
    }
}

fn source_schema_has_proof_fields(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='type')
          AND EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='path')
          AND EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='root_id')",
        [],
        |row| row.get(0),
    )
}

fn source_identity_on(conn: &Connection, source_id: &str) -> Result<(String, String)> {
    let has_deleted: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='deleted')",
        [], |r| r.get(0),
    )?;
    if has_deleted {
        let active: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM book_sources WHERE id=?1 AND deleted=0)",
            [source_id], |r| r.get(0),
        )?;
        if !active { return Err(rusqlite::Error::InvalidQuery); }
    }
    let fingerprint: Option<String> = conn.query_row(
        "SELECT fingerprint FROM book_sources WHERE id=?1",
        [source_id],
        |row| row.get(0),
    )?;
    let fingerprint = fingerprint
        .filter(|value| !value.trim().is_empty())
        .ok_or(rusqlite::Error::InvalidQuery)?;
    if !source_schema_has_proof_fields(conn)? {
        // Minimal pre-Task-1 test databases have only source id/fingerprint.
        // They can exercise staging mechanics, but cannot produce deletion
        // proof; production databases always have these columns after init.
        return Ok((fingerprint, "/".to_string()));
    }
    let (source_type, path, root_id): (String, String, Option<String>) = conn.query_row(
        "SELECT type,path,root_id FROM book_sources WHERE id=?1",
        [source_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let root = if matches!(source_type.as_str(), "115" | "quark") {
        root_id
            .filter(|value| !value.trim().is_empty())
            .or_else(|| (!path.trim().is_empty()).then_some(path.clone()))
            .unwrap_or_else(|| "0".to_string())
    } else if source_type == "139" {
        root_id
            .filter(|value| !value.trim().is_empty())
            .or_else(|| (!path.trim().is_empty()).then_some(path.clone()))
            .unwrap_or_else(|| "/".to_string())
    } else {
        path
    };
    Ok((fingerprint, super::model::normalize_path(&root)))
}

fn source_epoch_matches_on(conn: &Connection, source_id: &str, generation: i64) -> Result<bool> {
    let (fingerprint, root) = source_identity_on(conn, source_id)?;
    conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM remote_scan_epoch
           WHERE source_id=?1 AND generation=?2
             AND source_fingerprint=?3 AND root_path=?4 AND session_epoch <> ''
         )",
        params![source_id, generation, fingerprint, root],
        |row| row.get(0),
    )
}

/// Check that a caller is using the source's authoritative effective root.
/// A root from an old source row or a legacy source without a fingerprint is
/// never accepted as proof material.
/// RG-B 健壮性修复（A）：把**残留的 `running` 扫描代际**落为中断终态。
///
/// 依据：进程启动时内存 job 表为空 ⇒ 任何仍持久化为 `running` 的代际都不可能有存活 job，
/// 只能是崩溃/强制退出留下的残留。若不清理，后续的 epoch / baseline 证明会**永久拒绝**
/// 新的扫描启动（用户看到的就是"扫描启动失败"，且该源再也无法扫描）。
///
/// * 大小写不敏感（历史行可能是 `Running`）；
/// * 清空 `checkpoint`（半途状态不得作为续扫依据）并写 `error_code='interrupted'`；
/// * 幂等：非 running 行不受影响；返回是否有行被更新。
///
/// **调用前提**：仅在该源**没有存活 job** 时调用（见 `api::remote_scan::start_job`），
/// 否则会把正在运行的扫描状态误标为中断。
pub fn recover_interrupted_scan(conn: &Connection, source_id: &str) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE remote_scan_state \
         SET status='interrupted', checkpoint=NULL, error_code='interrupted' \
         WHERE source_id=?1 AND lower(status)='running'",
        params![source_id],
    )?;
    Ok(changed > 0)
}

/// RG-B 健壮性修复（A，启动时变体）：**全局**恢复所有残留的 `running` 扫描代际。
///
/// 应用启动时调用一次即可：进程刚启动 ⇒ 内存 job 表必为空 ⇒ 所有仍持久化为 `running`
/// 的代际都是崩溃/强制退出残留。返回被恢复的源数量（0 表示无残留）。
pub fn recover_all_interrupted_scans(conn: &Connection) -> Result<u32> {
    let changed = conn.execute(
        "UPDATE remote_scan_state          SET status='interrupted', checkpoint=NULL, error_code='interrupted'          WHERE lower(status)='running'",
        [],
    )?;
    // 同一启动时机顺手清理**源已不存在**的孤儿行：`delete_source_on` 历史不碰 remote_* 表，
    // 残行会让"已删源"继续出现在扫描类视图里（第 56 轮实测：三个测试源在 10 张表里留残行，
    // 其中 `remote_scan_state.status` 仍是 `interrupted`，启动恢复还会去"恢复"它们）。
    match purge_orphan_remote_rows_on(conn) {
        Ok(removed) if removed > 0 => {
            crate::remote_scan::diag::note(&format!("startup_purged_orphan_remote_rows={removed}"));
        }
        Ok(_) => {}
        Err(error) => {
            crate::remote_scan::diag::note(&format!("startup_purge_orphans_failed={error}"));
        }
    }
    // 同一次启动修复：回收**上一进程遗留的过期封面租约**。
    //
    // 第 60 轮实测：应用被关闭/重启后，原来 `running` 的封面 job 会一直挂着
    // （claim 只认 `pending`），租约 16:53 就过期了也**永不重试**，界面上永远显示"进行中"。
    match recover_expired_cover_leases_on(conn, crate::db::now_ms()) {
        Ok(recovered) if recovered > 0 => {
            crate::remote_scan::diag::note(&format!("startup_recovered_cover_leases={recovered}"));
        }
        Ok(_) => {}
        Err(error) => {
            crate::remote_scan::diag::note(&format!("startup_recover_cover_leases_failed={error}"));
        }
    }
    Ok(changed as u32)
}

/// 按 `source_id` 直连的 remote_* 表（**只列确有该列的表**；表名是白名单常量，非外部输入）。
const REMOTE_SOURCE_SCOPED_TABLES: [&str; 21] = [
    "remote_scan_state",
    "remote_scan_config",
    "remote_scan_epoch",
    "remote_scan_preview",
    "remote_scan_listing_stage",
    "remote_scan_pending",
    "remote_scan_baseline",
    "remote_cover_job",
    "remote_cover_variant",
    "remote_cover_ref",
    "remote_cover_stage",
    "remote_asset_route",
    "remote_listing_state",
    "remote_directory_cover",
    "remote_view_revision",
    "remote_scan_run",
    "remote_scan_dir_task",
    "remote_scan_directory_route",
    "remote_deletion_evidence",
    "remote_scan_dir_progress",
    "remote_scan_listing_pages",
];

/// 按 `book_key` 前缀（`<type>|<source_id>|%`）关联的 remote_* 表。
const REMOTE_BOOK_KEY_SCOPED_TABLES: [&str; 2] =
    ["remote_cover_dependency", "remote_cover_partial_cache"];

/// 删除某个源的**全部** remote_* 行（删除书源时调用）。
///
/// `book_key_prefix` 是既有约定 `<type>|<source_id>|`。内容寻址的 `remote_cover_blob`
/// 没有源关联列，删掉 job/ref 后它会变成不可达垃圾，交给缓存 GC（本函数不碰它）。
pub fn delete_remote_rows_for_source_on(
    conn: &Connection,
    source_id: &str,
    book_key_prefix: &str,
) -> Result<usize> {
    // Collect cover blobs referenced by this source before deleting its
    // variant/ref rows. Content-addressed `remote_cover_blob` has no source
    // column, so without this they would become unreachable disk garbage.
    let has_blob_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='remote_cover_blob')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let mut affected_blobs: Vec<(String, String)> = Vec::new();
    if has_blob_table {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT b.blob_key,b.relative_path
               FROM remote_cover_blob b
              WHERE EXISTS(SELECT 1 FROM remote_cover_ref r
                            WHERE r.blob_key=b.blob_key AND r.source_id=?1)
                 OR EXISTS(SELECT 1 FROM remote_cover_variant v
                            WHERE v.blob_key=b.blob_key AND v.source_id=?1)",
        ) {
            if let Ok(rows) = stmt.query_map([source_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                affected_blobs = rows.filter_map(Result::ok).collect();
            }
        }
    }
    let mut removed = 0usize;
    for table in REMOTE_SOURCE_SCOPED_TABLES {
        removed += conn.execute(
            &format!("DELETE FROM {table} WHERE source_id = ?1"),
            params![source_id],
        )?;
    }
    for table in REMOTE_BOOK_KEY_SCOPED_TABLES {
        removed += conn.execute(
            &format!("DELETE FROM {table} WHERE book_key LIKE ?1"),
            params![format!("{book_key_prefix}%")],
        )?;
    }
    let mut orphan_paths: Vec<String> = Vec::new();
    for (blob_key, relative_path) in affected_blobs {
        let still_referenced: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_cover_ref WHERE blob_key=?1)
                     OR EXISTS(SELECT 1 FROM remote_cover_variant WHERE blob_key=?1)",
                [&blob_key],
                |row| row.get(0),
            )
            .unwrap_or(true);
        if still_referenced {
            continue;
        }
        if conn
            .execute(
                "DELETE FROM remote_cover_blob WHERE blob_key=?1",
                [&blob_key],
            )
            .unwrap_or(0)
            == 1
        {
            removed += 1;
            if !relative_path.trim().is_empty() {
                orphan_paths.push(relative_path);
            }
        }
    }
    if !orphan_paths.is_empty() {
        let root = crate::cache::cache_root();
        for relative_path in orphan_paths {
            let path = std::path::Path::new(&relative_path);
            if path.is_absolute()
                || path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                continue;
            }
            let _ = std::fs::remove_file(root.join(path));
        }
    }
    Ok(removed)
}

/// 启动期回收**过期租约**的封面 job：`running` 且 `lease_until < now` ⇒ 回到 `pending`。
///
/// 只动"租约已过期"的行——仍在别的活跃进程租期内的行不受影响。
/// 返回回收行数（供 `scan_diag.log` 记录）。
pub fn recover_expired_cover_leases_on(conn: &Connection, now: i64) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE remote_cover_job
            SET state='pending', lease_owner=NULL, lease_until=NULL, next_attempt_at=NULL,
                updated_at=?1
          WHERE state='running' AND (lease_until IS NULL OR lease_until < ?1)",
        params![now],
    )?;
    Ok(changed)
}

/// 启动期清理：删除**源已不存在**（`book_sources` 里没有）的 remote_* 孤儿行。
///
/// 只删孤儿：任何仍然存在的源一行都不动。返回删除的总行数。
pub fn purge_orphan_remote_rows_on(conn: &Connection) -> Result<usize> {
    let mut removed = 0usize;
    for table in REMOTE_SOURCE_SCOPED_TABLES {
        removed += conn.execute(
            &format!(
                "DELETE FROM {table}
                  WHERE source_id IS NOT NULL AND source_id <> ''
                    AND source_id NOT IN (SELECT id FROM book_sources)"
            ),
            [],
        )?;
    }
    // `book_key` 形如 `<type>|<source_id>|<path>`：取第二段比对存活源集合。
    for table in REMOTE_BOOK_KEY_SCOPED_TABLES {
        removed += conn.execute(
            &format!(
                "DELETE FROM {table}
                  WHERE book_key IS NOT NULL
                    AND instr(book_key,'|') > 0
                    AND substr(book_key,
                               instr(book_key,'|') + 1,
                               instr(substr(book_key, instr(book_key,'|') + 1), '|') - 1)
                        NOT IN (SELECT id FROM book_sources)"
            ),
            [],
        )?;
    }
    Ok(removed)
}

pub fn requested_root_matches_source(
    conn: &Connection,
    source_id: &str,
    requested_root: &str,
) -> Result<bool> {
    if !source_schema_has_proof_fields(conn)? {
        return Ok(false);
    }
    let (_, root) = source_identity_on(conn, source_id)?;
    Ok(root == super::model::normalize_path(requested_root))
}

pub(crate) fn current_generation_is_active(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    status: &str,
) -> Result<bool> {
    if !source_schema_has_proof_fields(conn)? {
        let persisted: Option<(i64, String)> = conn
            .query_row(
                "SELECT generation,status FROM remote_scan_state WHERE source_id=?1",
                [source_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        return Ok(persisted == Some((generation, status.to_string())));
    }
    if !source_epoch_matches_on(conn, source_id, generation)? {
        return Ok(false);
    }
    let persisted: Option<(i64, String)> = conn
        .query_row(
            "SELECT generation,status FROM remote_scan_state WHERE source_id=?1",
            [source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(persisted == Some((generation, status.to_string())))
}

pub(crate) fn current_generation_is_active_with_epoch(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    status: &str,
    session_epoch: &str,
) -> Result<bool> {
    // Old stage is retained for recovery, but it never authorizes the old
    // worker to write after epoch rotation.
    Ok(current_generation_is_active(conn, source_id, generation, status)?
        && active_epoch_matches_on(conn, source_id, generation, session_epoch)?)
}
/// Strict fencing: `session_epoch` must be the epoch the epoch table currently
/// holds for this generation (used where a stale worker could otherwise
/// claim or spill work, or commit a page).
pub fn active_epoch_matches_on(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session_epoch: &str,
) -> Result<bool> {
    if session_epoch.is_empty() || !source_schema_has_proof_fields(conn)? {
        return Ok(false);
    }
    if !source_epoch_matches_on(conn, source_id, generation)? {
        return Ok(false);
    }
    conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM remote_scan_epoch
           WHERE source_id=?1 AND generation=?2 AND session_epoch=?3
             AND session_epoch <> ''
         )",
        params![source_id, generation, session_epoch],
        |row| row.get(0),
    )
}

/// Fencing for a restarted scan that continues the *same* logical scan
/// (generation): rotate the epoch token to the new runtime session and mark
/// the generation `Running` again, atomically.  The first statement takes
/// the write lock; a stale epoch token fails the predicate, so a resumed scan
/// can never slip into the middle of another process's rotation.  Staged
/// pages stay in place — only the epoch is new.
pub fn advance_logical_scan_on(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    root_path: &str,
    session: u64,
) -> Result<Option<String>> {
    let (fingerprint, authoritative_root) = source_identity_on(conn, source_id)?;
    if super::model::normalize_path(root_path) != authoritative_root {
        return Ok(None);
    }
    let session_token = i64::try_from(session).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut digest = Sha256::new();
    digest.update(fingerprint.as_bytes());
    digest.update([0]);
    digest.update(authoritative_root.as_bytes());
    digest.update([0]);
    digest.update(session.to_le_bytes());
    let new_epoch = format!("{:x}", digest.finalize());
    let tx = conn.unchecked_transaction()?;
    let current: Option<(String, i64)> = tx
        .query_row(
            "SELECT session_epoch,session_token FROM remote_scan_epoch
             WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((old_epoch, old_token)) = current else {
        tx.rollback()?;
        return Ok(None);
    };
    if old_token == session_token && old_epoch == new_epoch {
        // Same runtime session re-entering: already bound.
        tx.execute(
            "UPDATE remote_scan_state SET status='Running', error_code=NULL
             WHERE source_id=?1 AND generation=?2 AND lower(status) IN ('interrupted','paused','waiting_retry')",
            params![source_id, generation],
        )?;
        tx.commit()?;
        return Ok(Some(new_epoch));
    }
    let rotated = tx.execute(
        "UPDATE remote_scan_epoch SET session_epoch=?1, session_token=?2
         WHERE source_id=?3 AND generation=?4 AND session_epoch=?5 AND session_token=?6",
        params![new_epoch, session_token, source_id, generation, old_epoch, old_token],
    )?;
    if rotated != 1 {
        tx.rollback()?;
        return Ok(None);
    }
    tx.execute(
        "UPDATE remote_scan_state SET status='Running', error_code=NULL
         WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    tx.execute(
        "UPDATE remote_scan_config SET status='running', updated_at=?3
         WHERE source_id=?1 AND generation=?2",
        params![source_id, generation, crate::db::now_ms()],
    )?;
    tx.commit()?;
    Ok(Some(new_epoch))
}

pub fn migrate(conn: &Connection) -> Result<()> {
    for (name, ty) in [
        ("asset_kind", "TEXT"),
        ("content_fingerprint", "TEXT"),
        ("scan_generation", "INTEGER"),
        ("listing_complete", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('library_index') WHERE name=?1)",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE library_index ADD COLUMN {name} {ty}"),
                [],
            )?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS remote_scan_state (source_id TEXT PRIMARY KEY,status TEXT NOT NULL,mode TEXT NOT NULL,generation INTEGER NOT NULL,checkpoint TEXT,last_success_at INTEGER,error_code TEXT);
         CREATE TABLE IF NOT EXISTS remote_listing_state (source_id TEXT NOT NULL,logical_path TEXT NOT NULL,content_fingerprint TEXT,scan_generation INTEGER NOT NULL,listing_complete INTEGER NOT NULL DEFAULT 0,last_checked_at INTEGER,recheck_after INTEGER,unchanged_streak INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(source_id,logical_path));
         CREATE TABLE IF NOT EXISTS remote_cover_dependency (book_key TEXT NOT NULL,dependency_path TEXT NOT NULL,dependency_fingerprint TEXT NOT NULL,profile TEXT NOT NULL,status TEXT NOT NULL,PRIMARY KEY(book_key,dependency_path));
         CREATE TABLE IF NOT EXISTS remote_cover_stage (source_id TEXT NOT NULL,generation INTEGER NOT NULL,book_key TEXT NOT NULL,dependency_path TEXT NOT NULL,dependency_fingerprint TEXT NOT NULL,profile TEXT NOT NULL,session_epoch TEXT NOT NULL DEFAULT '',queue_order INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(source_id,generation,book_key,dependency_path));
         CREATE TABLE IF NOT EXISTS remote_scan_listing_stage (source_id TEXT NOT NULL,generation INTEGER NOT NULL,logical_path TEXT NOT NULL,content_fingerprint TEXT NOT NULL,asset_kind TEXT NOT NULL,entries_json TEXT NOT NULL,incremental INTEGER NOT NULL,session_epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(source_id,generation,logical_path));
         CREATE TABLE IF NOT EXISTS remote_scan_pending (source_id TEXT NOT NULL,generation INTEGER NOT NULL,logical_path TEXT NOT NULL,incremental INTEGER NOT NULL,force_recheck INTEGER NOT NULL DEFAULT 0,session_epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(source_id,generation,logical_path));
        CREATE TABLE IF NOT EXISTS remote_scan_config (source_id TEXT PRIMARY KEY,source_type TEXT NOT NULL,root_path TEXT NOT NULL,mode TEXT NOT NULL,generation INTEGER NOT NULL,status TEXT NOT NULL,updated_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS remote_scan_baseline (source_id TEXT PRIMARY KEY,source_fingerprint TEXT NOT NULL,root_path TEXT NOT NULL,full_generation INTEGER NOT NULL,updated_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS remote_scan_epoch (source_id TEXT NOT NULL,generation INTEGER NOT NULL,source_fingerprint TEXT NOT NULL,root_path TEXT NOT NULL,session_epoch TEXT NOT NULL,session_token INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(source_id,generation));
         CREATE TABLE IF NOT EXISTS remote_cover_partial_cache (book_key TEXT PRIMARY KEY,dependency_fingerprint TEXT NOT NULL,bytes BLOB NOT NULL,updated_at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_remote_listing_source_path ON remote_listing_state(source_id,logical_path);
         CREATE INDEX IF NOT EXISTS idx_remote_cover_book_path ON remote_cover_dependency(book_key,dependency_path);
         CREATE INDEX IF NOT EXISTS idx_remote_stage_generation ON remote_scan_listing_stage(source_id,generation);
         CREATE INDEX IF NOT EXISTS idx_remote_pending_generation ON remote_scan_pending(source_id,generation);",
    )?;
    for (name, ty) in [
        ("last_checked_at", "INTEGER"),
        ("recheck_after", "INTEGER"),
        ("unchanged_streak", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('remote_listing_state') WHERE name=?1)",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE remote_listing_state ADD COLUMN {name} {ty}"),
                [],
            )?;
        }
    }
    super::cover_store::migrate(conn).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error.to_string())))
    })?;
    for table in [
        "remote_cover_stage",
        "remote_scan_listing_stage",
        "remote_scan_pending",
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='session_epoch')",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN session_epoch TEXT NOT NULL DEFAULT ''"),
                [],
            )?;
        }
    }
    let stage_has_queue_order: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('remote_cover_stage') WHERE name='queue_order')",
        [],
        |row| row.get(0),
    )?;
    if !stage_has_queue_order {
        conn.execute(
            "ALTER TABLE remote_cover_stage ADD COLUMN queue_order INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    let pending_has_force_recheck: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('remote_scan_pending') WHERE name='force_recheck')",
        [],
        |row| row.get(0),
    )?;
    if !pending_has_force_recheck {
        conn.execute(
            "ALTER TABLE remote_scan_pending ADD COLUMN force_recheck INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    let epoch_has_token: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('remote_scan_epoch') WHERE name='session_token')",
        [],
        |row| row.get(0),
    )?;
    if !epoch_has_token {
        conn.execute(
            "ALTER TABLE remote_scan_epoch ADD COLUMN session_token INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    // Logical scan state machine + per-directory task state.
    let mut added_stage_directory_complete = false;
    for (table, column, definition) in [
        ("remote_scan_pending", "cursor", "TEXT"),
        ("remote_scan_pending", "resumed_pages", "INTEGER NOT NULL DEFAULT 0"),
        ("remote_scan_pending", "copy_generation", "INTEGER") ,
        ("remote_scan_listing_stage", "directory_complete", "INTEGER NOT NULL DEFAULT 1"),
        ("remote_scan_listing_stage", "completion_verified", "INTEGER NOT NULL DEFAULT 0"),
        ("remote_scan_listing_stage", "force_recheck", "INTEGER NOT NULL DEFAULT 0"),
        ("remote_scan_listing_stage", "descend_children", "INTEGER NOT NULL DEFAULT 1"),
        ("remote_listing_state", "completion_verified", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            params![table, column],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
            if table == "remote_scan_listing_stage" && column == "directory_complete" {
                added_stage_directory_complete = true;
            }
        }
    }
    // Pre-P2 rows staged by older builds always represented a full directory.
    // Only the one-time ALTER that introduced the column may promote them;
    // new partial progress never lives in this table at all.
    if added_stage_directory_complete {
        conn.execute(
            "UPDATE remote_scan_listing_stage SET directory_complete=1 WHERE directory_complete=0",
            [],
        )?;
    }
    // Natural sort key on published/preview rows and the parent lookup index
    // used by the bounded directory read path.  Existing rows start NULL and
    // are filled lazily by the next publish; the read path handles NULL.
    for (table, column, definition) in
        [("library_index", "sort_key", "TEXT"), ("remote_scan_preview", "sort_key", "TEXT")]
    {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            params![table, column],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_library_index_parent_order
            ON library_index(source_id, parent_id, sort_key, name, id);
         CREATE INDEX IF NOT EXISTS idx_library_index_parent
            ON library_index(source_id, parent_id);
         CREATE INDEX IF NOT EXISTS idx_remote_preview_parent_order
            ON remote_scan_preview(source_id, generation, parent_asset_id);",
    )?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS remote_scan_run (
            source_id TEXT PRIMARY KEY,
            logical_scan_id INTEGER NOT NULL,
            state TEXT NOT NULL,
            error_codes TEXT NOT NULL DEFAULT '',
            not_before INTEGER NOT NULL DEFAULT 0,
            paused_by_retry INTEGER NOT NULL DEFAULT 0,
            error_code TEXT,
            updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS remote_scan_dir_task (
            source_id TEXT NOT NULL,
            logical_scan_id INTEGER NOT NULL,
            logical_path TEXT NOT NULL,
            state TEXT NOT NULL,
            attempt INTEGER NOT NULL DEFAULT 0,
            error_code TEXT,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY(source_id,logical_scan_id,logical_path)
         );
         CREATE TABLE IF NOT EXISTS remote_scan_directory_route (
            source_id TEXT NOT NULL,
            logical_path TEXT NOT NULL,
            provider_path TEXT NOT NULL,
            generation INTEGER NOT NULL,
            session_epoch TEXT NOT NULL DEFAULT '',
            PRIMARY KEY(source_id,logical_path)
         );
         CREATE INDEX IF NOT EXISTS idx_remote_dir_task_scan
            ON remote_scan_dir_task(source_id,logical_scan_id,state);
         CREATE TABLE IF NOT EXISTS remote_deletion_evidence (
            source_id TEXT NOT NULL,
            generation INTEGER NOT NULL,
            evidence_kind TEXT NOT NULL,
            recorded_at INTEGER NOT NULL,
            PRIMARY KEY(source_id,generation)
         );
         CREATE TABLE IF NOT EXISTS remote_scan_schema_migrations (
            name TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
         );
         -- P2 durable page progress. These two tables are intentionally new:
         -- older builds only know remote_scan_listing_stage, which keeps the
         -- legacy contract: one row = one complete staged directory.
         CREATE TABLE IF NOT EXISTS remote_scan_dir_progress (
            source_id TEXT NOT NULL,
            generation INTEGER NOT NULL,
            logical_path TEXT NOT NULL,
            session_epoch TEXT NOT NULL DEFAULT '',
            incremental INTEGER NOT NULL DEFAULT 0,
            force_recheck INTEGER NOT NULL DEFAULT 0,
            asset_kind TEXT NOT NULL DEFAULT 'PlainDir',
            page_count INTEGER NOT NULL DEFAULT 0,
            next_cursor TEXT,
            resumed_pages INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(source_id,generation,logical_path)
         );
         CREATE TABLE IF NOT EXISTS remote_scan_listing_pages (
            source_id TEXT NOT NULL,
            generation INTEGER NOT NULL,
            logical_path TEXT NOT NULL,
            page_index INTEGER NOT NULL,
            page_fingerprint TEXT NOT NULL,
            entries_json TEXT NOT NULL,
            created_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(source_id,generation,logical_path,page_index)
         );
         CREATE INDEX IF NOT EXISTS idx_remote_listing_pages_progress
            ON remote_scan_listing_pages(source_id,generation,logical_path,page_index);
         CREATE INDEX IF NOT EXISTS idx_remote_dir_progress_gen
            ON remote_scan_dir_progress(source_id,generation);",
    )?;
    let p2_page_stage_migrated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM remote_scan_schema_migrations WHERE name='p2-page-stage-v1')",
        [],
        |row| row.get(0),
    )?;
    if !p2_page_stage_migrated {
        // The prototype stored partial pages in the legacy table and kept
        // cursors only in memory/an unreliable pending column. On the first
        // execution of this migration discard those untrusted partial rows
        // (old-schema rows promoted by ALTER carry directory_complete=1 and
        // are NOT touched) and clear unreliable pending cursors. The frontier
        // rebuild re-lists affected directories from scratch.
        conn.execute(
            "DELETE FROM remote_scan_listing_stage WHERE directory_complete=0",
            [],
        )?;
        conn.execute(
            "UPDATE remote_scan_pending SET cursor=NULL,resumed_pages=0",
            [],
        )?;
        conn.execute(
            "INSERT INTO remote_scan_schema_migrations(name,applied_at) VALUES('p2-page-stage-v1',?1)",
            params![crate::db::now_ms()],
        )?;
    }
    // Never promote legacy-table rows again after the one-time migration.
    // From this version on, partial page progress lives ONLY in the new
    // progress/page tables and the legacy table is complete-only by contract.
    Ok(())
}

/// Read (and create) the source-level scan state machine row.
///
/// `state` is one of `SCANNING`, `PAUSED`, `WAITING_RETRY`, `PARTIAL`,
/// `ENUMERATED`, `VERIFIED`, `BLOCKED`, `CANCELLED`. `ENUMERATED` means every
/// reachable directory was listed in this run, but at least one provider did
/// not prove a consistent snapshot; only `VERIFIED` claims a verified whole.
pub struct ScanRunState {
    pub source_id: String,
    pub logical_scan_id: i64,
    pub state: String,
    pub not_before: i64,
    pub paused_by_retry: bool,
    pub error_code: Option<String>,
}

pub fn scan_run_on(conn: &Connection, source_id: &str) -> Result<Option<ScanRunState>> {
    conn.query_row(
        "SELECT source_id,logical_scan_id,state,not_before,paused_by_retry,error_code
         FROM remote_scan_run WHERE source_id=?1",
        [source_id],
        |row| {
            Ok(ScanRunState {
                source_id: row.get(0)?,
                logical_scan_id: row.get(1)?,
                state: row.get(2)?,
                not_before: row.get(3)?,
                paused_by_retry: row.get::<_, i64>(4)? != 0,
                error_code: row.get(5)?,
            })
        },
    )
    .optional()
}

/// Persist the user's independent cover disk budget (bytes).  A value of 0
/// restores the default (512 MiB).  Shared in the settings table so the
/// cover worker reads it on each claim without adding a new API surface.
pub fn cover_disk_budget_bytes_on(conn: &Connection) -> u64 {
    conn.query_row(
        "SELECT value FROM settings WHERE key='remote_cover_disk_budget_bytes'",
        [],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|value| value.trim().parse::<u64>().ok())
    .filter(|value| *value > 0)
    .unwrap_or(super::cover_store::DEFAULT_COVER_DISK_BUDGET_BYTES)
}

pub fn set_cover_disk_budget_bytes_on(conn: &Connection, bytes: u64) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key,value) VALUES('remote_cover_disk_budget_bytes',?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![bytes.to_string()],
    )?;
    Ok(())
}

/// User-initiated full cover pre-generation for a source: queue every comic
/// that does not yet have a ready cover, bounded batch.  Returns created job
/// count.  Ordinary scanning never requires all covers; this is opt-in.
pub fn queue_full_cover_pregeneration_on(
    conn: &Connection,
    source_id: &str,
    profile: &str,
    limit: u32,
) -> Result<u64> {
    let generation: i64 = conn
        .query_row(
            "SELECT COALESCE((SELECT generation FROM remote_scan_state WHERE source_id=?1),1)",
            [source_id],
            |row| row.get(0),
        )
        .unwrap_or(1);
    let session_epoch: String = conn
        .query_row(
            "SELECT COALESCE(session_epoch,'') FROM remote_scan_epoch
             WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get(0),
        )
        .unwrap_or_default();
    let source_fp: String = conn.query_row(
        "SELECT COALESCE(fingerprint,'') FROM book_sources WHERE id=?1",
        [source_id],
        |row| row.get(0),
    )?;
    let now = crate::db::now_ms();
    let limit = limit.clamp(1, 4096) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, COALESCE(content_fingerprint,'') FROM library_index
         WHERE source_id=?1 AND deleted=0
           AND ((entry_type='file' AND asset_kind='ArchiveFile')
                OR (entry_type='dir' AND asset_kind='ImageFolder'))
           AND NOT EXISTS (SELECT 1 FROM remote_cover_job j
                           WHERE j.source_id=?1 AND j.asset_id=library_index.id
                             AND j.selection_revision='default' AND j.profile=?2
                             AND j.state IN ('ready','running','pending'))
         ORDER BY sort_key IS NULL, sort_key, id LIMIT ?3",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![source_id, profile, limit], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut created = 0u64;
    for (asset_id, content_revision) in rows {
        let key = super::cover_model::CoverJobKey {
            source_id: source_id.to_string(),
            asset_id,
            content_revision: if content_revision.is_empty() {
                source_fp.clone()
            } else {
                content_revision
            },
            selection_revision: "default".into(),
            profile: profile.to_string(),
        };
        if super::cover_store::upsert_job_on(
            conn,
            &key,
            super::cover_model::CoverJobState::Pending,
            "background",
            super::cover_store::COVER_PRIORITY_BACKGROUND_FLOOR,
            generation,
            &session_epoch,
            now,
            super::cover_state::CoverJobUpsertCause::Demand,
        )
        .is_ok()
        {
            created += 1;
        }
    }
    Ok(created)
}

pub fn set_scan_run_state_on(
    conn: &Connection,
    source_id: &str,
    logical_scan_id: i64,
    state: &str,
    error_code: Option<&str>,
    not_before: i64,
    paused_by_retry: bool,
) -> Result<()> {
    conn.execute(
        "INSERT INTO remote_scan_run(source_id,logical_scan_id,state,error_code,not_before,paused_by_retry,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(source_id) DO UPDATE SET
           logical_scan_id=excluded.logical_scan_id,
           state=excluded.state,
           error_code=excluded.error_code,
           not_before=excluded.not_before,
           paused_by_retry=excluded.paused_by_retry,
           updated_at=excluded.updated_at",
        params![
            source_id,
            logical_scan_id,
            state,
            error_code,
            not_before,
            paused_by_retry as i64,
            crate::db::now_ms()
        ],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_scan_run_state_fenced(
    conn: &Connection, source_id: &str, generation: i64, epoch: &str,
    state: &str, error_code: Option<&str>, not_before: i64, paused_by_retry: bool,
) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !active_epoch_matches_on(&tx, source_id, generation, epoch)?
        || !current_generation_is_active(&tx, source_id, generation, "Running")? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    set_scan_run_state_on(&tx, source_id, generation, state, error_code, not_before, paused_by_retry)?;
    tx.commit()
}

/// Persist a recoverable worker failure only while its exact epoch is current.
/// No stage, pending work or published view is removed on either path.
pub(crate) fn record_interrupted_fenced(conn: &Connection, source_id: &str, generation: i64, epoch: &str, code: &str) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active_with_epoch(&tx, source_id, generation, "Running", epoch)? { return Err(rusqlite::Error::InvalidQuery); }
    if tx.execute("UPDATE remote_scan_state SET status='interrupted',error_code=?1 WHERE source_id=?2 AND generation=?3 AND status='Running'", params![code,source_id,generation])? != 1 { return Err(rusqlite::Error::InvalidQuery); }
    if tx.execute("UPDATE remote_scan_config SET status='degraded',updated_at=?1 WHERE source_id=?2 AND generation=?3", params![crate::db::now_ms(),source_id,generation])? != 1 { return Err(rusqlite::Error::InvalidQuery); }
    // Retry/auth pauses already recorded WAITING_RETRY or BLOCKED in the run
    // ledger; keep that resumable deadline instead of overwriting it with a
    // generic PAUSED while only the scan_state row becomes interrupted.
    let current_run: Option<String> = tx
        .query_row(
            "SELECT state FROM remote_scan_run WHERE source_id=?1",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    if !matches!(current_run.as_deref(), Some("WAITING_RETRY") | Some("BLOCKED")) {
        set_scan_run_state_on(&tx,source_id,generation,"PAUSED",Some(code),0,false)?;
    }
    tx.commit()
}

/// One-way rebind of a restarted logical scan's persisted frontier: rows of
/// the SAME logical scan (generation) that still carry an earlier fencing
/// epoch are re-tagged to the current epoch after `advance_logical_scan_on`
/// rotated the epoch token.  Runs in ONE immediate transaction that first
/// verifies the epoch is current for this generation and that the scan is
/// `Running`, so a stale worker can never slip its rows into the new epoch.
/// Staged pages are not rewritten (same logical scan, unchanged content);
/// only their epoch tag is aligned.  Pending tasks keep their cursor.
pub fn rebind_resumed_epoch_on(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session_epoch: &str,
) -> Result<usize> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active_with_epoch(&tx, source_id, generation, "Running", session_epoch)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut changed = 0usize;
    for table in [
        "remote_scan_pending",
        "remote_scan_listing_stage",
        "remote_scan_dir_progress",
        "remote_cover_stage",
    ] {
        changed += tx.execute(
            &format!("UPDATE {table} SET session_epoch=?1 WHERE source_id=?2 AND generation=?3 AND session_epoch<>?1"),
            params![session_epoch, source_id, generation],
        )?;
    }
    changed += tx.execute(
        "UPDATE remote_scan_preview SET session_epoch=?1
         WHERE source_id=?2 AND generation=?3 AND session_epoch<>?1",
        params![session_epoch, source_id, generation],
    )?;
    // Cover jobs discovered before the restart were bound to the previous
    // epoch; the cover worker only claims jobs bound to the current epoch,
    // so they must follow the same logical scan to the new fencing epoch.
    // Running jobs are requeued (their old lease is cleared; any late result
    // from the old owner fails the epoch/owner predicate at publish), the
    // same rule `rebind_completed_generation_session` applies.
    changed += tx.execute(
        "UPDATE remote_cover_job SET session_epoch=?1,
                state=CASE WHEN state='running' THEN 'pending' ELSE state END,
                lease_owner=NULL,lease_until=NULL,updated_at=?2
         WHERE source_id=?3 AND generation=?4 AND session_epoch<>?1
           AND state IN ('pending','running','retry_wait','blocked')",
        params![session_epoch, crate::db::now_ms(), source_id, generation],
    )?;
    tx.commit()?;
    Ok(changed)
}

/// Record a directory failure (permanent or retryable) for this logical scan.
pub fn record_directory_failure_on(
    conn: &Connection,
    source_id: &str,
    logical_scan_id: i64,
    logical_path: &str,
    permanent: bool,
    error_code: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO remote_scan_dir_task(source_id,logical_scan_id,logical_path,state,attempt,error_code,updated_at)
         VALUES(?1,?2,?3,?4,1,?5,?6)
         ON CONFLICT(source_id,logical_scan_id,logical_path) DO UPDATE SET
           state=CASE WHEN excluded.state='failed' THEN 'failed' ELSE remote_scan_dir_task.state END,
           attempt=remote_scan_dir_task.attempt+1,
           error_code=excluded.error_code,
           updated_at=excluded.updated_at",
        params![
            source_id,
            logical_scan_id,
            super::model::normalize_path(logical_path),
            if permanent { "failed" } else { "waiting_retry" },
            error_code,
            crate::db::now_ms()
        ],
    )?;
    Ok(())
}

/// Count directories in a given failure state for this logical scan.
pub fn count_directory_state_on(
    conn: &Connection,
    source_id: &str,
    logical_scan_id: i64,
    state: &str,
) -> Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM remote_scan_dir_task
         WHERE source_id=?1 AND logical_scan_id=?2 AND state=?3",
        params![source_id, logical_scan_id, state],
        |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
    )
}

/// Count directories that failed permanently in this logical scan.
pub fn count_permanent_directory_failures_on(
    conn: &Connection,
    source_id: &str,
    logical_scan_id: i64,
) -> Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM remote_scan_dir_task
         WHERE source_id=?1 AND logical_scan_id=?2 AND state='failed'",
        params![source_id, logical_scan_id],
        |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
    )
}

/// A previously recorded failure was resolved by a successful re-list.
pub fn clear_directory_failure_on(
    conn: &Connection,
    source_id: &str,
    logical_scan_id: i64,
    logical_path: &str,
) -> Result<()> {
    conn.execute(
        "DELETE FROM remote_scan_dir_task
         WHERE source_id=?1 AND logical_scan_id=?2 AND logical_path=?3",
        params![
            source_id,
            logical_scan_id,
            super::model::normalize_path(logical_path)
        ],
    )?;
    Ok(())
}

/// Return whether this source has a successful full-scan baseline for its
/// current identity and authoritative root. The identity binding is
/// intentional: an old baseline must not authorize incremental scans after a
/// source is edited or a 115/Quark root folder changes.
pub fn has_full_scan_baseline(conn: &Connection, source_id: &str) -> Result<bool> {
    let (fingerprint, root) = source_identity_on(conn, source_id)?;
    conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM remote_scan_baseline
           WHERE source_id=?1 AND source_fingerprint=?2 AND root_path=?3
         )",
        params![source_id, fingerprint, root],
        |row| row.get(0),
    )
}

/// Persist proof that a full scan completed for the current source identity.
/// Callers must invoke this only after the staged listing has been published
/// and all cover tasks have reached their terminal state.
pub fn mark_full_scan_succeeded(conn: &Connection, source_id: &str, generation: i64) -> Result<()> {
    let (fingerprint, root) = source_identity_on(conn, source_id)?;
    conn.execute(
        "INSERT INTO remote_scan_baseline(source_id,source_fingerprint,root_path,full_generation,updated_at)
         VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(source_id) DO UPDATE SET
           source_fingerprint=excluded.source_fingerprint,
           root_path=excluded.root_path,
           full_generation=excluded.full_generation,
           updated_at=excluded.updated_at
         WHERE excluded.full_generation >= remote_scan_baseline.full_generation",
        params![source_id, fingerprint, root, generation, crate::db::now_ms()],
    )?;
    Ok(())
}

/// Bind one scan generation to the concrete source/account session that
/// produced it.  Legacy scans have no row here and therefore cannot prove a
/// deletion after upgrading.
/// Backfill `sort_key` for legacy rows (bounded batch).  Returns how many
/// rows were updated; callers may loop until it returns 0.
pub fn backfill_library_index_sort_keys_on(conn: &Connection, source_id: &str) -> Result<usize> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, name FROM library_index
             WHERE source_id=?1 AND sort_key IS NULL LIMIT 500",
        )?;
        let mapped = stmt
            .query_map([source_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        mapped
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    for (id, name) in &rows {
        tx.execute(
            "UPDATE library_index SET sort_key=?1 WHERE id=?2",
            params![crate::db::natural_sort_key(name), id],
        )?;
    }
    tx.commit()?;
    Ok(rows.len())
}

pub fn bind_scan_epoch(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    root_path: &str,
    session: u64,
) -> Result<String> {
    let (fingerprint, authoritative_root) = source_identity_on(conn, source_id)?;
    let root_path = super::model::normalize_path(root_path);
    if root_path != authoritative_root {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut digest = Sha256::new();
    digest.update(fingerprint.as_bytes());
    digest.update([0]);
    digest.update(root_path.as_bytes());
    digest.update([0]);
    digest.update(session.to_le_bytes());
    let session_epoch = format!("{:x}", digest.finalize());
    let session_token = i64::try_from(session).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let previous: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT source_fingerprint,root_path,session_epoch,session_token FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if let Some(previous) = previous {
        if previous
            != (
                fingerprint.clone(),
                root_path.clone(),
                session_epoch.clone(),
                session_token,
            )
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        return Ok(session_epoch);
    }
    conn.execute(
        "INSERT INTO remote_scan_epoch(source_id,generation,source_fingerprint,root_path,session_epoch,session_token) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            source_id,
            generation,
            fingerprint,
            root_path,
            session_epoch,
            session_token
        ],
    )?;
    Ok(session_epoch)
}

/// Rebind a completed authoritative generation to the current in-memory
/// provider session after an application restart. Session handles are not
/// persisted, but route/job identities are; without this one-time rebinding
/// a visible cover request would enqueue work against the expired epoch and
/// the new worker would (correctly) refuse to claim it.
///
/// Only a terminal Succeeded generation with an unchanged source identity
/// may be rebound. Running/failed generations remain tied to their original
/// epoch so a stale worker cannot publish into a new session accidentally.
pub fn rebind_completed_generation_session(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session: u64,
) -> Result<Option<String>> {
    if session == 0 || source_id.trim().is_empty() {
        return Ok(None);
    }
    let (fingerprint, root) = source_identity_on(conn, source_id)?;
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM remote_scan_state WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get(0),
        )
        .optional()?;
    if status.as_deref() != Some("Succeeded") {
        return Ok(None);
    }
    let previous: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT source_fingerprint,root_path,session_epoch,session_token
             FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((previous_fingerprint, previous_root, previous_epoch, previous_token)) = previous
    else {
        return Ok(None);
    };
    if previous_fingerprint != fingerprint || previous_root != root {
        return Ok(None);
    }
    let token = i64::try_from(session).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut digest = Sha256::new();
    digest.update(fingerprint.as_bytes());
    digest.update([0]);
    digest.update(root.as_bytes());
    digest.update([0]);
    digest.update(session.to_le_bytes());
    let new_epoch = format!("{:x}", digest.finalize());
    if previous_epoch == new_epoch && previous_token == token {
        return Ok(Some(new_epoch));
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE remote_scan_epoch SET session_epoch=?1,session_token=?2
         WHERE source_id=?3 AND generation=?4",
        params![new_epoch, token, source_id, generation],
    )?;
    tx.execute(
        "UPDATE remote_asset_route SET session_epoch=?1,route_revision=?2
         WHERE source_id=?3 AND generation=?4",
        params![new_epoch, crate::db::now_ms(), source_id, generation],
    )?;
    // Pending/retry work is safe to hand to the new authenticated worker.
    // Running work is requeued after clearing the old lease; any in-flight
    // result from the old session fails the epoch/owner predicate at publish.
    tx.execute(
        "UPDATE remote_cover_job SET session_epoch=?1,
                state=CASE WHEN state='running' THEN 'pending' ELSE state END,
                lease_owner=NULL,lease_until=NULL,updated_at=?2
         WHERE source_id=?3 AND generation=?4
           AND state IN ('pending','running','retry_wait')",
        params![new_epoch, crate::db::now_ms(), source_id, generation],
    )?;
    tx.execute(
        "UPDATE remote_cover_stage SET session_epoch=?1
         WHERE source_id=?2 AND generation=?3",
        params![new_epoch, source_id, generation],
    )?;
    tx.commit()?;
    Ok(Some(new_epoch))
}

pub(crate) fn invalidate_source_proof_on(conn: &Connection, source_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM remote_scan_epoch WHERE source_id=?1",
        [source_id],
    )?;
    // A source edit changes the identity/root against which a full scan was
    // proven. Remove the marker eagerly so an old baseline can never enable
    // an incremental scan for the new connection.
    conn.execute(
        "DELETE FROM remote_scan_baseline WHERE source_id=?1",
        [source_id],
    )?;
    conn.execute(
        "UPDATE remote_scan_state SET status='Failed',error_code='sourceChanged' WHERE source_id=?1",
        [source_id],
    )?;
    // The new identity/root is a different scan: the old logical scan's
    // ledger and directory failures belong to the previous source identity.
    let _ = conn.execute(
        "DELETE FROM remote_scan_run WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_dir_task WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_pending WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_listing_stage WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_listing_pages WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_dir_progress WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_cover_stage WHERE source_id=?1",
        [source_id],
    );
    let _ = conn.execute(
        "DELETE FROM remote_scan_preview WHERE source_id=?1",
        [source_id],
    );
    Ok(())
}

pub fn load_checkpoint(conn: &Connection, source_id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT checkpoint FROM remote_scan_state WHERE source_id=?1",
        [source_id],
        |row| row.get::<_, Option<String>>(0),
    )
    .or_else(|error| {
        if matches!(error, rusqlite::Error::QueryReturnedNoRows) {
            Ok(None)
        } else {
            Err(error)
        }
    })
}

pub fn mark_scan_status(conn: &Connection, state: &RemoteScanState) -> Result<()> {
    if !source_epoch_matches_on(conn, &state.source_id, state.generation)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT generation,status FROM remote_scan_state WHERE source_id=?1",
            [&state.source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((generation, status)) = existing {
        if generation > state.generation
            || (generation == state.generation
                && matches!(status.as_str(), "Cancelled" | "Succeeded" | "Failed"))
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    let changed = conn.execute(
        "INSERT INTO remote_scan_state(source_id,status,mode,generation,checkpoint,last_success_at,error_code) VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(source_id) DO UPDATE SET status=excluded.status,mode=excluded.mode,generation=excluded.generation,checkpoint=excluded.checkpoint,last_success_at=excluded.last_success_at,error_code=excluded.error_code
         WHERE excluded.generation > remote_scan_state.generation
            OR (excluded.generation = remote_scan_state.generation AND remote_scan_state.status NOT IN ('Cancelled','Succeeded','Failed'))",
        params![state.source_id, format!("{:?}", state.status), format!("{:?}", state.mode), state.generation, state.checkpoint, state.last_success_at, state.error_code],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}

/// Commit a worker checkpoint only while its exact epoch is current.
#[allow(dead_code)]
pub(crate) fn mark_scan_status_fenced(conn: &Connection, state: &RemoteScanState, epoch: &str) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active_with_epoch(&tx, &state.source_id, state.generation, "Running", epoch)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    mark_scan_status(&tx, state)?;
    tx.commit()
}
fn upsert_listing_on(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    complete: bool,
    completion_verified: bool,
) -> Result<()> {
    let source_fp: String = conn.query_row(
        "SELECT fingerprint FROM book_sources WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
        [source_id],
        |row| row.get(0),
    )?;
    // A few legacy fixtures (and databases created by pre-source-type builds)
    // do not have the `type` column.  Route identity remains valid; use an
    // explicit neutral provider id until the next real listing supplies it.
    let has_type: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('book_sources') WHERE name='type')",
        [],
        |row| row.get(0),
    )?;
    let provider_id: String = if has_type {
        conn.query_row(
            "SELECT type FROM book_sources WHERE id=?1",
            [source_id],
            |row| row.get(0),
        )?
    } else {
        "unknown".to_string()
    };
    let session_epoch: String = conn
        .query_row(
            "SELECT COALESCE(session_epoch,'') FROM remote_scan_epoch
             WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default();
    let now = crate::db::now_ms();
    let normalized_path = super::model::normalize_path(path);
    let previous: Option<(Option<String>, bool, i64)> = conn
        .query_row(
            "SELECT content_fingerprint,listing_complete,unchanged_streak
             FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2",
            params![source_id, &normalized_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let unchanged = previous
        .as_ref()
        .is_some_and(|(prior_fp, prior_complete, _)| {
            *prior_complete && prior_fp.as_deref() == Some(fingerprint)
        });
    let unchanged_streak = if unchanged {
        previous
            .as_ref()
            .map(|(_, _, streak)| streak.saturating_add(1).min(5))
            .unwrap_or(0)
    } else {
        0
    };
    let recheck_after =
        now + listing_recheck_interval_ms(source_id, &normalized_path, unchanged_streak);
    if unchanged {
        // 目录指纹未变：只推进 listing_state 与 route 的 generation/session 对齐，
        // 不重写 library_index / 目录封面、不 bump view_revision —— 海报墙和
        // 封面卡片不会因为一次“什么都没变”的增量扫描而重复刷新。
        conn.execute(
            "UPDATE remote_listing_state
                SET scan_generation=?3,last_checked_at=?4,recheck_after=?5,unchanged_streak=?6,completion_verified=?7
              WHERE source_id=?1 AND logical_path=?2",
            params![
                source_id,
                normalized_path,
                generation,
                now,
                recheck_after,
                unchanged_streak,
                completion_verified as i64
            ],
        )?;
        for entry in entries {
            let logical_path = super::model::normalize_path(&entry.logical_path);
            let id = crate::db::library_index_id(&source_fp, &logical_path);
            let parent = logical_path.rfind('/').map(|index| {
                if index == 0 {
                    "/"
                } else {
                    &logical_path[..index]
                }
            });
            let parent_id = parent.map(|value| crate::db::library_index_id(&source_fp, value));
            let changed = conn.execute(
                "UPDATE remote_asset_route
                    SET parent_asset_id=?1,
                        provider_id=?2,
                        provider_file_id=COALESCE(?3,provider_file_id),
                        generation=?4,
                        session_epoch=?5,
                        route_revision=?6
                  WHERE source_id=?7 AND asset_id=?8 AND generation <= ?4",
                params![
                    parent_id,
                    provider_id,
                    entry.provider_path.as_deref(),
                    generation,
                    session_epoch,
                    now,
                    source_id,
                    id
                ],
            )?;
            if changed == 0 {
                super::cover_store::upsert_route_on(
                    conn,
                    source_id,
                    &id,
                    &logical_path,
                    parent_id.as_deref(),
                    &provider_id,
                    entry.provider_path.as_deref(),
                    &source_fp,
                    generation,
                    &session_epoch,
                    now,
                )?;
            }
        }
        return Ok(());
    }
    for entry in entries {
        let logical_path = super::model::normalize_path(&entry.logical_path);
        let id = crate::db::library_index_id(&source_fp, &logical_path);
        let parent = logical_path.rfind('/').map(|index| {
            if index == 0 {
                "/"
            } else {
                &logical_path[..index]
            }
        });
        let parent_id = parent.map(|value| crate::db::library_index_id(&source_fp, value));
        let child_fingerprint = entry_fingerprint(std::slice::from_ref(entry));
        conn.execute(
            "INSERT INTO library_index(id,source_id,parent_id,name,path,entry_type,size,modified_at,asset_kind,content_fingerprint,scan_generation,listing_complete,deleted,updated_at,sort_key)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0,?13,?14)
             ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id,name=excluded.name,size=excluded.size,modified_at=excluded.modified_at,asset_kind=excluded.asset_kind,content_fingerprint=excluded.content_fingerprint,scan_generation=excluded.scan_generation,listing_complete=excluded.listing_complete,deleted=0,updated_at=excluded.updated_at,sort_key=excluded.sort_key",
            params![id, source_id, parent_id, entry.name, logical_path, if entry.is_dir { "dir" } else { "file" }, entry.size.map(|value| value as i64), entry.mtime, format!("{:?}", entry.asset_kind), child_fingerprint, generation, complete as i64, now, crate::db::natural_sort_key(&entry.name)],
        )?;
        super::cover_store::upsert_route_on(
            conn,
            source_id,
            &id,
            &logical_path,
            parent
                .map(|value| crate::db::library_index_id(&source_fp, value))
                .as_deref(),
            &provider_id,
            entry.provider_path.as_deref(),
            &source_fp,
            generation,
            &session_epoch,
            now,
        )?;
    }
    conn.execute(
        "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete,last_checked_at,recheck_after,unchanged_streak,completion_verified)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(source_id,logical_path) DO UPDATE SET
           content_fingerprint=excluded.content_fingerprint,
           scan_generation=excluded.scan_generation,
           listing_complete=excluded.listing_complete,
           last_checked_at=excluded.last_checked_at,
           recheck_after=excluded.recheck_after,
           unchanged_streak=excluded.unchanged_streak,
           completion_verified=excluded.completion_verified",
        params![
            source_id,
            normalized_path,
            fingerprint,
            generation,
            complete as i64,
            now,
            recheck_after,
            unchanged_streak,
            completion_verified as i64
        ],
    )?;
    let view_revision =
        super::cover_store::bump_view_revision_on(conn, source_id, generation, now)?;
    let directory_kind = super::model::classify_directory(entries);
    upsert_directory_cover_on(
        conn,
        source_id,
        &super::model::normalize_path(path),
        entries,
        directory_kind,
        view_revision,
    )?;
    Ok(())
}

/// Persist the direct representative discovered while a directory listing is
/// published.  The catalog query remains read-only and can still derive a
/// descendant representative when only nested directories are available.
/// Explicit user selections are never overwritten by a later natural-order
/// refresh while the selected asset is still live.
fn upsert_directory_cover_on(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
    entries: &[RemoteEntry],
    asset_kind: RemoteAssetKind,
    revision: i64,
) -> Result<()> {
    let source_fp: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM book_sources WHERE id=?1",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(source_fp) = source_fp.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    let directory_asset_id = crate::db::library_index_id(&source_fp, logical_path);
    let is_directory: bool = conn
        .query_row(
            "SELECT entry_type='dir' FROM library_index WHERE source_id=?1 AND id=?2",
            params![source_id, directory_asset_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if !is_directory {
        // The configured root may not have a synthetic library_index row.
        return Ok(());
    }
    let selected: Option<String> = conn
        .query_row(
            "SELECT representative_asset_id FROM remote_directory_cover
             WHERE source_id=?1 AND directory_asset_id=?2 AND selection_reason='user_explicit'",
            params![source_id, directory_asset_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if selected.is_some() {
        return Ok(());
    }
    let preferred = match asset_kind {
        RemoteAssetKind::ImageFolder => Some(RemoteAssetKind::ImageFile),
        RemoteAssetKind::ContainerDir => Some(RemoteAssetKind::ArchiveFile),
        _ => None,
    };
    let mut candidates = entries
        .iter()
        .filter(|entry| preferred.is_some_and(|kind| entry.asset_kind == kind && !entry.is_dir))
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| {
        crate::util::natural_cmp(&a.name, &b.name).then_with(|| a.logical_path.cmp(&b.logical_path))
    });
    let representative = candidates.first().map(|entry| {
        crate::db::library_index_id(
            &source_fp,
            &super::model::normalize_path(&entry.logical_path),
        )
    });
    conn.execute(
        "INSERT INTO remote_directory_cover(
             source_id,directory_asset_id,representative_asset_id,
             selection_reason,revision,completeness)
         VALUES(?1,?2,?3,'natural_order',?4,?5)
         ON CONFLICT(source_id,directory_asset_id) DO UPDATE SET
             representative_asset_id=excluded.representative_asset_id,
             selection_reason=excluded.selection_reason,
             revision=excluded.revision,
             completeness=excluded.completeness
         WHERE remote_directory_cover.selection_reason <> 'user_explicit'",
        params![
            source_id,
            directory_asset_id,
            representative,
            revision,
            if representative.is_some() {
                "complete"
            } else {
                "pending"
            },
        ],
    )?;
    Ok(())
}

pub fn upsert_complete_listing(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    complete: bool,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    upsert_listing_on(
        &tx,
        source_id,
        path,
        entries,
        generation,
        fingerprint,
        complete,
        false,
    )?;
    tx.commit()
}

/// Adaptive directory TTL: stable directories back off exponentially (15m →
/// 30m → 1h … 8h, capped 12h) with deterministic ±10% jitter so a large tree
/// does not expire every directory at the same instant. Manual force_recheck
/// bypasses TTL in the engine.
fn listing_recheck_interval_ms(source_id: &str, path: &str, unchanged_streak: i64) -> i64 {
    const BASE_MS: i64 = 15 * 60 * 1000;
    const CAP_MS: i64 = 12 * 60 * 60 * 1000;
    let exp = unchanged_streak.clamp(0, 5) as u32;
    let interval = (BASE_MS.saturating_mul(1_i64 << exp)).min(CAP_MS);
    let hash = crate::cache::stable_hash(&format!("{source_id}|{path}"));
    let bucket =
        u64::from_str_radix(&hash.chars().take(8).collect::<String>(), 16).unwrap_or(0) % 21;
    // bucket ∈ 0..=20 → ±10%
    let delta = interval.saturating_mul(bucket as i64) / 200 - interval / 20;
    (interval + delta).clamp(BASE_MS / 2, CAP_MS)
}

/// Source-level deep sweep cadence. Automatic incremental scans are shallow
/// (root-only unless the root listing changed); a full recursive walk runs at
/// most once per this interval (manual refresh bypasses it).
pub const DEEP_SWEEP_INTERVAL_MS: i64 = 12 * 60 * 60 * 1000;

/// Whether the source has no complete non-root directory check newer than
/// `DEEP_SWEEP_INTERVAL_MS`. Root-only shallow scans update only the root
/// listing row, so the newest non-root `last_checked_at` tracks deep sweeps.
pub fn deep_sweep_due_on(
    conn: &Connection,
    source_id: &str,
    root_logical_path: &str,
    now_ms: i64,
) -> Result<bool> {
    let root = super::model::normalize_path(root_logical_path);
    let latest: Option<i64> = conn.query_row(
        "SELECT MAX(last_checked_at) FROM remote_listing_state
         WHERE source_id=?1 AND logical_path<>?2 AND listing_complete=1",
        params![source_id, root],
        |row| row.get::<_, Option<i64>>(0),
    )?;
    Ok(match latest {
        Some(ts) => now_ms.saturating_sub(ts) >= DEEP_SWEEP_INTERVAL_MS,
        None => true,
    })
}

/// Return whether an incremental walk should re-list a directory whose
/// parent fingerprint did not change.  A missing/incomplete row is always
/// due; otherwise the durable TTL controls the next check.  The caller may
/// use `now_ms` from its injected clock in tests, while production passes the
/// shared database clock.
pub fn directory_recheck_due(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
    now_ms: i64,
) -> Result<bool> {
    let path = super::model::normalize_path(logical_path);
    let row: Option<(bool, Option<i64>)> = conn
        .query_row(
            "SELECT listing_complete,recheck_after
             FROM remote_listing_state
             WHERE source_id=?1 AND logical_path=?2",
            params![source_id, path],
            |row| Ok((row.get::<_, i64>(0)? != 0, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((true, Some(recheck_after))) => recheck_after <= now_ms,
        _ => true,
    })
}

#[cfg(test)]
mod directory_recheck_tests {
    use super::*;
    use std::collections::HashSet;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE remote_listing_state(
                source_id TEXT NOT NULL,
                logical_path TEXT NOT NULL,
                listing_complete INTEGER NOT NULL,
                recheck_after INTEGER,
                PRIMARY KEY(source_id, logical_path)
            );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn missing_or_incomplete_directory_is_due() {
        let conn = db();
        assert!(directory_recheck_due(&conn, "s", "/new", 0).unwrap());
        conn.execute(
            "INSERT INTO remote_listing_state VALUES('s','/partial',0,NULL)",
            [],
        )
        .unwrap();
        assert!(directory_recheck_due(&conn, "s", "/partial", 0).unwrap());
    }

    #[test]
    fn complete_directory_obeys_recheck_after() {
        let conn = db();
        conn.execute(
            "INSERT INTO remote_listing_state VALUES('s','/fresh',1,100)",
            [],
        )
        .unwrap();
        assert!(!directory_recheck_due(&conn, "s", "/fresh", 99).unwrap());
        assert!(directory_recheck_due(&conn, "s", "/fresh", 100).unwrap());
    }

    #[test]
    fn adaptive_ttl_grows_by_streak_and_is_jittered_per_path() {
        let base0 = listing_recheck_interval_ms("s", "/a", 0);
        let base1 = listing_recheck_interval_ms("s", "/a", 1);
        let base2 = listing_recheck_interval_ms("s", "/a", 2);
        let capped = listing_recheck_interval_ms("s", "/a", 9);
        let base_floor = 15 * 60 * 1000;
        assert!((base_floor * 9 / 10..=base_floor * 11 / 10).contains(&base0));
        assert!(base1 > base0);
        assert!(base2 > base1);
        assert!(capped <= 12 * 60 * 60 * 1000);
        // deterministic per source/path
        assert_eq!(base2, listing_recheck_interval_ms("s", "/a", 2));
        // jitter varies across paths (avoid synchronized expiry)
        let variants: HashSet<i64> = (0..20)
            .map(|index| listing_recheck_interval_ms("s", &format!("/dir-{index}"), 2))
            .collect();
        assert!(variants.len() > 1);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn stage_complete_listing(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    incremental: bool,
    session_epoch: &str,
) -> Result<()> {
    stage_listing_page_with(
        conn,
        source_id,
        path,
        entries,
        generation,
        fingerprint,
        asset_kind,
        incremental,
        session_epoch,
        true,
    )
}

/// Replace (not merge) the staged listing of one directory.  Used the first
/// time a directory is staged by a scan; resuming a directory page budget
/// mid-way goes through `stage_listing_page_with` with `directory_complete`
/// true only when the directory's final page has been folded in.
pub fn stage_listing_replace(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    incremental: bool,
    session_epoch: &str,
    directory_complete: bool,
) -> Result<()> {
    stage_listing_replace_verified(
        conn,
        source_id,
        path,
        entries,
        generation,
        fingerprint,
        asset_kind,
        incremental,
        session_epoch,
        directory_complete,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn stage_listing_replace_verified(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    incremental: bool,
    session_epoch: &str,
    directory_complete: bool,
    completion_verified: bool,
) -> Result<()> {
    // Legacy stage table is COMPLETE-only. Partial pages must be committed
    // through commit_listing_page_fenced into the P2 progress/page tables.
    if !directory_complete {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let conn = &tx;
    if source_schema_has_proof_fields(conn)?
        && !current_generation_is_active_with_epoch(
            conn,
            source_id,
            generation,
            "Running",
            session_epoch,
        )?
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let session_epoch = if source_schema_has_proof_fields(conn)? {
        session_epoch.to_string()
    } else {
        String::new()
    };
    let json = serde_json::to_string(entries)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete,completion_verified) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(source_id,generation,logical_path) DO UPDATE SET content_fingerprint=excluded.content_fingerprint,asset_kind=excluded.asset_kind,entries_json=excluded.entries_json,incremental=excluded.incremental,session_epoch=excluded.session_epoch,directory_complete=excluded.directory_complete,completion_verified=excluded.completion_verified",
        params![source_id, generation, super::model::normalize_path(path), fingerprint, format!("{:?}", asset_kind), json, incremental as i64, session_epoch, directory_complete as i64, completion_verified as i64],
    )?;
    tx.commit()
}

/// Persist the entries observed for `path` so far.  A restarted epoch of the
/// same logical scan re-lists a directory from the beginning (or an earlier
/// page) if its page cursor is gone; entries already staged by an earlier
/// epoch of this scan are therefore *merged* by logical path instead of being
/// replaced by only the new page (that would silently drop already committed
/// progress).  `directory_complete=false` means more pages remain.
#[allow(clippy::too_many_arguments)]
pub fn stage_listing_page_with(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    incremental: bool,
    session_epoch: &str,
    directory_complete: bool,
) -> Result<()> {
    stage_listing_page_verified(
        conn,
        source_id,
        path,
        entries,
        generation,
        fingerprint,
        asset_kind,
        incremental,
        session_epoch,
        directory_complete,
        false,
    )
}

/// As `stage_listing_page_with` but records whether the directory's
/// end-of-listing was proven by the provider (`completion_verified`).
#[allow(clippy::too_many_arguments)]
pub fn stage_listing_page_verified(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    fingerprint: &str,
    asset_kind: RemoteAssetKind,
    incremental: bool,
    session_epoch: &str,
    directory_complete: bool,
    completion_verified: bool,
) -> Result<()> {
    // Legacy stage table is COMPLETE-only. Partial pages must be committed
    // through commit_listing_page_fenced into the P2 progress/page tables.
    if !directory_complete {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let conn = &tx;
    if source_schema_has_proof_fields(conn)?
        && !current_generation_is_active_with_epoch(
            conn,
            source_id,
            generation,
            "Running",
            session_epoch,
        )?
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let session_epoch = if source_schema_has_proof_fields(conn)? {
        session_epoch.to_string()
    } else {
        String::new()
    };
    let normalized_path = super::model::normalize_path(path);
    let existing_json: Option<String> = conn
        .query_row(
            "SELECT entries_json FROM remote_scan_listing_stage
             WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, normalized_path],
            |row| row.get(0),
        )
        .optional()?;
    let mut merged = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |entry: &RemoteEntry| {
        let logical = super::model::normalize_path(&entry.logical_path);
        if seen.insert(logical) {
            merged.push(entry.clone());
        }
    };
    if let Some(json) = existing_json.as_deref() {
        let previous = serde_json::from_str::<Vec<RemoteEntry>>(json).map_err(|error|
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error)))?;
        for entry in &previous { push(entry); }
    }
    for entry in entries {
        push(entry);
    }
    let json = serde_json::to_string(&merged)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    let completion_flag = if directory_complete { 1_i64 } else { 0_i64 };
    conn.execute(
        "INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete,completion_verified) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(source_id,generation,logical_path) DO UPDATE SET content_fingerprint=excluded.content_fingerprint,asset_kind=excluded.asset_kind,entries_json=excluded.entries_json,incremental=excluded.incremental,session_epoch=excluded.session_epoch,directory_complete=excluded.directory_complete,completion_verified=excluded.completion_verified",
        params![source_id, generation, normalized_path, fingerprint, format!("{:?}", asset_kind), json, incremental as i64, session_epoch, completion_flag, completion_verified as i64],
    )?;
    tx.commit()
}

/// Whether this logical scan holds staged listening/cover rows from an
/// earlier fencing epoch (or pending rows bound to a previous session).  A
/// rotated scan must not believe it can complete while such rows linger: the
/// terminal check counts them as outstanding work.
pub fn stage_has_foreign_epoch(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session_epoch: &str,
) -> Result<bool> {
    if !source_schema_has_proof_fields(conn)? {
        return Ok(false);
    }
    let foreign: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM remote_scan_listing_stage
             WHERE source_id=?1 AND generation=?2 AND session_epoch<>?3
           UNION ALL
           SELECT 1 FROM remote_scan_dir_progress
             WHERE source_id=?1 AND generation=?2 AND session_epoch<>?3
           UNION ALL
           SELECT 1 FROM remote_cover_stage
             WHERE source_id=?1 AND generation=?2 AND session_epoch<>?3
           UNION ALL
           SELECT 1 FROM remote_scan_pending
             WHERE source_id=?1 AND generation=?2 AND session_epoch<>?3
         )",
        params![source_id, generation, session_epoch],
        |row| row.get(0),
    )?;
    Ok(foreign)
}

/// Persist the provider-facing id of a directory so a restarted scan can
/// re-enter it via `register_path` even when the first re-list starts at the
/// logical path (route rows cover every entry, not the directory identity
/// itself).
pub fn remember_directory_provider_path(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
    provider_path: &str,
    generation: i64,
    session_epoch: &str,
) -> Result<()> {
    let normalized = super::model::normalize_path(logical_path);
    if normalized == "/" || provider_path.trim().is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO remote_scan_directory_route(source_id,logical_path,provider_path,generation,session_epoch)
         VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(source_id,logical_path) DO UPDATE SET
           provider_path=excluded.provider_path,generation=excluded.generation,session_epoch=excluded.session_epoch
         WHERE excluded.generation >= remote_scan_directory_route.generation",
        params![source_id, normalized, provider_path, generation, session_epoch],
    )?;
    Ok(())
}

/// Summary returned to the engine when a directory's final page has been
/// committed.  `entries` contains only significant entries (directories,
/// archive files, image files) gathered across ALL persisted pages, so a
/// multi-pass listing cannot silently drop child directories or cover work.
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone)]
pub struct StagedDirectorySummary {
    pub entries: Vec<RemoteEntry>,
    pub fingerprint: String,
    pub asset_kind: RemoteAssetKind,
    pub changed: bool,
}

fn parse_stored_asset_kind(value: &str) -> RemoteAssetKind {
    match value {
        "ContainerDir" => RemoteAssetKind::ContainerDir,
        "ImageFolder" => RemoteAssetKind::ImageFolder,
        "ArchiveFile" => RemoteAssetKind::ArchiveFile,
        "ImageFile" => RemoteAssetKind::ImageFile,
        _ => RemoteAssetKind::PlainDir,
    }
}

/// Merge directory classification. ContainerDir (contains archives) dominates
/// ImageFolder, which dominates PlainDir. Never let a later plain/empty page
/// erase a classification proved by an earlier page.
fn merge_stored_directory_kind(current: &mut RemoteAssetKind, page: &RemoteAssetKind) {
    use RemoteAssetKind::*;
    let rank = |kind: &RemoteAssetKind| match kind {
        ContainerDir => 3,
        ImageFolder => 2,
        ArchiveFile => 1,
        ImageFile => 1,
        PlainDir | Other => 0,
    };
    if rank(page) > rank(current) {
        *current = match page {
            ArchiveFile | ContainerDir => ContainerDir,
            ImageFile | ImageFolder => ImageFolder,
            _ => PlainDir,
        };
    }
}

fn is_significant_entry(entry: &RemoteEntry) -> bool {
    entry.is_dir
        || matches!(
            entry.asset_kind,
            RemoteAssetKind::ArchiveFile | RemoteAssetKind::ImageFile
        )
}

#[allow(clippy::too_many_arguments)]
fn upsert_preview_entry_on(
    conn: &Connection,
    source_id: &str,
    source_fp: &str,
    generation: i64,
    session_epoch: &str,
    entry: &RemoteEntry,
    _now: i64,
) -> Result<()> {
    let logical_path = super::model::normalize_path(&entry.logical_path);
    let asset_id = crate::db::library_index_id(source_fp, &logical_path);
    let child_parent_id = crate::db::library_index_id(source_fp, &parent_path(&logical_path));
    conn.execute(
        "INSERT INTO remote_scan_preview(
            source_id,generation,asset_id,parent_asset_id,logical_path,name,
            entry_type,asset_kind,size,modified_at,content_fingerprint,
            provider_file_id,source_fingerprint,session_epoch,sort_key)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
         ON CONFLICT(source_id,generation,asset_id) DO UPDATE SET
            parent_asset_id=excluded.parent_asset_id,
            logical_path=excluded.logical_path,name=excluded.name,
            entry_type=excluded.entry_type,asset_kind=excluded.asset_kind,
            size=excluded.size,modified_at=excluded.modified_at,
            content_fingerprint=excluded.content_fingerprint,
            provider_file_id=excluded.provider_file_id,
            source_fingerprint=excluded.source_fingerprint,
            session_epoch=excluded.session_epoch,
            sort_key=excluded.sort_key",
        params![
            source_id,
            generation,
            asset_id,
            child_parent_id,
            logical_path,
            entry.name,
            if entry.is_dir { "dir" } else { "file" },
            format!("{:?}", entry.asset_kind),
            entry.size.map(|value| value as i64),
            entry.mtime,
            entry_fingerprint(std::slice::from_ref(entry)),
            entry.provider_path.as_deref(),
            source_fp,
            session_epoch,
            crate::db::natural_sort_key(&entry.name),
        ],
    )?;
    Ok(())
}

/// Commit ONE fetched directory page atomically:
///   * fold the page into durable progress + append it to the new page table
///     (never rewrite the accumulated directory JSON per page);
///   * advance the persisted cursor/resumed_pages in the same transaction;
///   * append the page to the non-authoritative preview projection;
///   * on the final page, merge all persisted pages once, compute the
///     directory-level classification and fingerprint, write the legacy
///     `remote_scan_listing_stage` row only when it is a COMPLETE directory,
///     and return the accumulated significant entries for child/cover work.
///
/// `overlap == false` means this is a fresh attempt of the directory and
/// clears any earlier progress/preview for it in this generation.  Older
/// builds only ever read `remote_scan_listing_stage`, which therefore never
/// contains a half directory.
#[allow(clippy::too_many_arguments)]
pub fn commit_listing_page_fenced(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    session_epoch: &str,
    page_fingerprint: &str,
    next_cursor: Option<&str>,
    page_asset_kind: &RemoteAssetKind,
    incremental: bool,
    force_recheck: bool,
    directory_complete: bool,
    completion_verified: bool,
    overlap: bool,
    progressive_first_publish: bool,
) -> Result<Option<StagedDirectorySummary>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active_with_epoch(&tx, source_id, generation, "Running", session_epoch)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let normalized = super::model::normalize_path(path);
    let now = crate::db::now_ms();
    let source_fp: String = tx.query_row(
        "SELECT fingerprint FROM book_sources WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
        [source_id],
        |row| row.get(0),
    )?;
    let parent_id = crate::db::library_index_id(&source_fp, &normalized);
    if !overlap {
        // Fresh attempt: clear old partial progress, complete stage row (if
        // the same directory is being re-listed within this generation) and
        // preview children so removed entries cannot linger.
        tx.execute(
            "DELETE FROM remote_scan_listing_pages WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, normalized],
        )?;
        tx.execute(
            "DELETE FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, normalized],
        )?;
        tx.execute(
            "DELETE FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, normalized],
        )?;
        let descendant_prefix = preview_descendant_prefix(&normalized);
        tx.execute(
            "DELETE FROM remote_scan_preview
             WHERE source_id=?1 AND generation=?2
               AND (parent_asset_id=?3
                    OR (substr(logical_path,1,length(?4))=?4 AND logical_path<>?5))",
            params![source_id, generation, &parent_id, descendant_prefix, &normalized],
        )?;
    }
    let existing: Option<(String, i64, i64, i64)> = tx
        .query_row(
            "SELECT asset_kind,page_count,resumed_pages,force_recheck FROM remote_scan_dir_progress
             WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, normalized],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (mut accumulated_kind, page_count, base_resumed, existing_force) = match existing {
        Some((kind, count, resumed, force)) => (
            parse_stored_asset_kind(&kind),
            count.max(0),
            resumed.max(count).max(0),
            force != 0,
        ),
        None => (RemoteAssetKind::PlainDir, 0, 0, false),
    };
    merge_stored_directory_kind(&mut accumulated_kind, page_asset_kind);
    let page_index = page_count;
    let json = serde_json::to_string(entries)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    tx.execute(
        "INSERT INTO remote_scan_listing_pages(
            source_id,generation,logical_path,page_index,page_fingerprint,entries_json,created_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![source_id, generation, &normalized, page_index, page_fingerprint, json, now],
    )?;
    let new_page_count = page_index + 1;
    let resumed_pages = base_resumed + 1;
    let accumulated_text = format!("{:?}", accumulated_kind);
    tx.execute(
        "INSERT INTO remote_scan_dir_progress(
            source_id,generation,logical_path,session_epoch,incremental,force_recheck,
            asset_kind,page_count,next_cursor,resumed_pages,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(source_id,generation,logical_path) DO UPDATE SET
            session_epoch=excluded.session_epoch,
            incremental=excluded.incremental,
            force_recheck=excluded.force_recheck,
            asset_kind=excluded.asset_kind,
            page_count=excluded.page_count,
            next_cursor=excluded.next_cursor,
            resumed_pages=excluded.resumed_pages,
            updated_at=excluded.updated_at",
        params![
            source_id,
            generation,
            &normalized,
            session_epoch,
            incremental as i64,
            (force_recheck || existing_force) as i64,
            &accumulated_text,
            new_page_count,
            if directory_complete { None } else { next_cursor },
            resumed_pages,
            now,
        ],
    )?;

    // Append this page to the preview projection in the same transaction.
    for entry in entries {
        upsert_preview_entry_on(&tx, source_id, &source_fp, generation, session_epoch, entry, now)?;
        // Opaque-id providers (115/Quark/Baidu/139): remember the provider
        // id of every discovered child directory in the SAME transaction so
        // retry passes / worker rebuilds / restart can resolve it without the
        // in-memory adapter map.
        if entry.is_dir {
            if let Some(provider_path) = entry
                .provider_path
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                remember_directory_provider_path(
                    &tx,
                    source_id,
                    &entry.logical_path,
                    provider_path,
                    generation,
                    session_epoch,
                )?;
            }
        }
    }
    tx.execute(
        "UPDATE remote_scan_preview
         SET asset_kind=?1,content_fingerprint=?2
         WHERE source_id=?3 AND generation=?4 AND asset_id=?5",
        params![
            accumulated_text,
            page_fingerprint,
            source_id,
            generation,
            &parent_id,
        ],
    )?;

    if !directory_complete {
        super::cover_store::bump_view_revision_on(&tx, source_id, generation, now)?;
        tx.commit()?;
        return Ok(None);
    }

    // Final page: merge ALL persisted pages once (first observation wins, in
    // page/arrival order) and derive directory-level fingerprint + kind.
    let mut merged: Vec<RemoteEntry> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut significant: Vec<RemoteEntry> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT entries_json FROM remote_scan_listing_pages
             WHERE source_id=?1 AND generation=?2 AND logical_path=?3
             ORDER BY page_index ASC",
        )?;
        let rows = stmt.query_map(params![source_id, generation, &normalized], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            let page_json = row?;
            let page_entries: Vec<RemoteEntry> = serde_json::from_str(&page_json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            for entry in page_entries {
                let logical = super::model::normalize_path(&entry.logical_path);
                if !seen.insert(logical) {
                    continue;
                }
                if is_significant_entry(&entry) {
                    significant.push(entry.clone());
                }
                merged.push(entry);
            }
        }
    }
    let directory_fingerprint = super::model::fingerprint(&merged);
    let previous_listing: Option<(Option<String>, i64)> = tx
        .query_row(
            "SELECT content_fingerprint,listing_complete FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2",
            params![source_id, &normalized],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let changed = !previous_listing.is_some_and(|(prior_fp, prior_complete)| {
        prior_complete != 0 && prior_fp.as_deref() == Some(directory_fingerprint.as_str())
    });
    let descend_children = !incremental || force_recheck || existing_force || changed;
    let merged_json = serde_json::to_string(&merged)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    tx.execute(
        "INSERT INTO remote_scan_listing_stage(
            source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,
            incremental,session_epoch,directory_complete,completion_verified,force_recheck,descend_children)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,?9,?10,?11)
         ON CONFLICT(source_id,generation,logical_path) DO UPDATE SET
            content_fingerprint=excluded.content_fingerprint,
            asset_kind=excluded.asset_kind,
            entries_json=excluded.entries_json,
            incremental=excluded.incremental,
            session_epoch=excluded.session_epoch,
            directory_complete=1,
            completion_verified=excluded.completion_verified,
            force_recheck=excluded.force_recheck,
            descend_children=excluded.descend_children",
        params![
            source_id,
            generation,
            &normalized,
            &directory_fingerprint,
            &accumulated_text,
            merged_json,
            incremental as i64,
            session_epoch,
            completion_verified as i64,
            (force_recheck || existing_force) as i64,
            descend_children as i64,
        ],
    )?;
    tx.execute(
        "DELETE FROM remote_scan_listing_pages WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
        params![source_id, generation, &normalized],
    )?;
    tx.execute(
        "DELETE FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
        params![source_id, generation, &normalized],
    )?;
    // A foreground focus can queue a second copy while the live worker
    // lists this path. Retire only that unpaged copy on successful commit.
    tx.execute(
        "DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2
         AND logical_path=?3 AND session_epoch=?4 AND cursor IS NULL AND resumed_pages=0
           AND incremental=0 AND force_recheck=0",
        params![source_id, generation, &normalized, session_epoch],
    )?;
    // A retry/auth pause records a waiting_retry directory row; a later
    // successful complete re-list resolves it. Leaving it behind would block
    // finalize forever because finalize counts every non-failed dir_task row.
    clear_directory_failure_on(&tx, source_id, generation, &normalized)?;
    tx.execute(
        "UPDATE remote_scan_preview
         SET asset_kind=?1,content_fingerprint=?2
         WHERE source_id=?3 AND generation=?4 AND asset_id=?5",
        params![
            &accumulated_text,
            &directory_fingerprint,
            source_id,
            generation,
            &parent_id,
        ],
    )?;
    // Existing-baseline rescans publish only at the terminal transaction.
    // Progressive first-scan publication remains the one explicit per-dir
    // authoritative projection (product feature), committed atomically here.
    if progressive_first_publish {
        upsert_listing_on(
            &tx,
            source_id,
            &normalized,
            &merged,
            generation,
            &directory_fingerprint,
            true,
            completion_verified,
        )?;
        let paths: Vec<String> = merged
            .iter()
            .map(|entry| super::model::normalize_path(&entry.logical_path))
            .collect();
        replace_verified_children_on(&tx, source_id, &normalized, &paths, generation, true)?;
        tx.execute(
            "UPDATE library_index SET asset_kind=?1,content_fingerprint=?2,scan_generation=?3,listing_complete=1,updated_at=?4 WHERE source_id=?5 AND path=?6",
            params![
                &accumulated_text,
                &directory_fingerprint,
                generation,
                now,
                source_id,
                &normalized,
            ],
        )?;
        // Only the progressive first-scan path projects remote_scan_state
        // (Running checkpoint) before the terminal transaction. Existing-
        // baseline rescans keep scan_state untouched until finalize.
        let state = super::super::remote_scan::model::RemoteScanState {
            source_id: source_id.into(),
            status: super::model::RemoteScanStatus::Running,
            mode: if incremental {
                super::model::RemoteScanMode::Incremental
            } else {
                super::model::RemoteScanMode::Snapshot
            },
            generation,
            checkpoint: Some(normalized.clone()),
            last_success_at: None,
            error_code: None,
        };
        mark_scan_status(&tx, &state)?;
    }
    super::cover_store::bump_view_revision_on(&tx, source_id, generation, now)?;
    tx.commit()?;
    Ok(Some(StagedDirectorySummary {
        entries: significant,
        fingerprint: directory_fingerprint,
        asset_kind: accumulated_kind,
        changed,
    }))
}


/// Materialize one listing page into the non-authoritative preview projection.
///
/// Preview rows are deliberately separate from `library_index`: while a
/// generation is running they let the catalog and cover queue make progress,
/// but a cancelled/failed generation can be discarded without touching the
/// last complete listing or its deletion proof. The caller must have already
/// staged the page and verified the current source/session epoch.
pub fn materialize_preview_listing(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entries: &[RemoteEntry],
    generation: i64,
    session_epoch: &str,
    directory_fingerprint: &str,
    directory_kind: RemoteAssetKind,
) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let conn = &tx;
    if !current_generation_is_active_with_epoch(
        conn,
        source_id,
        generation,
        "Running",
        session_epoch,
    )? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let source_fp: String = conn.query_row(
        "SELECT fingerprint FROM book_sources WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
        [source_id],
        |row| row.get(0),
    )?;
    let normalized_path = super::model::normalize_path(path);
    let parent_id = crate::db::library_index_id(&source_fp, &normalized_path);
    // A recheck may replace an already staged page. Remove this parent's
    // direct children and descendants in this generation; otherwise a second
    // listing of an emptied/changed directory could leave stale preview
    // grandchildren visible. Preserve the row representing the directory
    // itself because its parent page still needs that card.
    let descendant_prefix = preview_descendant_prefix(&normalized_path);
    tx.execute(
        "DELETE FROM remote_scan_preview
         WHERE source_id=?1 AND generation=?2
           AND (parent_asset_id=?3
                OR (substr(logical_path,1,length(?4))=?4 AND logical_path<>?5))",
        params![
            source_id,
            generation,
            &parent_id,
            descendant_prefix,
            &normalized_path
        ],
    )?;
    let now = crate::db::now_ms();
    for entry in entries {
        let logical_path = super::model::normalize_path(&entry.logical_path);
        let asset_id = crate::db::library_index_id(&source_fp, &logical_path);
        let parent_path = parent_path(&logical_path);
        let child_parent_id = crate::db::library_index_id(&source_fp, &parent_path);
        tx.execute(
            "INSERT INTO remote_scan_preview(
                source_id,generation,asset_id,parent_asset_id,logical_path,name,
                entry_type,asset_kind,size,modified_at,content_fingerprint,
                provider_file_id,source_fingerprint,session_epoch,sort_key)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT(source_id,generation,asset_id) DO UPDATE SET
                parent_asset_id=excluded.parent_asset_id,
                logical_path=excluded.logical_path,name=excluded.name,
                entry_type=excluded.entry_type,asset_kind=excluded.asset_kind,
                size=excluded.size,modified_at=excluded.modified_at,
                content_fingerprint=excluded.content_fingerprint,
                provider_file_id=excluded.provider_file_id,
                source_fingerprint=excluded.source_fingerprint,
                session_epoch=excluded.session_epoch,
                sort_key=excluded.sort_key",
            params![
                source_id,
                generation,
                asset_id,
                child_parent_id,
                logical_path,
                entry.name,
                if entry.is_dir { "dir" } else { "file" },
                format!("{:?}", entry.asset_kind),
                entry.size.map(|value| value as i64),
                entry.mtime,
                entry_fingerprint(std::slice::from_ref(entry)),
                entry.provider_path.as_deref(),
                &source_fp,
                session_epoch,
                crate::db::natural_sort_key(&entry.name),
            ],
        )?;
    }
    // The parent directory is represented by the entry from its parent page;
    // only this completed page can classify it as an image folder/container.
    // Root itself has no library asset row, so the update is naturally a
    // no-op for the root page.
    tx.execute(
        "UPDATE remote_scan_preview
         SET asset_kind=?1,content_fingerprint=?2
         WHERE source_id=?3 AND generation=?4 AND asset_id=?5",
        params![
            format!("{:?}", directory_kind),
            directory_fingerprint,
            source_id,
            generation,
            parent_id,
        ],
    )?;
    // Revision changes are intentionally batched per listing page, not per
    // entry, so a large root does not amplify Flutter rebuilds or AXTree work.
    super::cover_store::bump_view_revision_on(&tx, source_id, generation, now)?;
    tx.commit()
}

pub fn stage_cover_task(
    conn: &Connection,
    generation: i64,
    book_key: &str,
    task: &CoverTask,
) -> Result<()> {
    if task.generation != generation {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if source_schema_has_proof_fields(conn)?
        && !current_generation_is_active_with_epoch(
            conn,
            &task.source_id,
            generation,
            "Running",
            &task.session_epoch,
        )?
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let session_epoch = if source_schema_has_proof_fields(conn)? {
        task.session_epoch.clone()
    } else {
        String::new()
    };
    conn.execute(
        "INSERT INTO remote_cover_stage(source_id,generation,book_key,dependency_path,dependency_fingerprint,profile,session_epoch,queue_order) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(source_id,generation,book_key,dependency_path) DO UPDATE SET dependency_fingerprint=excluded.dependency_fingerprint,profile=excluded.profile,session_epoch=excluded.session_epoch,queue_order=excluded.queue_order",
        params![task.source_id, generation, book_key, super::model::normalize_path(&task.logical_path), task.fingerprint, task.profile, session_epoch, task.queue_order],
    )?;
    Ok(())
}

fn replace_verified_children_on(
    conn: &Connection,
    source_id: &str,
    parent: &str,
    paths: &[String],
    generation: i64,
    complete: bool,
) -> Result<()> {
    let parent = super::model::normalize_path(parent);
    if source_schema_has_proof_fields(conn)?
        && !current_generation_is_active(conn, source_id, generation, "Running")?
    {
        return Ok(());
    }
    let proven: bool = if source_schema_has_proof_fields(conn)? {
        conn.query_row(
            "SELECT EXISTS( \
               SELECT 1 FROM remote_listing_state listing \
               JOIN remote_scan_state scan ON scan.source_id=listing.source_id \
               JOIN remote_scan_epoch epoch ON epoch.source_id=scan.source_id AND epoch.generation=scan.generation \
               WHERE listing.source_id=?1 AND listing.logical_path=?2 \
                 AND listing.scan_generation=?3 AND listing.listing_complete=1 \
                 AND scan.generation=?3 AND scan.status='Running' \
                 AND epoch.session_epoch <> '')",
            params![source_id, parent, generation],
            |row| row.get(0),
        )?
    } else {
        conn.query_row(
            "SELECT EXISTS( \
               SELECT 1 FROM remote_listing_state listing \
               JOIN remote_scan_state scan ON scan.source_id=listing.source_id \
               WHERE listing.source_id=?1 AND listing.logical_path=?2 \
                 AND listing.scan_generation=?3 AND listing.listing_complete=1 \
                 AND scan.generation=?3 AND scan.status='Running')",
            params![source_id, parent, generation],
            |row| row.get(0),
        )?
    };
    if complete && proven {
        let now = crate::db::now_ms();
        let source_fp: String = conn.query_row(
            "SELECT fingerprint FROM book_sources WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
            [source_id],
            |row| row.get(0),
        )?;
        let parent_id = crate::db::library_index_id(&source_fp, &parent);
        // If a crash deletes the only complete parent listing while a running
        // scan has not yet finished one, migrated rows may still carry pre-P1
        // `listing_complete=0` (empty default).  Fold them in as if this
        // child had been part of the migrated listing, so rollback to an old
        // build does not drop visible books.
        conn.execute(
            "UPDATE library_index SET listing_complete=1
             WHERE source_id=?1 AND parent_id=?2 AND scan_generation=?3 AND listing_complete=0",
            params![source_id, parent_id, generation],
        )?;
        for path in paths {
            let path = super::model::normalize_path(path);
            conn.execute(
                "UPDATE library_index SET deleted=0,scan_generation=?1,listing_complete=1,updated_at=?5 \
                 WHERE source_id=?2 AND parent_id=?3 AND path=?4",
                params![generation, source_id, parent_id, path, now],
            )?;
        }
        // Deleting rows that a new listing no longer shows requires explicit
        // deletion evidence; page-number / offset listings cannot prove an
        // item is gone.  Without evidence the row is retained (only its
        // scan_generation stays at the old value so it is not mistaken for a
        // current observation).
        if super::deletion_evidence::auto_deletion_authorised(conn, source_id, generation) {
            conn.execute(
                "UPDATE library_index SET deleted=1,updated_at=?4 WHERE source_id=?1 AND parent_id=?2 AND scan_generation < ?3 AND listing_complete=1",
                params![source_id, parent_id, generation, now],
            )?;
        }
    }
    Ok(())
}

/// First-scan progressive publication: a completed directory page becomes
/// durable immediately (with the same listing/session proof as a terminal
/// publish), so random reading/search can use real indexed books while the
/// full tree is still being discovered. The staged row is intentionally kept
/// for resume; the terminal `publish_staged_generation` idempotently verifies
/// and cleans the complete generation.
pub fn publish_first_scan_listing(
    conn: &Connection, source_id: &str, path: &str, entries: &[RemoteEntry],
    generation: i64, fingerprint: &str, asset_kind: RemoteAssetKind,
) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active(&tx, source_id, generation, "Running")? { return Err(rusqlite::Error::InvalidQuery); }
    publish_first_scan_listing_on(&tx, source_id, path, entries, generation, fingerprint, asset_kind, false)?;
    tx.commit()
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(crate) fn publish_first_scan_listing_fenced(
    conn: &Connection, source_id: &str, path: &str, entries: &[RemoteEntry],
    generation: i64, fingerprint: &str, asset_kind: RemoteAssetKind, epoch: &str,
) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !current_generation_is_active_with_epoch(&tx, source_id, generation, "Running", epoch)? { return Err(rusqlite::Error::InvalidQuery); }
    publish_first_scan_listing_on(&tx, source_id, path, entries, generation, fingerprint, asset_kind, false)?;
    tx.commit()
}

fn publish_first_scan_listing_on(
    conn: &Connection, source_id: &str, path: &str, entries: &[RemoteEntry],
    generation: i64, fingerprint: &str, asset_kind: RemoteAssetKind,
    completion_verified: bool,
) -> Result<()> {
    let normalized = super::model::normalize_path(path);
    upsert_listing_on(
        conn,
        source_id,
        &normalized,
        entries,
        generation,
        fingerprint,
        true,
        completion_verified,
    )?;
    let paths = entries
        .iter()
        .map(|entry| super::model::normalize_path(&entry.logical_path))
        .collect::<Vec<_>>();
    replace_verified_children_on(conn, source_id, &normalized, &paths, generation, true)?;
    conn.execute(
        "UPDATE library_index SET asset_kind=?1,content_fingerprint=?2,scan_generation=?3,listing_complete=1,updated_at=?4 WHERE source_id=?5 AND path=?6",
        params![
            format!("{asset_kind:?}"),
            fingerprint,
            generation,
            crate::db::now_ms(),
            source_id,
            normalized
        ],
    )?;
    Ok(())
}

pub fn publish_staged_generation(
    conn: &Connection, source_id: &str, generation: i64,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if !current_generation_is_active(&tx, source_id, generation, "Running")? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let changed = publish_staged_generation_on(&tx, source_id, generation)?;
    tx.commit()?;
    if changed { crate::remote_scan::cover_revision_stream::notify_cover_revision(source_id, None); }
    Ok(())
}

fn publish_staged_generation_on(conn: &Connection, source_id: &str, generation: i64) -> Result<bool> {
    let revision_before_tx = super::cover_store::view_revision(conn, source_id)?;
    loop {
        let staged: Option<(String, String, String, String, i64)> = conn.query_row(
            "SELECT logical_path,content_fingerprint,asset_kind,entries_json,completion_verified FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND directory_complete=1 AND session_epoch=COALESCE((SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2),'') ORDER BY logical_path LIMIT 1",
            params![source_id, generation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional()?;
        let Some((path, directory_fingerprint, asset_kind, json, completion_verified)) = staged else {
            break;
        };
        let entries: Vec<RemoteEntry> = serde_json::from_str(&json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        upsert_listing_on(
            conn,
            source_id,
            &path,
            &entries,
            generation,
            &directory_fingerprint,
            true,
            completion_verified != 0,
        )?;
        let paths = entries
            .iter()
            .map(|entry| super::model::normalize_path(&entry.logical_path))
            .collect::<Vec<_>>();
        replace_verified_children_on(conn, source_id, &path, &paths, generation, true)?;
        conn.execute("UPDATE library_index SET asset_kind=?1,content_fingerprint=?2,scan_generation=?3,listing_complete=1,updated_at=?4 WHERE source_id=?5 AND path=?6", params![asset_kind, directory_fingerprint, generation, crate::db::now_ms(), source_id, path])?;
        conn.execute(
            "DELETE FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, path],
        )?;
    }
    conn.execute(
        "INSERT INTO remote_cover_dependency(book_key,dependency_path,dependency_fingerprint,profile,status)
         SELECT book_key,dependency_path,dependency_fingerprint,profile,'queued' FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND session_epoch=COALESCE((SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2),'')
         ON CONFLICT(book_key,dependency_path) DO UPDATE SET dependency_fingerprint=excluded.dependency_fingerprint,profile=excluded.profile,status='queued'",
        params![source_id, generation],
    )?;
    // The legacy dependency rows remain the cleanup compatibility layer.  A
    // published generation also materializes one deduplicated job per asset so
    // visible cards and background scanning can share the same queue key.
    // Older/minimal fixtures may stage a generation before a corresponding
    // `book_sources` row exists.  The legacy dependency publication was
    // intentionally independent of that row, so keep the additive unified
    // projection equally tolerant: a missing/empty fingerprint falls back to
    // the source id as a deterministic, source-scoped namespace.  Production
    // sessions still provide the real fingerprint through `book_sources`.
    let source_fp: String = conn
        .query_row(
            "SELECT fingerprint FROM book_sources WHERE id=?1",
            [source_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| source_id.to_string());
    // P1-E/U-α：本批次是否发生过 observable cover upsert。
    // U-B 已冻结：即使 lifecycle 字段等价，upsert 也刷新 updated_at ⇒ 属 observable
    // change，因此"发生过成功 upsert"就是当前最小可用的 changed gate
    //（不能只看新建数 jobs_created）。
    let mut cover_changed_any = false;
    let session_epoch: String = conn
        .query_row(
            "SELECT COALESCE(session_epoch,'') FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default();
    let mut staged_jobs = conn.prepare(
        "SELECT dependency_path,dependency_fingerprint,MAX(queue_order) AS queue_order FROM remote_cover_stage
         WHERE source_id=?1 AND generation=?2
           AND session_epoch=COALESCE((SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2),'')
         GROUP BY dependency_path,dependency_fingerprint
         ORDER BY queue_order ASC,dependency_path ASC",
    )?;
    let staged_rows = staged_jobs
        .query_map(params![source_id, generation], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(staged_jobs);
    let current_profile = crate::api::remote_scan::cover_quality_profile_on(conn);
    for (dependency_path, content_revision, queue_order) in staged_rows {
        let asset_id = crate::db::library_index_id(&source_fp, &dependency_path);
        let key = super::cover_model::CoverJobKey {
            source_id: source_id.to_string(),
            asset_id,
            content_revision,
            selection_revision: "default".into(),
            profile: current_profile.clone(),
        };
        let existing_state: Option<String> = conn
            .query_row(
                "SELECT state FROM remote_cover_job WHERE job_key=?1",
                [key.encode()],
                |row| row.get(0),
            )
            .optional()?;
        if existing_state.as_deref() == Some("ready") {
            // 已 ready 的封面：只对齐新 generation/session，不重写状态、时间与 revision。
            conn.execute(
                "UPDATE remote_cover_job
                    SET generation=MAX(generation,?2),
                        session_epoch=CASE WHEN ?3<>'' THEN ?3 ELSE session_epoch END
                  WHERE job_key=?1",
                params![key.encode(), generation, session_epoch],
            )?;
            continue;
        }
        cover_changed_any = true;
        super::cover_store::upsert_job_on(
            conn,
            &key,
            super::cover_model::CoverJobState::Pending,
            "background",
            super::cover_store::background_priority_for_order(queue_order),
            generation,
            &session_epoch,
            crate::db::now_ms(),
            CoverJobUpsertCause::Demand,
        )
        .map_err(|error| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                error.to_string(),
            )))
        })?;
    }
    conn.execute(
        "DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    // Keep permanently failed directory rows: they are the evidence behind
    // `status.failed_directories` and the PARTIAL conclusion of this logical
    // scan (removing them made a PARTIAL run report 0 failed directories).
    // Retry bookkeeping rows are per-pass state and may go.
    conn.execute(
        "DELETE FROM remote_scan_dir_task WHERE source_id=?1 AND logical_scan_id=?2 AND state <> 'failed'",
        params![source_id, generation],
    )?;
    // P1-E/U-α：一次原子事务只 bump 一次（N 本仍 +1）；若 listing publication 在同
    // 一事务内已经 bump 过，则此处**不再** bump，避免 revision +2。
    if cover_changed_any && super::cover_store::view_revision(conn, source_id)? == revision_before_tx
    {
        super::cover_store::bump_view_revision_on(conn, source_id, generation, crate::db::now_ms())?;
    }
    // Once the staged generation is authoritative, its preview rows are no
    // longer needed. The materialized library/route rows now carry the same
    // identities and cover jobs continue against that generation.
    conn.execute(
        "DELETE FROM remote_scan_preview WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    Ok(cover_changed_any)
}

/// Atomically publish a completed or partial walk and its durable conclusion.
/// Reject unproven roots, outstanding work, and stages left by another epoch.
#[allow(clippy::too_many_arguments)]
pub fn finalize_scan_fenced(
    conn: &Connection, source_id: &str, generation: i64, session_epoch: &str,
    root: &str, mode: &str, forced_partial: Option<&str>, success_error: Option<&str>,
) -> Result<bool> {
    use super::model::{RemoteScanMode, RemoteScanStatus};
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !active_epoch_matches_on(&tx, source_id, generation, session_epoch)?
        || !current_generation_is_active(&tx, source_id, generation, "Running")? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let pending: i64 = tx.query_row(
        "SELECT (SELECT COUNT(*) FROM remote_scan_pending WHERE source_id=?1 AND generation=?2)
          + (SELECT COUNT(*) FROM remote_scan_dir_task WHERE source_id=?1 AND logical_scan_id=?2 AND state<>'failed')
          + (SELECT COUNT(*) FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND (session_epoch<>?3 OR directory_complete<>1))
          + (SELECT COUNT(*) FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2)
          + (SELECT COUNT(*) FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND session_epoch<>?3)",
        params![source_id, generation, session_epoch], |r| r.get(0))?;
    if pending != 0 { return Err(rusqlite::Error::InvalidQuery); }
    let failures = count_permanent_directory_failures_on(&tx, source_id, generation)?;
    let partial = forced_partial.is_some() || failures > 0;
    if !partial {
        let root_complete: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND session_epoch=?3 AND logical_path=?4 AND directory_complete=1)",
            params![source_id, generation, session_epoch, super::model::normalize_path(root)], |r| r.get(0))?;
        if !root_complete { return Err(rusqlite::Error::InvalidQuery); }
    }
    let changed = publish_staged_generation_on(&tx, source_id, generation)?;
    // Consume compatibility cover staging in the same transaction, matching
    // the old handoff's queued/partial_ready status without emitting a wake.
    let source_fp: String = tx.query_row("SELECT fingerprint FROM book_sources WHERE id=?1", [source_id], |r| r.get(0))?;
    while let Some((book_key, task)) = next_staged_cover_task(&tx, source_id, generation)? {
        let key = super::cover_model::CoverJobKey {
            source_id: source_id.into(), asset_id: crate::db::library_index_id(&source_fp, &task.logical_path),
            content_revision: task.fingerprint.clone(), selection_revision: "default".into(),
            profile: crate::api::remote_scan::cover_quality_profile_on(&tx),
        };
        let existing: Option<String> = tx.query_row("SELECT state FROM remote_cover_job WHERE job_key=?1", [key.encode()], |r| r.get(0)).optional()?;
        let cover_status = if existing.as_deref() == Some("ready") { "partial_ready" } else { "queued" };
        tx.execute("UPDATE remote_cover_dependency SET status=?1 WHERE book_key=?2 AND dependency_path=?3", params![cover_status, book_key, task.logical_path])?;
        let removed = tx.execute("DELETE FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND book_key=?3 AND dependency_path=?4 AND session_epoch=?5", params![source_id, generation, book_key, task.logical_path, session_epoch])?;
        if removed != 1 { return Err(rusqlite::Error::InvalidQuery); }
    }
    let error = if partial { Some(forced_partial.unwrap_or("partialDirectories")) } else { success_error };
    set_scan_run_state_on(&tx, source_id, generation, if partial { "PARTIAL" } else { "ENUMERATED" }, error, 0, false)?;
    let now = crate::db::now_ms();
    let state = RemoteScanState {
        source_id: source_id.into(), generation,
        status: if partial { RemoteScanStatus::Failed } else { RemoteScanStatus::Succeeded },
        mode: if mode == "incremental" { RemoteScanMode::Incremental } else { RemoteScanMode::Snapshot },
        checkpoint: load_checkpoint(&tx, source_id)?,
        last_success_at: if partial { None } else { Some(now) },
        error_code: error.map(str::to_owned),
    };
    mark_scan_status(&tx, &state)?;
    let updated = tx.execute("UPDATE remote_scan_config SET status=?1,updated_at=?2 WHERE source_id=?3 AND generation=?4", params![if partial { "degraded" } else { "complete" }, now, source_id, generation])?;
    if updated != 1 { return Err(rusqlite::Error::InvalidQuery); }
    if !partial && mode == "full" { mark_full_scan_succeeded(&tx, source_id, generation)?; }
    tx.commit()?;
    if changed { crate::remote_scan::cover_revision_stream::notify_cover_revision(source_id, None); }
    Ok(partial)
}

/// Remove the uncommitted staging/cover/preview state of one generation.
/// The caller owns the transaction when this participates in a fenced stop
/// (cancel/pause); `discard_staged_generation` keeps the old standalone API.
pub(crate) fn discard_staged_generation_on(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<()> {
    // Stop preview cover jobs before removing their stage/route context. A
    // worker may already hold a lease; changing the durable state to
    // cancelled makes its late publish fail the running-lease predicate.
    conn.execute(
        "UPDATE remote_cover_job SET state='cancelled',error_code='generationDiscarded',
                lease_owner=NULL,lease_until=NULL,next_attempt_at=NULL,updated_at=?3
         WHERE source_id=?1 AND generation=?2
           AND state IN ('pending','running','retry_wait','blocked')",
        params![source_id, generation, crate::db::now_ms()],
    )?;
    conn.execute(
        "DELETE FROM remote_scan_listing_pages WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    conn.execute(
        "DELETE FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    conn.execute(
        "DELETE FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    conn.execute(
        "DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    conn.execute(
        "DELETE FROM remote_cover_stage WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    conn.execute(
        "DELETE FROM remote_scan_preview WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
    )?;
    Ok(())
}

pub fn discard_staged_generation(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    discard_staged_generation_on(&tx, source_id, generation)?;
    tx.commit()
}

pub fn next_staged_cover_task(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<Option<(String, CoverTask)>> {
    if !current_generation_is_active(conn, source_id, generation, "Running")? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    conn.query_row(
        "SELECT book_key,dependency_path,dependency_fingerprint,profile,session_epoch,queue_order FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND session_epoch=(SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2) ORDER BY queue_order,dependency_path LIMIT 1",
        params![source_id, generation],
        |row| {
            Ok((
                row.get(0)?,
                CoverTask {
                    source_id: source_id.to_string(),
                    logical_path: row.get(1)?,
                    fingerprint: row.get(2)?,
                    profile: row.get(3)?,
                    generation,
                    session_epoch: row.get(4)?,
                    queue_order: row.get(5)?,
                },
            ))
        },
    )
    .optional()
}

/// Number of distinct comic cover tasks discovered in a running generation.
/// This is deliberately based on staged cover dependencies rather than
/// directory queue length: a directory task is an implementation detail and
/// must never be presented as a comic count in the UI.
pub fn count_staged_cover_tasks(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<u64> {
    conn.query_row(
        "SELECT COUNT(DISTINCT book_key) FROM remote_cover_stage
         WHERE source_id=?1 AND generation=?2
           AND session_epoch=COALESCE((SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2),'')",
        params![source_id, generation],
        |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn finish_cover_task(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    book_key: &str,
    dependency_path: &str,
    session_epoch: &str,
    status: &str,
    bytes: Option<&[u8]>,
) -> Result<()> {
    finish_cover_task_with_aliases(
        conn,
        source_id,
        generation,
        book_key,
        dependency_path,
        session_epoch,
        status,
        &[],
        bytes,
    )
}

/// Finish a staged cover task and persist any provider-facing cache aliases
/// alongside the canonical dependency. Opaque cloud providers expose a file
/// id to the existing cover API while the scanner indexes a logical path; the
/// alias row makes that cache entry removable after a later verified deletion,
/// even after the provider session (and its in-memory id map) is gone.
#[allow(clippy::too_many_arguments)]
pub fn finish_cover_task_with_aliases(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    book_key: &str,
    dependency_path: &str,
    session_epoch: &str,
    status: &str,
    cache_aliases: &[String],
    bytes: Option<&[u8]>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let dependency_path = super::model::normalize_path(dependency_path);
    if source_schema_has_proof_fields(&tx)?
        && !current_generation_is_active_with_epoch(
            &tx,
            source_id,
            generation,
            "Running",
            session_epoch,
        )?
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let staged: bool = if source_schema_has_proof_fields(&tx)? {
        tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM remote_cover_stage stage
               JOIN remote_scan_epoch epoch ON epoch.source_id=stage.source_id AND epoch.generation=stage.generation AND epoch.session_epoch=stage.session_epoch
               WHERE stage.source_id=?1 AND stage.generation=?2 AND stage.book_key=?3
                 AND stage.dependency_path=?4 AND stage.session_epoch=?5 AND stage.session_epoch <> '')",
            params![source_id, generation, book_key, dependency_path, session_epoch],
            |row| row.get(0),
        )?
    } else {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND book_key=?3 AND dependency_path=?4)",
            params![source_id, generation, book_key, dependency_path],
            |row| row.get(0),
        )?
    };
    if !staged {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if let Some(bytes) = bytes {
        tx.execute(
            "INSERT INTO remote_cover_partial_cache(book_key,dependency_fingerprint,bytes,updated_at)
             SELECT book_key,dependency_fingerprint,?2,?3 FROM remote_cover_stage WHERE source_id=?1 AND generation=?4 AND book_key=?5 AND dependency_path=?6 AND session_epoch=?7
             ON CONFLICT(book_key) DO UPDATE SET dependency_fingerprint=excluded.dependency_fingerprint,bytes=excluded.bytes,updated_at=excluded.updated_at",
            params![source_id, bytes, crate::db::now_ms(), generation, book_key, dependency_path, session_epoch],
        )?;
    }
    tx.execute(
        "UPDATE remote_cover_dependency SET status=?1 WHERE book_key=?2 AND dependency_path=?3",
        params![status, book_key, dependency_path],
    )?;
    if status == "partial_ready" {
        for alias in cache_aliases {
            // Opaque provider paths are also cache keys. Preserve the exact
            // spelling (for example `fid` rather than `/fid`) so later
            // verified cleanup hashes the same key that was written.
            let alias = alias.trim();
            if alias.is_empty() || alias == dependency_path {
                continue;
            }
            tx.execute(
                "INSERT INTO remote_cover_dependency(book_key,dependency_path,dependency_fingerprint,profile,status)
                 SELECT book_key,?2,dependency_fingerprint,profile,'cache_alias'
                 FROM remote_cover_dependency
                 WHERE book_key=?1 AND dependency_path=?3
                 ON CONFLICT(book_key,dependency_path) DO UPDATE SET
                   dependency_fingerprint=excluded.dependency_fingerprint,
                   profile=excluded.profile,
                   status='cache_alias'",
                params![book_key, alias, dependency_path],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM remote_cover_stage WHERE source_id=?1 AND generation=?2 AND book_key=?3 AND dependency_path=?4",
        params![source_id, generation, book_key, dependency_path],
    )?;
    tx.commit()
}

pub fn replace_verified_children(
    conn: &Connection,
    source_id: &str,
    parent: &str,
    paths: &[String],
    generation: i64,
    complete: bool,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    replace_verified_children_on(&tx, source_id, parent, paths, generation, complete)?;
    tx.commit()
}

/// Exact (case-sensitive, BINARY) prefix for strict descendants of a
/// normalized logical path. Callers compare with
/// `substr(logical_path,1,length(?prefix))=?prefix` instead of LIKE, so
/// `_`, `%`, `\\` metadata and case-only siblings can never be matched.
pub(crate) fn preview_descendant_prefix(normalized_path: &str) -> String {
    if normalized_path == "/" {
        "/".to_string()
    } else {
        format!("{normalized_path}/")
    }
}

fn parent_path(path: &str) -> String {
    let path = super::model::normalize_path(path);
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(index) => path[..index].to_string(),
    }
}

pub fn verify_remote_tombstone(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
) -> Result<bool> {
    if !source_schema_has_proof_fields(conn)? {
        return Ok(false);
    }
    // Closed gate: no deletion evidence exists for any provider, so no row
    // can be a verified tombstone regardless of scan state.  Tests may opt a
    // source in explicitly via `deletion_evidence::grant_test_evidence`.
    let logical_path = super::model::normalize_path(logical_path);
    let parent = parent_path(&logical_path);
    let source_fp: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM book_sources \
             WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(source_fp) = source_fp else {
        return Ok(false);
    };
    let listing_generation: Option<i64> = conn
        .query_row(
            "SELECT scan_generation FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2 AND listing_complete=1",
            params![source_id, parent],
            |row| row.get(0),
        )
        .optional()?;
    let Some(listing_generation) = listing_generation else {
        return Ok(false);
    };
    if !current_generation_is_active(conn, source_id, listing_generation, "Succeeded")? {
        return Ok(false);
    }
    let parent_id = crate::db::library_index_id(&source_fp, &parent);
    let has_legacy_proof: bool = conn.query_row(
        "SELECT EXISTS( \
           SELECT 1 FROM library_index child \
           JOIN remote_listing_state listing \
             ON listing.source_id=child.source_id AND listing.logical_path=?4 \
           JOIN remote_scan_state scan ON scan.source_id=child.source_id \
           JOIN remote_scan_epoch epoch ON epoch.source_id=scan.source_id AND epoch.generation=scan.generation AND epoch.source_fingerprint=?5 \
           WHERE child.source_id=?1 AND child.path=?2 AND child.parent_id=?3 \
             AND child.deleted=1 AND child.listing_complete=1 \
             AND child.scan_generation < listing.scan_generation \
             AND listing.listing_complete=1 \
             AND listing.scan_generation=scan.generation \
             AND scan.status='Succeeded' AND epoch.session_epoch <> '')",
        params![source_id, logical_path, parent_id, parent, source_fp],
        |row| row.get(0),
    )?;
    if !has_legacy_proof {
        return Ok(false);
    }
    // Deleting is authorised ONLY by explicit deletion evidence.  A completed
    // scan (Succeeded / ENUMERATED) is not deletion evidence by itself:
    // page-number or offset listings can miss items when the remote changes
    // between pages.  No provider currently offers VerifiedSnapshot,
    // AuthoritativePointCheck or VerifiedChangeLog, so this is closed for
    // every remote source (test fixtures opt in explicitly).
    let authorised = super::deletion_evidence::auto_deletion_authorised(
        conn,
        source_id,
        listing_generation,
    );
    if !authorised {
        // The evidence may have been recorded for a generation other than
        // the parent's listing generation (tests record per scan); production
        // never records any evidence.
        return Ok(false);
    }
    Ok(true)
}

pub fn load_verified_remote_tombstones(
    conn: &Connection,
    source_id: &str,
) -> Result<Vec<VerifiedRemoteTombstone>> {
    let source_type: Option<String> = conn
        .query_row(
            "SELECT type FROM book_sources WHERE id=?1",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(source_type) = source_type else {
        return Ok(Vec::new());
    };
    let paths = conn
        .prepare(
            "SELECT path FROM library_index \
             WHERE source_id=?1 AND deleted=1 ORDER BY path",
        )?
        .query_map([source_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    let dependency_prefix = format!("{source_type}|{source_id}|");
    let dependencies = conn
        .prepare(
            "SELECT book_key,dependency_path,status FROM remote_cover_dependency \
             WHERE substr(book_key,1,length(?1))=?1 ORDER BY book_key,dependency_path",
        )?
        .query_map([dependency_prefix], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;

    let mut verified = Vec::new();
    for path in paths {
        let path = super::model::normalize_path(&path);
        if !verify_remote_tombstone(conn, source_id, &path)? {
            continue;
        }
        let path_prefix = format!("{path}/");
        let logical_book = crate::db::book_key_of(&source_type, source_id, &path);
        let logical_book_prefix = format!("{logical_book}/");
        let dependency_paths = dependencies
            .iter()
            .filter(|(book_key, dependency_path, _status)| {
                let normalized_dependency_path = super::model::normalize_path(dependency_path);
                book_key == &logical_book
                    || book_key.starts_with(&logical_book_prefix)
                    || normalized_dependency_path == path
                    || normalized_dependency_path.starts_with(&path_prefix)
            })
            .map(|(_, dependency_path, status)| {
                // Provider cache aliases are opaque IDs. Keep their exact
                // spelling because cover/page/raw cache keys hash the raw
                // provider path (which may not start with '/'). Canonical
                // logical paths continue to use the normalized form.
                if status == "cache_alias" {
                    dependency_path.clone()
                } else {
                    super::model::normalize_path(dependency_path)
                }
            })
            .collect();
        verified.push(VerifiedRemoteTombstone {
            logical_path: path,
            dependency_paths,
        });
    }
    Ok(verified)
}

pub fn store_pending_task(conn: &Connection, task: &ScanDirectoryTask) -> Result<()> {
    let logical_generation = task.copy_generation.unwrap_or(task.generation);
    let session_epoch = if source_schema_has_proof_fields(conn)? {
        if !current_generation_is_active_with_epoch(
            conn,
            &task.source_id,
            logical_generation,
            "Running",
            &task.session_epoch,
        )? {
            return Err(rusqlite::Error::InvalidQuery);
        }
        task.session_epoch.clone()
    } else {
        String::new()
    };
    let path = super::model::normalize_path(&task.logical_path);
    // The in-memory queue is the live owner of a task; the spilled row is the
    // crash record (restart pulls it from here).  Upsert keeps the furthest
    // cursor for the same directory.
    conn.execute(
        "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,force_recheck,session_epoch,cursor,resumed_pages)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(source_id,generation,logical_path) DO UPDATE SET
           incremental=excluded.incremental,
           force_recheck=excluded.force_recheck,
           session_epoch=excluded.session_epoch,
           cursor=CASE
             WHEN excluded.resumed_pages > remote_scan_pending.resumed_pages THEN excluded.cursor
             ELSE remote_scan_pending.cursor END,
           resumed_pages=MAX(remote_scan_pending.resumed_pages, excluded.resumed_pages)",
        params![
            task.source_id,
            logical_generation,
            path,
            task.incremental as i64,
            task.force_recheck as i64,
            session_epoch,
            task.cursor,
            task.resumed_pages as i64
        ],
    )?;
    Ok(())
}

/// The resumed epoch of a restarted logical scan only re-tags the durable
/// frontier; staged pages and their epoch stay untouched (they are history of
/// the same logical scan, not of the old worker).
pub fn retag_pending_tasks_for_epoch(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session_epoch: &str,
) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE remote_scan_pending SET session_epoch=?1
         WHERE source_id=?2 AND generation=?3",
        params![session_epoch, source_id, generation],
    )?)
}

pub fn take_pending_task(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<Option<ScanDirectoryTask>> {
    let tx = conn.unchecked_transaction()?;
    let row: Option<(String, bool, bool, String, Option<String>, i64)> = tx.query_row("SELECT logical_path,incremental,force_recheck,session_epoch,cursor,resumed_pages FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 ORDER BY rowid DESC LIMIT 1", params![source_id, generation], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))).optional()?;
    if let Some((path, incremental, force_recheck, session_epoch, cursor, resumed_pages)) = row {
        tx.execute("DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3", params![source_id, generation, path])?;
        tx.commit()?;
        let task = ScanDirectoryTask::new(source_id, path, generation)
            .with_session_epoch(session_epoch)
            .with_cursor(cursor, resumed_pages.max(0) as u32);
        Ok(Some(if incremental {
            let task = task.incremental();
            if force_recheck {
                task.force_recheck()
            } else {
                task
            }
        } else {
            task
        }))
    } else {
        tx.commit()?;
        Ok(None)
    }
}

pub fn take_pending_task_for_session(
    conn: &Connection, source_id: &str, generation: i64, session: u64,
) -> Result<Option<ScanDirectoryTask>> {
    let token = i64::try_from(session).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let epoch: String = tx.query_row("SELECT session_epoch FROM remote_scan_epoch WHERE source_id=?1 AND generation=?2 AND session_token=?3", params![source_id,generation,token], |r| r.get(0))?;
    if !active_epoch_matches_on(&tx, source_id, generation, &epoch)? || !current_generation_is_active(&tx, source_id, generation, "Running")? { return Err(rusqlite::Error::InvalidQuery); }
    let row: Option<(String, bool, bool, Option<String>, i64)> = tx.query_row("SELECT logical_path,incremental,force_recheck,cursor,resumed_pages FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND session_epoch=?3 ORDER BY rowid DESC LIMIT 1", params![source_id,generation,epoch], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
    let task = if let Some((path, incremental, force_recheck, cursor, resumed_pages)) = row {
        tx.execute("DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3 AND session_epoch=?4", params![source_id,generation,path,epoch])?;
        let task = ScanDirectoryTask::new(source_id,path,generation).with_session_epoch(epoch).with_cursor(cursor,resumed_pages.max(0) as u32);
        Some(if incremental { let task=task.incremental(); if force_recheck { task.force_recheck() } else { task } } else { task })
    } else { None };
    tx.commit()?; Ok(task)
}

pub fn pending_task_count(
    conn: &Connection,
    source_id: &str,
    generation: i64,
) -> Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM remote_scan_pending WHERE source_id=?1 AND generation=?2",
        params![source_id, generation],
        |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
    )
}

/// Carry completed staging work from a superseded generation into a new
/// logical scan, and ALWAYS discard the old generation's uncommitted
/// progress/pages/pending rows (even when no complete stage row exists).
/// Returns true when complete staged directories were copied (caller should
/// then rebuild the frontier); false means the new scan starts fresh from root.
pub fn copy_completed_generation_on(
    conn: &Connection,
    source_id: &str,
    old_generation: i64,
    new_generation: i64,
    session_epoch: &str,
) -> Result<bool> {
    if old_generation == new_generation {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let staged_count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM remote_scan_listing_stage
         WHERE source_id=?1 AND generation=?2 AND directory_complete=1",
        params![source_id, old_generation],
        |row| row.get(0),
    )?;
    if staged_count > 0 {
        tx.execute(
            "INSERT OR REPLACE INTO remote_scan_listing_stage
             (source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,
              incremental,session_epoch,directory_complete,completion_verified,force_recheck,descend_children)
             SELECT source_id,?3,logical_path,content_fingerprint,asset_kind,entries_json,
                    incremental,?4,1,completion_verified,force_recheck,descend_children
               FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND directory_complete=1",
            params![source_id, old_generation, new_generation, session_epoch],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO remote_cover_stage
             (source_id,generation,book_key,dependency_path,dependency_fingerprint,profile,session_epoch,queue_order)
             SELECT source_id,?3,book_key,dependency_path,dependency_fingerprint,profile,?4,queue_order
               FROM remote_cover_stage WHERE source_id=?1 AND generation=?2",
            params![source_id, old_generation, new_generation, session_epoch],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO remote_scan_preview
             (source_id,generation,asset_id,parent_asset_id,logical_path,name,entry_type,asset_kind,
              size,modified_at,content_fingerprint,provider_file_id,source_fingerprint,session_epoch,sort_key)
             SELECT source_id,?3,asset_id,parent_asset_id,logical_path,name,entry_type,asset_kind,
                    size,modified_at,content_fingerprint,provider_file_id,source_fingerprint,?4,sort_key
               FROM remote_scan_preview WHERE source_id=?1 AND generation=?2",
            params![source_id, old_generation, new_generation, session_epoch],
        )?;
    }
    for table in [
        "remote_scan_listing_pages",
        "remote_scan_dir_progress",
        "remote_scan_pending",
        "remote_cover_stage",
        "remote_scan_preview",
        "remote_scan_listing_stage",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE source_id=?1 AND generation=?2"),
            params![source_id, old_generation],
        )?;
    }
    tx.commit()?;
    Ok(staged_count > 0)
}

/// Rebuild the complete durable resume frontier for one running generation.
///
/// * complete staged directories (`remote_scan_listing_stage`) are never
///   re-listed;
/// * in-progress directories (`remote_scan_dir_progress`) resume with their
///   persisted cursor/resumed_pages (or get their cursor copied into an
///   existing pending row);
/// * children of every complete staged directory that are not complete,
///   pending or in progress are re-enqueued (so losing the in-memory BFS queue
///   can never drop a subtree);
/// * the root is enqueued fresh only when it is in none of those sets.
pub fn rebuild_resume_frontier_on(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    session_epoch: &str,
    root: &str,
    mode: &str,
    force_recheck: bool,
) -> Result<Vec<ScanDirectoryTask>> {
    if !current_generation_is_active_with_epoch(conn, source_id, generation, "Running", session_epoch)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut queued: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut complete: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stage_rows: Vec<(String, String, i64, i64, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT logical_path,entries_json,incremental,force_recheck,descend_children
             FROM remote_scan_listing_stage WHERE source_id=?1 AND generation=?2 AND directory_complete=1 ORDER BY logical_path",
        )?;
        let rows = stmt.query_map(params![source_id, generation], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (path, json, incremental, force, descend) = row?;
            let normalized = super::model::normalize_path(&path);
            complete.insert(normalized.clone());
            queued.insert(normalized);
            stage_rows.push((path, json, incremental, force, descend));
        }
    }
    let mut progress_rows: Vec<(String, String, Option<String>, i64, i64, i64, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT logical_path,session_epoch,next_cursor,resumed_pages,force_recheck,page_count,incremental
             FROM remote_scan_dir_progress WHERE source_id=?1 AND generation=?2 ORDER BY logical_path",
        )?;
        let rows = stmt.query_map(params![source_id, generation], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        for row in rows {
            let (path, epoch, cursor, resumed, force, pages, incremental) = row?;
            let normalized = super::model::normalize_path(&path);
            queued.insert(normalized.clone());
            progress_rows.push((
                normalized,
                epoch,
                cursor,
                resumed.max(pages).max(0),
                force,
                pages,
                incremental,
            ));
        }
    }
    // Permanently failed directories of this logical scan must never be
    // re-enqueued from a completed parent's entries on resume: their failure
    // evidence is what makes the terminal conclusion PARTIAL, and retrying
    // them forever would block/duplicate the walk.
    {
        let mut stmt = conn.prepare(
            "SELECT logical_path FROM remote_scan_dir_task
             WHERE source_id=?1 AND logical_scan_id=?2 AND state='failed'",
        )?;
        let rows = stmt.query_map(params![source_id, generation], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            queued.insert(super::model::normalize_path(&row?));
        }
    }
    let mut pending_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut stmt = conn.prepare(
            "SELECT logical_path,session_epoch FROM remote_scan_pending WHERE source_id=?1 AND generation=?2",
        )?;
        let rows = stmt.query_map(params![source_id, generation], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (path, epoch) = row?;
            if epoch == session_epoch {
                let normalized = super::model::normalize_path(&path);
                queued.insert(normalized.clone());
                pending_paths.insert(normalized);
            }
        }
    }
    let mut tasks: Vec<ScanDirectoryTask> = Vec::new();
    for (path, _epoch, cursor, resumed, force, _pages, progress_incremental) in progress_rows {
        if complete.contains(&path) {
            continue;
        }
        if pending_paths.contains(&path) {
            // Hydrate the existing pending row with the durable page cursor
            // in the same place so take_pending_task_for_session resumes mid
            // directory instead of restarting page 1.
            if cursor.is_some() {
                conn.execute(
                    "UPDATE remote_scan_pending SET cursor=?1,resumed_pages=?2
                     WHERE source_id=?3 AND generation=?4 AND logical_path=?5
                       AND session_epoch=?6 AND COALESCE(resumed_pages,0)<=?2",
                    params![cursor, resumed, source_id, generation, &path, session_epoch],
                )?;
            }
            continue;
        }
        let task = ScanDirectoryTask::new(source_id, &path, generation)
            .with_session_epoch(session_epoch)
            .with_cursor(cursor, resumed as u32);
        let task = if progress_incremental != 0 {
            let task = task.incremental();
            if force != 0 { task.force_recheck() } else { task }
        } else {
            task
        };
        tasks.push(task);
    }
    let root_normalized = super::model::normalize_path(root);
    if !queued.contains(&root_normalized) {
        queued.insert(root_normalized.clone());
        let task = ScanDirectoryTask::new(source_id, root_normalized, generation)
            .with_session_epoch(session_epoch);
        let task = if mode == "incremental" {
            let task = task.incremental();
            if force_recheck { task.force_recheck() } else { task }
        } else {
            task
        };
        tasks.push(task);
    }
    for (_stage_path, json, incremental, force, descend) in stage_rows {
        if incremental != 0 && force == 0 && descend == 0 {
            continue;
        }
        let entries: Vec<RemoteEntry> = serde_json::from_str(&json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        for entry in entries {
            if !entry.is_dir {
                continue;
            }
            let child = super::model::normalize_path(&entry.logical_path);
            if !queued.insert(child.clone()) {
                continue;
            }
            let task = ScanDirectoryTask::new(source_id, child, generation)
                .with_session_epoch(session_epoch);
            let task = if incremental != 0 {
                let task = task.incremental();
                if force != 0 { task.force_recheck() } else { task }
            } else {
                task
            };
            tasks.push(task);
        }
    }
    // Breadth-first: shallower directories first, preserving discovery order
    // among the same depth (stable sort).
    tasks.sort_by(|a, b| {
        a.logical_path
            .matches('/')
            .count()
            .cmp(&b.logical_path.matches('/').count())
            .then_with(|| a.logical_path.cmp(&b.logical_path))
    });
    Ok(tasks)
}

/// Ask the running logical scan to list one directory next (the user just
/// opened it).  If that directory is already waiting in the durable frontier
/// its task is moved to the front (its cursor and epoch are preserved); if it
/// is not queued at all (never reached yet, or already done) a fresh task is
/// pushed in front so the scan discovers it before continuing the backlog.
/// Returns false when no running scan exists for the source.
pub fn push_directory_front_on(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
) -> Result<bool> {
    let running: Option<(i64, String)> = conn
        .query_row(
            "SELECT generation, COALESCE((SELECT session_epoch FROM remote_scan_epoch
                WHERE source_id=?1 AND generation=remote_scan_state.generation),'')
             FROM remote_scan_state WHERE source_id=?1 AND status='Running'",
            [source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((generation, session_epoch)) = running else {
        return Ok(false);
    };
    let path = super::model::normalize_path(logical_path);
    let tx = conn.unchecked_transaction()?;
    let existing: Option<(String, i64, Option<String>, i64)> = tx
        .query_row(
            "SELECT session_epoch, incremental, cursor, resumed_pages
             FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
            params![source_id, generation, path],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            },
        )
        .optional()?;
    match existing {
        Some((epoch, incremental, cursor, resumed_pages)) => {
            // Delete then re-insert: SQLite gives the newest row the highest
            // rowid, and `take_pending_task` pops ORDER BY rowid DESC, so the
            // directory the user is looking at is claimed next.
            tx.execute(
                "DELETE FROM remote_scan_pending WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
                params![source_id, generation, path],
            )?;
            tx.execute(
                "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,force_recheck,session_epoch,cursor,resumed_pages)
                 VALUES(?1,?2,?3,?4,0,?5,?6,?7)",
                params![source_id, generation, path, incremental, epoch, cursor, resumed_pages],
            )?;
        }
        None => {
            // Not in the frontier.  Only push it when the directory was not
            // already staged in this generation (a completed directory is
            // not re-listed just because its card was shown).
            let staged: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM remote_scan_listing_stage
                 WHERE source_id=?1 AND generation=?2 AND logical_path=?3 AND directory_complete=1)",
                params![source_id, generation, path],
                |row| row.get(0),
            )?;
            if !staged {
                tx.execute(
                    "INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,force_recheck,session_epoch,cursor,resumed_pages)
                     VALUES(?1,?2,?3,0,0,?4,NULL,0)
                     ON CONFLICT(source_id,generation,logical_path) DO NOTHING",
                    params![source_id, generation, path, session_epoch],
                )?;
            }
        }
    }
    tx.commit()?;
    Ok(true)
}

pub fn load_complete_image_folder_manifest(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
) -> Result<Vec<RemoteImageEntry>> {
    let logical_path = super::model::normalize_path(logical_path);
    let proof: Option<(i64, String)> = conn
        .query_row(
            "SELECT li.scan_generation, li.content_fingerprint
             FROM library_index li
             JOIN remote_listing_state rs
               ON rs.source_id=li.source_id AND rs.logical_path=li.path
              AND rs.scan_generation=li.scan_generation
              AND rs.content_fingerprint=li.content_fingerprint
             WHERE li.source_id=?1 AND li.path=?2 AND li.entry_type='dir'
               AND li.asset_kind='ImageFolder' AND li.listing_complete=1 AND li.deleted=0
               AND rs.listing_complete=1",
            params![source_id, logical_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((generation, _folder_fingerprint)) = proof else {
        return Ok(Vec::new());
    };

    let prefix = if logical_path == "/" {
        "/".to_string()
    } else {
        format!("{logical_path}/")
    };
    let mut stmt = conn.prepare(
        "SELECT path,name,size,modified_at,content_fingerprint
         FROM library_index
         WHERE source_id=?1 AND path LIKE ?2 AND entry_type='file'
           AND asset_kind='ImageFile' AND scan_generation=?3
           AND listing_complete=1 AND deleted=0
         ORDER BY path",
    )?;
    let like = format!("{prefix}%");
    let rows = stmt.query_map(params![source_id, like, generation], |row| {
        Ok(RemoteImageEntry {
            logical_path: row.get(0)?,
            name: row.get(1)?,
            size: row
                .get::<_, Option<i64>>(2)?
                .map(|value| value.max(0) as u64),
            mtime: row.get(3)?,
            fingerprint: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        })
    })?;
    let mut entries = Vec::new();
    for row in rows {
        let entry = row?;
        let remainder = entry.logical_path.strip_prefix(&prefix).unwrap_or("");
        if !remainder.is_empty() && !remainder.contains('/') {
            entries.push(entry);
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod remote_folder_manifest_tests {
    use super::*;

    fn manifest_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE library_index (
                source_id TEXT NOT NULL, parent_id TEXT, name TEXT NOT NULL, path TEXT NOT NULL,
                entry_type TEXT NOT NULL, size INTEGER, modified_at INTEGER, asset_kind TEXT,
                content_fingerprint TEXT, scan_generation INTEGER, listing_complete INTEGER NOT NULL,
                deleted INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE remote_listing_state (
                source_id TEXT NOT NULL, logical_path TEXT NOT NULL, content_fingerprint TEXT,
                scan_generation INTEGER NOT NULL, listing_complete INTEGER NOT NULL
             );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn complete_image_folder_manifest_loads_only_committed_image_children() {
        let conn = manifest_db();
        conn.execute(
            "INSERT INTO library_index VALUES('s','root','Book','/Book','dir',NULL,NULL,'ImageFolder','folder-fp',4,1,0)",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('s','/Book','folder-fp',4,1)",
            [],
        )
        .unwrap();
        for (name, path, kind) in [
            ("2.jpg", "/Book/2.jpg", "ImageFile"),
            ("note.txt", "/Book/note.txt", "Other"),
        ] {
            conn.execute(
                "INSERT INTO library_index VALUES('s',NULL,?1,?2,'file',3,7,?3,'child-fp',4,1,0)",
                params![name, path, kind],
            )
            .unwrap();
        }

        let entries = load_complete_image_folder_manifest(&conn, "s", "/Book").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].logical_path, "/Book/2.jpg");
        assert_eq!(entries[0].fingerprint, "child-fp");
    }

    #[test]
    fn incomplete_or_generation_mismatched_folder_manifest_is_rejected() {
        let conn = manifest_db();
        conn.execute(
            "INSERT INTO library_index VALUES('s','root','Book','/Book','dir',NULL,NULL,'ImageFolder','folder-fp',4,1,0)",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('s','/Book','folder-fp',5,1)",
            [],
        )
        .unwrap();

        assert!(load_complete_image_folder_manifest(&conn, "s", "/Book")
            .unwrap()
            .is_empty());
    }
}

#[cfg(test)]
mod verified_remote_deletion_tests {
    use super::*;

    /// Tests in this module exercise the downstream tombstone/cleanup paths
    /// that used to follow a completed listing.  Deletion now additionally
    /// requires explicit evidence, so opt these fixtures in after they build
    /// their completed state.  Production code never records evidence.
    fn grant_evidence_for(conn: &Connection, source_id: &str, generation: i64) {
        let _ = crate::remote_scan::deletion_evidence::record_deletion_evidence(
            conn,
            source_id,
            generation,
            crate::remote_scan::deletion_evidence::DeletionEvidence::VerifiedSnapshot,
        );
    }

    fn deletion_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,path TEXT,root_id TEXT);\
             CREATE TABLE library_index(\
               id TEXT PRIMARY KEY,source_id TEXT NOT NULL,parent_id TEXT,name TEXT,path TEXT,entry_type TEXT,\
               size INTEGER,modified_at INTEGER,asset_kind TEXT,content_fingerprint TEXT,\
               scan_generation INTEGER,listing_complete INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO book_sources VALUES('source','webdav','canonical-source','/',NULL)",
            [],
        )
        .unwrap();
        conn
    }

    fn insert_child(conn: &Connection, source_id: &str, source_fp: &str, path: &str) {
        let parent = path
            .rsplit_once('/')
            .map(|(parent, _)| if parent.is_empty() { "/" } else { parent })
            .unwrap();
        conn.execute(
            "INSERT INTO library_index(id,source_id,parent_id,name,path,entry_type,scan_generation,listing_complete,deleted,updated_at)\
             VALUES(?1,?2,?3,?4,?5,'file',1,1,0,1)",
            params![
                crate::db::library_index_id(source_fp, path),
                source_id,
                crate::db::library_index_id(source_fp, parent),
                path.rsplit('/').next().unwrap(),
                path,
            ],
        )
        .unwrap();
    }

    fn set_scan_state(conn: &Connection, generation: i64, status: &str) {
        bind_scan_epoch(conn, "source", generation, "/", generation as u64).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source',?1,'Snapshot',?2)\
             ON CONFLICT(source_id) DO UPDATE SET status=excluded.status,generation=excluded.generation",
            params![status, generation],
        )
        .unwrap();
    }

    fn terminal_fixture() -> (Connection, String) {
        let conn = deletion_db();
        set_scan_state(&conn, 1, "Running");
        conn.execute("INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at) VALUES('source','webdav','/','full',1,'running',1)", []).unwrap();
        let epoch = conn.query_row("SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=1", [], |r| r.get(0)).unwrap();
        (conn, epoch)
    }
    fn terminal_stage_root(conn: &Connection, epoch: &str, json: &str) {
        conn.execute("INSERT INTO remote_scan_listing_stage(source_id,generation,logical_path,content_fingerprint,asset_kind,entries_json,incremental,session_epoch,directory_complete) VALUES('source',1,'/','root','ContainerDir',?1,0,?2,1)", params![json, epoch]).unwrap();
    }
    fn terminal_call(conn: &Connection, epoch: &str, partial: Option<&str>) -> Result<bool> {
        finalize_scan_fenced(conn, "source", 1, epoch, "/", "full", partial, None)
    }
    #[test]
    fn staged_directory_preserves_only_matching_live_cover_assets() {
        let _guard = crate::test_globals::db_test_lock();
        let (conn, epoch) = terminal_fixture();
        terminal_stage_root(&conn, &epoch, "[]");
        let fp = "canonical-source";
        let folder = crate::db::library_index_id(fp, "/Book");
        let root = crate::db::library_index_id(fp, "/");
        insert_child(&conn, "source", fp, "/Book");
        insert_child(&conn, "source", fp, "/Book/a.cbz");
        conn.execute(
            "UPDATE library_index SET entry_type='dir', asset_kind='ContainerDir' WHERE id=?1",
            [&folder],
        )
        .unwrap();
        conn.execute(
            "UPDATE library_index SET asset_kind='ArchiveFile' WHERE entry_type='file'",
            [],
        )
        .unwrap();
        super::super::cover_store::upsert_route_on(
            &conn,
            "source",
            &folder,
            "/Book",
            Some(&root),
            "115",
            Some("cid1"),
            fp,
            0,
            "old",
            1,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_scan_preview(source_id,generation,asset_id,parent_asset_id,logical_path,name,
             entry_type,asset_kind,content_fingerprint,provider_file_id,source_fingerprint,session_epoch)
             VALUES('source',1,?1,?2,'/Book','Book','dir','PlainDir','v','cid1',?3,?4)",
            params![folder, root, fp, epoch],
        ).unwrap();
        let view = || {
            let rows = crate::remote_scan::catalog::directory_view_on(&conn, "source", "/", 0, 200)
                .unwrap();
            assert_eq!(rows.entries.len(), 1);
            rows.entries.into_iter().next().unwrap()
        };
        let asset = crate::db::library_index_id(fp, "/Book/a.cbz");
        assert_eq!(view().representative_asset_id.as_ref(), Some(&asset));
        conn.execute(
            "INSERT INTO remote_directory_cover(source_id,directory_asset_id,representative_asset_id,selection_reason,revision)
             VALUES('source',?1,?2,'natural_order',1)",
            params![folder, asset],
        ).unwrap();
        conn.execute(
            "INSERT INTO remote_cover_variant(source_id,asset_id,content_revision,selection_revision,profile,state,revision,updated_at)
             VALUES('source',?1,'v','default','340x480@1','ready',1,1)",
            [&asset],
        ).unwrap();
        let profile = super::super::cover_store::DEFAULT_COVER_PROFILE;
        crate::cache::remote_cover_cache_write(
            "source",
            &asset,
            "v",
            "default",
            profile,
            1,
            1,
            &[1, 2, 3, 255],
        )
        .unwrap();
        let card = view();
        assert!(card.cover.ready);
        let selected = card.representative_asset_id.unwrap();
        let cached =
            crate::cache::remote_cover_cache_read("source", &selected, "v", "default", profile);
        assert_eq!(cached.unwrap().0, [1, 2, 3, 255]);
        crate::cache::remote_cover_cache_delete("source", &asset, "v", "default", profile).unwrap();
        conn.execute(
            "UPDATE library_index SET deleted=1 WHERE entry_type='file'",
            [],
        )
        .unwrap();
        assert!(view().representative_asset_id.is_none());
        conn.execute(
            "UPDATE library_index SET asset_kind='ImageFolder' WHERE id=?1",
            [&folder],
        )
        .unwrap();
        assert_eq!(
            view().kind,
            crate::remote_scan::catalog::CatalogEntryKind::ImageFolder
        );
        conn.execute("UPDATE remote_scan_preview SET provider_file_id='cid2'", [])
            .unwrap();
        assert_eq!(
            view().kind,
            crate::remote_scan::catalog::CatalogEntryKind::PlainDir
        );
    }

    #[test]
    fn terminal_fence_rejects_unproven_or_stale_and_preserves_stage() {
        let (conn, epoch) = terminal_fixture();
        assert!(terminal_call(&conn, &epoch, None).is_err());
        terminal_stage_root(&conn, &epoch, "[]");
        assert!(terminal_call(&conn, "stale", None).is_err());
        conn.execute("INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,session_epoch) VALUES('source',1,'/pending',0,?1)", [&epoch]).unwrap();
        assert!(terminal_call(&conn, &epoch, None).is_err());
        let state: String = conn.query_row("SELECT status FROM remote_scan_state WHERE source_id='source'", [], |r| r.get(0)).unwrap();
        let stages: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage", [], |r| r.get(0)).unwrap();
        let pending: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_pending", [], |r| r.get(0)).unwrap();
        assert_eq!((state.as_str(), stages, pending), ("Running",1,1));
        let (removed, removed_epoch) = terminal_fixture();
        terminal_stage_root(&removed, &removed_epoch, "[]");
        removed.execute("ALTER TABLE book_sources ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0", []).unwrap();
        removed.execute("UPDATE book_sources SET deleted=1 WHERE id='source'", []).unwrap();
        assert!(terminal_call(&removed, &removed_epoch, None).is_err());
    }
    #[test]
    fn terminal_empty_root_is_enumerated_and_partial_is_never_success() {
        let (conn, epoch) = terminal_fixture(); terminal_stage_root(&conn, &epoch, "[]");
        assert!(!terminal_call(&conn, &epoch, None).unwrap());
        let state: (String,String,i64) = conn.query_row("SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT state FROM remote_scan_run WHERE source_id='source'),(SELECT COUNT(*) FROM remote_scan_baseline)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(state, ("Succeeded".into(), "ENUMERATED".into(), 1));
        assert!(terminal_call(&conn, &epoch, None).is_err());
        let (conn, epoch) = terminal_fixture(); terminal_stage_root(&conn, &epoch, "[]");
        assert!(terminal_call(&conn, &epoch, Some("partialDirectories")).unwrap());
        let state: (String,String,i64) = conn.query_row("SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT state FROM remote_scan_run WHERE source_id='source'),(SELECT COUNT(*) FROM remote_scan_baseline)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(state, ("Failed".into(), "PARTIAL".into(), 0));
    }
    #[test]
    fn terminal_resumed_epoch_rejects_old_stage_and_old_worker_claim() {
        let (conn, epoch1) = terminal_fixture(); terminal_stage_root(&conn, &epoch1, "[]");
        conn.execute("INSERT INTO remote_scan_pending(source_id,generation,logical_path,incremental,session_epoch) VALUES('source',1,'/pending',0,?1)", [&epoch1]).unwrap();
        let epoch2 = advance_logical_scan_on(&conn, "source", 1, "/", 22).unwrap().unwrap();
        retag_pending_tasks_for_epoch(&conn, "source", 1, &epoch2).unwrap();
        assert!(take_pending_task_for_session(&conn, "source", 1, 1).is_err());
        let stale_checkpoint = RemoteScanState { source_id: "source".into(), status: super::super::model::RemoteScanStatus::Running, mode: super::super::model::RemoteScanMode::Snapshot, generation: 1, checkpoint: Some("stale".into()), last_success_at: None, error_code: None };
        assert!(mark_scan_status_fenced(&conn, &stale_checkpoint, &epoch1).is_err());
        assert!(terminal_call(&conn, &epoch1, None).is_err());
        assert!(terminal_call(&conn, &epoch2, None).is_err());
        let counts: (i64,i64) = conn.query_row("SELECT (SELECT COUNT(*) FROM remote_scan_listing_stage),(SELECT COUNT(*) FROM remote_scan_pending)", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(counts, (1,1));
    }
    #[test]
    fn legacy_stage_writer_is_complete_only_and_fails_closed_on_bad_json_or_old_epoch() {
        let (conn, epoch1) = terminal_fixture(); terminal_stage_root(&conn, &epoch1, "broken-json");
        // Partial writes into the legacy table are rejected outright: partial
        // page progress must go through commit_listing_page_fenced.
        assert!(stage_listing_page_verified(&conn, "source", "/", &[], 1, "new", RemoteAssetKind::ContainerDir, false, &epoch1, false, false).is_err());
        // Complete legacy write still fails closed on existing bad JSON.
        assert!(stage_listing_page_verified(&conn, "source", "/", &[], 1, "new", RemoteAssetKind::ContainerDir, false, &epoch1, true, false).is_err());
        let before: String = conn.query_row("SELECT entries_json FROM remote_scan_listing_stage", [], |r| r.get(0)).unwrap();
        assert_eq!(before, "broken-json");
        conn.execute("UPDATE remote_scan_listing_stage SET entries_json='[]'", []).unwrap();
        let epoch2 = advance_logical_scan_on(&conn, "source", 1, "/", 22).unwrap().unwrap();
        assert!(stage_listing_page_verified(&conn, "source", "/", &[], 1, "new", RemoteAssetKind::ContainerDir, false, &epoch1, true, false).is_err());
        assert!(stage_listing_page_verified(&conn, "source", "/", &[], 1, "new", RemoteAssetKind::ContainerDir, false, &epoch2, false, false).is_err());
        stage_listing_page_verified(&conn, "source", "/", &[], 1, "new", RemoteAssetKind::ContainerDir, false, &epoch2, true, false).unwrap();
        let complete: i64 = conn.query_row("SELECT directory_complete FROM remote_scan_listing_stage", [], |r| r.get(0)).unwrap();
        assert_eq!(complete, 1);
    }
    #[test]
    fn terminal_cover_wake_follows_commit_and_is_exactly_once() {
        let (conn, epoch) = terminal_fixture(); terminal_stage_root(&conn, &epoch, "[]");
        let task = CoverTask { source_id: "source".into(), logical_path: "/book.cbz".into(), fingerprint: "v1".into(), profile: "default".into(), generation: 1, session_epoch: epoch.clone(), queue_order: 0 };
        stage_cover_task(&conn, 1, "webdav|source|/book.cbz", &task).unwrap();
        conn.execute_batch("CREATE TRIGGER fault BEFORE INSERT ON remote_scan_baseline BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        super::super::cover_revision_stream::reset_wake_decided_count();
        assert!(terminal_call(&conn, &epoch, None).is_err());
        assert_eq!(super::super::cover_revision_stream::wake_decided_count(), 0);
        let counts: (i64,i64) = conn.query_row("SELECT (SELECT COUNT(*) FROM remote_cover_stage),(SELECT COUNT(*) FROM remote_cover_job)", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(counts, (1,0));
        conn.execute_batch("DROP TRIGGER fault;").unwrap();
        assert!(!terminal_call(&conn, &epoch, None).unwrap());
        assert_eq!(super::super::cover_revision_stream::wake_decided_count(), 1);
        assert!(terminal_call(&conn, &epoch, None).is_err());
        assert_eq!(super::super::cover_revision_stream::wake_decided_count(), 1);
    }
    #[test]
    fn interrupted_terminal_is_fenced_atomic_and_preserves_stage() {
        let (conn, epoch) = terminal_fixture(); terminal_stage_root(&conn, &epoch, "[]");
        assert!(record_interrupted_fenced(&conn, "source", 1, "stale", "storage").is_err());
        conn.execute_batch("CREATE TRIGGER interrupted_fault BEFORE UPDATE ON remote_scan_config BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(record_interrupted_fenced(&conn, "source", 1, &epoch, "storage").is_err());
        let before: (String,i64) = conn.query_row("SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT COUNT(*) FROM remote_scan_listing_stage)", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(before, ("Running".into(),1));
        conn.execute_batch("DROP TRIGGER interrupted_fault;").unwrap();
        record_interrupted_fenced(&conn, "source", 1, &epoch, "storage").unwrap();
        let after: (String,String,String,i64) = conn.query_row("SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT status FROM remote_scan_config WHERE source_id='source'),(SELECT state FROM remote_scan_run WHERE source_id='source'),(SELECT COUNT(*) FROM remote_scan_listing_stage)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(after, ("interrupted".into(),"degraded".into(),"PAUSED".into(),1));
    }
    #[test]
    fn terminal_failure_rolls_back_publication_and_keeps_stage() {
        for trigger in [
            "CREATE TRIGGER fault BEFORE UPDATE ON remote_scan_config BEGIN SELECT RAISE(ABORT,'injected'); END;",
            "CREATE TRIGGER fault BEFORE INSERT ON remote_scan_run BEGIN SELECT RAISE(ABORT,'injected'); END;",
            "CREATE TRIGGER fault BEFORE INSERT ON remote_scan_baseline BEGIN SELECT RAISE(ABORT,'injected'); END;",
        ] {
            let (conn, epoch) = terminal_fixture();
            let entry = RemoteEntry { name: "book.cbz".into(), logical_path: "/book.cbz".into(), provider_path: None, is_dir: false, size: None, mtime: None, asset_kind: RemoteAssetKind::ArchiveFile };
            terminal_stage_root(&conn, &epoch, &serde_json::to_string(&vec![entry]).unwrap());
            conn.execute_batch(trigger).unwrap();
            assert!(terminal_call(&conn, &epoch, None).is_err());
            let state: (String,i64,i64,i64,i64,i64) = conn.query_row("SELECT (SELECT status FROM remote_scan_state WHERE source_id='source'),(SELECT COUNT(*) FROM remote_scan_run),(SELECT COUNT(*) FROM remote_scan_listing_stage),(SELECT COUNT(*) FROM remote_scan_baseline),(SELECT COUNT(*) FROM library_index),(SELECT COUNT(*) FROM remote_listing_state)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).unwrap();
            assert_eq!(state, ("Running".into(), 0, 1, 0, 0, 0));
        }
        let (conn, epoch) = terminal_fixture(); terminal_stage_root(&conn, &epoch, "not-json");
        assert!(terminal_call(&conn, &epoch, None).is_err());
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM remote_scan_listing_stage", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn first_scan_progressive_publication_writes_durable_listing_proof() {
        let conn = deletion_db();
        set_scan_state(&conn, 1, "Running");
        let entries = vec![RemoteEntry {
            name: "book.zip".into(),
            logical_path: "/book.zip".into(),
            provider_path: Some("fid-book".into()),
            is_dir: false,
            size: Some(123),
            mtime: Some(1),
            asset_kind: RemoteAssetKind::ArchiveFile,
        }];
        publish_first_scan_listing(
            &conn,
            "source",
            "/",
            &entries,
            1,
            "fp-root",
            RemoteAssetKind::ContainerDir,
        )
        .unwrap();
        let (deleted, listing_complete, generation): (i64, i64, i64) = conn
            .query_row(
                "SELECT deleted,listing_complete,scan_generation FROM library_index WHERE source_id='source' AND path='/book.zip'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((deleted, listing_complete, generation), (0, 1, 1));
        let (complete, state_gen): (i64, i64) = conn
            .query_row(
                "SELECT listing_complete,scan_generation FROM remote_listing_state WHERE source_id='source' AND logical_path='/'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((complete, state_gen), (1, 1));
    }

    #[test]
    fn legacy_proof_without_session_epoch_is_rejected() {
        let conn = deletion_db();
        insert_child(&conn, "source", "canonical-source", "/gone.cbz");
        conn.execute(
            "UPDATE library_index SET deleted=1 WHERE source_id='source' AND path='/gone.cbz'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/','root-v2',2,1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Succeeded','Snapshot',2)",
            [],
        )
        .unwrap();

        assert!(!verify_remote_tombstone(&conn, "source", "/gone.cbz").unwrap());
    }

    #[test]
    fn stale_terminal_write_cannot_regress_newer_generation() {
        let conn = deletion_db();
        let state = |generation, status| RemoteScanState {
            source_id: "source".into(),
            status,
            mode: super::super::model::RemoteScanMode::Snapshot,
            generation,
            checkpoint: None,
            last_success_at: None,
            error_code: None,
        };
        bind_scan_epoch(&conn, "source", 2, "/", 2).unwrap();
        mark_scan_status(
            &conn,
            &state(2, super::super::model::RemoteScanStatus::Running),
        )
        .unwrap();
        bind_scan_epoch(&conn, "source", 3, "/", 3).unwrap();
        mark_scan_status(
            &conn,
            &state(3, super::super::model::RemoteScanStatus::Running),
        )
        .unwrap();

        assert!(mark_scan_status(
            &conn,
            &state(2, super::super::model::RemoteScanStatus::Failed)
        )
        .is_err());
        let current: (i64, String) = conn
            .query_row(
                "SELECT generation,status FROM remote_scan_state WHERE source_id='source'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(current, (3, "Running".into()));
    }

    #[test]
    fn complete_current_root_listing_tombstones_exact_children_without_root_row() {
        let conn = deletion_db();
        insert_child(&conn, "source", "canonical-source", "/gone.cbz");
        insert_child(&conn, "source", "canonical-source", "/kept.cbz");
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/','root-v2',2,1)",
            [],
        )
        .unwrap();
        set_scan_state(&conn, 2, "Running");

        grant_evidence_for(&conn, "source", 2);
        replace_verified_children(&conn, "source", "///", &["/kept.cbz/".to_string()], 2, true)
            .unwrap();

        let states: (i64, i64) = conn
            .query_row(
                "SELECT SUM(path='/gone.cbz' AND deleted=1),SUM(path='/kept.cbz' AND deleted=0) FROM library_index WHERE source_id='source'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(states, (1, 1));
    }

    #[test]
    fn verified_empty_non_root_listing_tombstones_only_direct_children_without_parent_row() {
        let conn = deletion_db();
        insert_child(&conn, "source", "canonical-source", "/Shelf/gone.cbz");
        insert_child(
            &conn,
            "source",
            "canonical-source",
            "/Shelf/Nested/keep.cbz",
        );
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/Shelf','shelf-v2',2,1)",
            [],
        )
        .unwrap();
        set_scan_state(&conn, 2, "Running");
        grant_evidence_for(&conn, "source", 2);
        // The /Shelf listing must itself be published before children can be
        // tombstoned; the old test seeded only remote_listing_state.
        upsert_complete_listing(
            &conn,
            "source",
            "/Shelf",
            &[],
            2,
            "shelf-v2",
            true,
        )
        .unwrap();

        replace_verified_children(&conn, "source", "/Shelf/", &[], 2, true).unwrap();

        let states: (i64, i64) = conn
            .query_row(
                "SELECT SUM(path='/Shelf/gone.cbz' AND deleted=1),\
                        SUM(path='/Shelf/Nested/keep.cbz' AND deleted=0)\
                 FROM library_index WHERE source_id='source'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(states, (1, 1));
    }

    #[test]
    fn incomplete_failed_or_stale_proof_never_changes_existing_rows() {
        for (complete, proof_generation, current_generation, status) in [
            (false, 2, 2, "Running"),
            (true, 1, 2, "Running"),
            (true, 2, 2, "Failed"),
        ] {
            let conn = deletion_db();
            insert_child(&conn, "source", "canonical-source", "/kept.cbz");
            insert_child(&conn, "source", "canonical-source", "/gone.cbz");
            conn.execute(
                "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/','root',?1,?2)",
                params![proof_generation, complete],
            )
            .unwrap();
            set_scan_state(&conn, current_generation, status);

            replace_verified_children(
                &conn,
                "source",
                "/",
                &["/kept.cbz".to_string()],
                2,
                complete,
            )
            .unwrap();

            let deleted: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM library_index WHERE source_id='source' AND deleted=1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                deleted, 0,
                "case {complete}/{proof_generation}/{current_generation}/{status}"
            );
        }
    }

    #[test]
    fn verified_tombstones_require_succeeded_current_parent_proof_and_keep_siblings() {
        let conn = deletion_db();
        conn.execute(
            "INSERT INTO book_sources VALUES('sibling','webdav','canonical-sibling','/',NULL)",
            [],
        )
        .unwrap();
        for (source_id, fp, path) in [
            ("source", "canonical-source", "/gone.cbz"),
            ("sibling", "canonical-sibling", "/gone.cbz"),
        ] {
            insert_child(&conn, source_id, fp, path);
            conn.execute(
                "UPDATE library_index SET deleted=1 WHERE source_id=?1 AND path=?2",
                params![source_id, path],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/','root-v2',2,1)",
            [],
        )
        .unwrap();
        set_scan_state(&conn, 2, "Succeeded");
        grant_evidence_for(&conn, "source", 2);

        let tombstones = load_verified_remote_tombstones(&conn, "source").unwrap();
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].logical_path, "/gone.cbz");
        assert!(tombstones[0].dependency_paths.is_empty());
    }

    #[test]
    fn deleted_row_from_current_generation_is_not_a_verified_missing_child() {
        let conn = deletion_db();
        insert_child(&conn, "source", "canonical-source", "/gone.cbz");
        conn.execute(
            "UPDATE library_index SET deleted=1,scan_generation=2 WHERE source_id='source' AND path='/gone.cbz'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source','/','root-v2',2,1)",
            [],
        )
        .unwrap();
        set_scan_state(&conn, 2, "Succeeded");

        assert!(!verify_remote_tombstone(&conn, "source", "/gone.cbz").unwrap());
        assert!(load_verified_remote_tombstones(&conn, "source")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn verified_tombstone_dependencies_match_source_id_literally() {
        let conn = deletion_db();
        conn.execute("UPDATE book_sources SET id='source%' WHERE id='source'", [])
            .unwrap();
        conn.execute(
            "INSERT INTO book_sources VALUES('sourceX','webdav','canonical-sibling','/',NULL)",
            [],
        )
        .unwrap();
        insert_child(&conn, "source%", "canonical-source", "/gone.cbz");
        conn.execute(
            "UPDATE library_index SET deleted=1 WHERE source_id='source%' AND path='/gone.cbz'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_listing_state(source_id,logical_path,content_fingerprint,scan_generation,listing_complete) VALUES('source%','/','root-v2',2,1)",
            [],
        )
        .unwrap();
        bind_scan_epoch(&conn, "source%", 2, "/", 2).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source%','Succeeded','Snapshot',2)",
            [],
        )
        .unwrap();
        grant_evidence_for(&conn, "source%", 2);
        conn.execute(
            "INSERT INTO remote_cover_dependency VALUES('webdav|sourceX|/other','/gone.cbz','other-v1','default','partial_ready')",
            [],
        )
        .unwrap();

        let tombstones = load_verified_remote_tombstones(&conn, "source%").unwrap();

        assert_eq!(tombstones.len(), 1);
        assert!(tombstones[0].dependency_paths.is_empty());
    }

    #[test]
    fn same_generation_terminal_state_absorbs_delayed_running_checkpoint() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 2).unwrap();
        let state = |status| RemoteScanState {
            source_id: "source".into(),
            status,
            mode: super::super::model::RemoteScanMode::Snapshot,
            generation: 2,
            checkpoint: Some("/late".into()),
            last_success_at: None,
            error_code: None,
        };
        mark_scan_status(
            &conn,
            &state(super::super::model::RemoteScanStatus::Running),
        )
        .unwrap();
        mark_scan_status(&conn, &state(super::super::model::RemoteScanStatus::Failed)).unwrap();
        assert!(mark_scan_status(
            &conn,
            &state(super::super::model::RemoteScanStatus::Running)
        )
        .is_err());
        let current: String = conn
            .query_row(
                "SELECT status FROM remote_scan_state WHERE source_id='source'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(current, "Failed");
        let delayed_cover = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch: String::new(),
            queue_order: 0,
        };
        assert!(stage_cover_task(&conn, 2, "book-key", &delayed_cover).is_err());
    }

    #[test]
    fn mismatched_requested_root_cannot_bind_current_source_epoch() {
        let conn = deletion_db();
        assert!(!requested_root_matches_source(&conn, "source", "/other").unwrap());
        assert!(requested_root_matches_source(&conn, "source", "///").unwrap());
    }

    #[test]
    fn delayed_cover_completion_after_epoch_replacement_is_rejected() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 2).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        let task = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch: conn
                .query_row(
                    "SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=2",
                    [],
                    |row| row.get(0),
                )
                .unwrap(), queue_order: 0, };
        stage_cover_task(&conn, 2, "book-key", &task).unwrap();
        conn.execute("DELETE FROM remote_scan_epoch WHERE source_id='source'", [])
            .unwrap();
        assert!(finish_cover_task(
            &conn,
            "source",
            2,
            "book-key",
            "/book.cbz",
            &task.session_epoch,
            "partial_ready",
            Some(&[1, 2, 3]),
        )
        .is_err());
        let partial_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_cover_partial_cache WHERE book_key='book-key'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(partial_count, 0);
    }

    #[test]
    fn old_session_generation_cannot_stage_after_new_session_binds() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        let old_task = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch: conn
                .query_row(
                    "SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=2",
                    [],
                    |row| row.get(0),
                )
                .unwrap(), queue_order: 0, };
        bind_scan_epoch(&conn, "source", 3, "/", 22).unwrap();
        conn.execute(
            "UPDATE remote_scan_state SET generation=3 WHERE source_id='source'",
            [],
        )
        .unwrap();
        assert!(stage_cover_task(&conn, 2, "book-key", &old_task).is_err());
    }

    #[test]
    fn staged_cover_tasks_keep_wall_order() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        let session_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let later = CoverTask {
            source_id: "source".into(),
            logical_path: "/02.cbz".into(),
            fingerprint: "book-v2".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch: session_epoch.clone(),
            queue_order: 3,
        };
        let earlier = CoverTask {
            source_id: "source".into(),
            logical_path: "/01.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch,
            queue_order: 0,
        };
        stage_cover_task(&conn, 2, "book-key-later", &later).unwrap();
        stage_cover_task(&conn, 2, "book-key-earlier", &earlier).unwrap();
        let (book_key, queued) = next_staged_cover_task(&conn, "source", 2).unwrap().unwrap();
        assert_eq!(book_key, "book-key-earlier");
        assert_eq!(queued.logical_path, "/01.cbz");
        assert_eq!(queued.queue_order, 0);
    }

    #[test]
    fn staged_cover_task_retains_origin_generation_and_session_epoch() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        let session_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let task = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch: session_epoch.clone(),
            queue_order: 0,
        };
        stage_cover_task(&conn, 2, "book-key", &task).unwrap();
        let (_, queued) = next_staged_cover_task(&conn, "source", 2).unwrap().unwrap();
        assert_eq!(queued.generation, 2);
        assert_eq!(queued.session_epoch, session_epoch);
    }

    #[test]
    fn finished_cover_task_persists_opaque_cache_alias_for_later_cleanup() {
        let conn = deletion_db();
        bind_scan_epoch(&conn, "source", 2, "/", 11).unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES('source','Running','Snapshot',2)",
            [],
        )
        .unwrap();
        let session_epoch: String = conn
            .query_row(
                "SELECT session_epoch FROM remote_scan_epoch WHERE source_id='source' AND generation=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let task = CoverTask {
            source_id: "source".into(),
            logical_path: "/book.cbz".into(),
            fingerprint: "book-v1".into(),
            profile: "default".into(),
            generation: 2,
            session_epoch,
            queue_order: 0,
        };
        stage_cover_task(&conn, 2, "book-key", &task).unwrap();
        publish_staged_generation(&conn, "source", 2).unwrap();
        finish_cover_task_with_aliases(
            &conn,
            "source",
            2,
            "book-key",
            "/book.cbz",
            &task.session_epoch,
            "partial_ready",
            &["fid-opaque".into()],
            Some(&[1, 2, 3]),
        )
        .unwrap();

        let dependencies: Vec<(String, String)> = conn
            .prepare(
                "SELECT dependency_path,status FROM remote_cover_dependency WHERE book_key='book-key' ORDER BY dependency_path",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            dependencies,
            vec![
                ("/book.cbz".into(), "partial_ready".into()),
                ("fid-opaque".into(), "cache_alias".into()),
            ]
        );
    }

    #[test]
    fn full_scan_baseline_is_bound_to_source_identity_and_invalidated_on_edit() {
        let conn = deletion_db();
        assert!(!has_full_scan_baseline(&conn, "source").unwrap());

        mark_full_scan_succeeded(&conn, "source", 2).unwrap();
        assert!(has_full_scan_baseline(&conn, "source").unwrap());

        // A source fingerprint change makes the old marker ineligible even
        // before the source-edit transaction removes it.
        conn.execute(
            "UPDATE book_sources SET fingerprint='changed-fingerprint' WHERE id='source'",
            [],
        )
        .unwrap();
        assert!(!has_full_scan_baseline(&conn, "source").unwrap());

        // The normal source mutation path eagerly removes the stale marker.
        invalidate_source_proof_on(&conn, "source").unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_scan_baseline WHERE source_id='source'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[cfg(test)]
mod rg_b_recovery_tests {
    use super::*;

    fn state_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE remote_scan_state(\
                 source_id TEXT PRIMARY KEY,\
                 status TEXT NOT NULL,\
                 mode TEXT NOT NULL,\
                 generation INTEGER NOT NULL,\
                 checkpoint TEXT,\
                 last_success_at INTEGER,\
                 error_code TEXT);",
        )
        .unwrap();
        conn
    }

    fn row(conn: &Connection, source_id: &str) -> (String, Option<String>, Option<String>) {
        conn.query_row(
            "SELECT status, checkpoint, error_code FROM remote_scan_state WHERE source_id=?1",
            params![source_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    /// 大小写不敏感的 `Running` 残留必须被恢复为中断终态、清空 checkpoint、写入 error_code。
    #[test]
    fn residual_running_is_recovered_as_interrupted() {
        let conn = state_conn();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation,checkpoint) \
             VALUES('src','Running','Snapshot',4,'/deep/path')",
            [],
        )
        .unwrap();

        assert!(recover_interrupted_scan(&conn, "src").unwrap());
        let (status, checkpoint, error) = row(&conn, "src");
        assert_eq!(status, "interrupted");
        assert_eq!(checkpoint, None);
        assert_eq!(error.as_deref(), Some("interrupted"));
    }

    /// 全局变体：一次恢复多条 running 残留，返回数量；无残留时返回 0。
    #[test]
    fn global_recovery_restores_all_residual_rows() {
        let conn = state_conn();
        for (id, status) in [("a", "Running"), ("b", "running"), ("c", "Succeeded")] {
            conn.execute(
                "INSERT INTO remote_scan_state(source_id,status,mode,generation)                  VALUES(?1,?2,'Snapshot',1)",
                params![id, status],
            )
            .unwrap();
        }
        assert_eq!(recover_all_interrupted_scans(&conn).unwrap(), 2);
        assert_eq!(row(&conn, "a").0, "interrupted");
        assert_eq!(row(&conn, "b").0, "interrupted");
        assert_eq!(row(&conn, "c").0, "Succeeded");
        assert_eq!(recover_all_interrupted_scans(&conn).unwrap(), 0);
    }

    /// 幂等 + 终态行不受影响（不得篡改正常完成/失败的记录）。
    #[test]
    fn recovery_is_idempotent_and_leaves_terminal_rows_untouched() {
        let conn = state_conn();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation,checkpoint,error_code) \
             VALUES('running-src','running','Snapshot',2,'/x','-')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation,checkpoint) \
             VALUES('ok-src','Succeeded','Snapshot',9,'/y')",
            [],
        )
        .unwrap();

        assert!(recover_interrupted_scan(&conn, "running-src").unwrap());
        assert!(!recover_interrupted_scan(&conn, "running-src").unwrap());
        assert_eq!(row(&conn, "running-src").0, "interrupted");

        assert!(!recover_interrupted_scan(&conn, "ok-src").unwrap());
        let (status, checkpoint, _) = row(&conn, "ok-src");
        assert_eq!(status, "Succeeded");
        assert_eq!(checkpoint.as_deref(), Some("/y"));
    }
}

/// 第 56 轮：删除书源时的 remote_* 清理 + 启动期孤儿清理。
#[cfg(test)]
mod orphan_cleanup_tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(
               id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,
               path TEXT,root_id TEXT,deleted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE library_index(
               id TEXT PRIMARY KEY,source_id TEXT,parent_id TEXT,name TEXT,path TEXT,
               entry_type TEXT,size INTEGER,modified_at INTEGER,asset_kind TEXT,
               content_fingerprint TEXT,scan_generation INTEGER,
               listing_complete INTEGER NOT NULL DEFAULT 0,
               deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO book_sources(id,type,fingerprint,path,root_id)
             VALUES('alive','115','fp','/','/')",
            [],
        )
        .unwrap();
        // 一个已删源（book_sources 里不存在）+ 一个存活源，各自留行。
        conn.execute_batch(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation)
               VALUES('ghost','interrupted','Snapshot',2),('alive','Succeeded','Snapshot',1);
             INSERT INTO remote_scan_config(source_id,source_type,root_path,mode,generation,status,updated_at)
               VALUES('ghost','115','/','full',2,'running',1),('alive','115','/','full',1,'complete',1);
             INSERT INTO remote_cover_dependency(book_key,dependency_path,dependency_fingerprint,profile,status)
               VALUES('115|ghost|/x.cbz','/x.cbz','f','340x480@1','queued'),
                     ('115|alive|/y.cbz','/y.cbz','f','340x480@1','queued');",
        )
        .unwrap();
        conn
    }

    /// 第 60 轮实测：重启后上一进程遗留的 `running` 封面 job 必须被回收成 `pending`，
    /// 否则 claim 只认 `pending` ⇒ 它永远不再重试（界面永远显示"进行中"）。
    #[test]
    fn expired_cover_leases_are_recovered_on_startup() {
        let conn = db();
        conn.execute_batch(
            "INSERT INTO remote_cover_job(
               job_key,source_id,asset_id,content_revision,selection_revision,profile,state,
               demand_kind,priority,generation,session_epoch,attempt,lease_owner,lease_until,updated_at)
             VALUES
               ('stale','alive','a','c','default','340x480@1','running','background',10,1,'e',1,'cover:alive:9',1000,1000),
               ('live','alive','b','c','default','340x480@1','running','background',10,1,'e',1,'cover:alive:9',9999999999999,1000);",
        )
        .unwrap();
        let recovered = recover_expired_cover_leases_on(&conn, 2000).unwrap();
        assert_eq!(recovered, 1, "只回收已过期的租约");
        let stale: String = conn
            .query_row(
                "SELECT state FROM remote_cover_job WHERE job_key='stale'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let live: String = conn
            .query_row(
                "SELECT state FROM remote_cover_job WHERE job_key='live'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stale, "pending");
        assert_eq!(live, "running", "未过期的租约不得被抢");
    }

    /// 启动期孤儿清理：只删源已不存在的行，存活源一行不动。
    #[test]
    fn orphan_rows_are_purged_but_live_sources_survive() {
        let conn = db();
        let removed = purge_orphan_remote_rows_on(&conn).unwrap();
        assert_eq!(removed, 3, "ghost 在 state/config/dependency 各 1 行");
        let ghost_state: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_scan_state WHERE source_id='ghost'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let alive_state: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_scan_state WHERE source_id='alive'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let alive_dep: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_cover_dependency WHERE book_key LIKE '115|alive|%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ghost_state, 0, "已删源的扫描状态必须清掉");
        assert_eq!(alive_state, 1, "存活源不得被误删");
        assert_eq!(alive_dep, 1, "存活源的依赖行不得被误删");

        // 幂等：再跑一次不再有可删行。
        assert_eq!(purge_orphan_remote_rows_on(&conn).unwrap(), 0);
    }

    #[test]
    fn deleting_a_source_reclaims_its_orphan_cover_blobs_and_files() {
        let conn = db();
        conn.execute(
            "INSERT INTO book_sources(id,type,fingerprint,path,root_id)
             VALUES('doomed','115','fp2','/','/')",
            [],
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!(
            "rch_orphan_cover_blob_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cache/cover")).unwrap();
        crate::cache::set_custom_cache_root(root.to_str().unwrap());
        std::fs::write(root.join("cache/cover/doomed-a.cover-v2"), b"a").unwrap();
        std::fs::write(root.join("cache/cover/doomed-b.cover-v2"), b"b").unwrap();
        std::fs::write(root.join("cache/cover/alive.cover-v2"), b"c").unwrap();
        conn.execute_batch(
            "INSERT INTO remote_cover_blob(
                 blob_key,relative_path,format,byte_size,width,height,checksum,storage_version)
             VALUES('blob-doomed-a','cache/cover/doomed-a.cover-v2','rgba',1,1,1,'a',2),
                   ('blob-doomed-b','cache/cover/doomed-b.cover-v2','rgba',1,1,1,'b',2),
                   ('blob-alive','cache/cover/alive.cover-v2','rgba',1,1,1,'c',2);
             INSERT INTO remote_cover_ref(
                 owner_key,blob_key,role,source_id,asset_id,dependency_revision)
             VALUES('owner-doomed','blob-doomed-a','variant','doomed','asset-a','cr'),
                   ('owner-alive','blob-alive','variant','alive','asset-c','cr');
             INSERT INTO remote_cover_variant(
                 source_id,asset_id,content_revision,selection_revision,profile,
                 blob_key,state,revision,is_previous_revision,updated_at)
             VALUES('doomed','asset-b','cr','default','340x480@1',
                    'blob-doomed-b','ready',1,0,1);",
        )
        .unwrap();

        delete_remote_rows_for_source_on(&conn, "doomed", "115|doomed|").unwrap();

        let doomed_blobs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_cover_blob WHERE blob_key LIKE 'blob-doomed-%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(doomed_blobs, 0, "deleted source's blob rows must be reclaimed");
        let alive_blobs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_cover_blob WHERE blob_key='blob-alive'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(alive_blobs, 1, "other sources' blobs must survive");
        assert!(!root.join("cache/cover/doomed-a.cover-v2").exists());
        assert!(!root.join("cache/cover/doomed-b.cover-v2").exists());
        assert!(root.join("cache/cover/alive.cover-v2").exists());
        crate::cache::set_custom_cache_root("");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 删除某个源时，其 remote_* 行（含 `book_key` 前缀关联的两张表）必须一次清干净。
    #[test]
    fn deleting_a_source_removes_its_remote_rows() {
        let conn = db();
        conn.execute(
            "INSERT INTO book_sources(id,type,fingerprint,path,root_id)
             VALUES('doomed','115','fp2','/','/')",
            [],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation)
               VALUES('doomed','Succeeded','Snapshot',1);
             INSERT INTO remote_cover_dependency(book_key,dependency_path,dependency_fingerprint,profile,status)
               VALUES('115|doomed|/z.cbz','/z.cbz','f','340x480@1','queued');
             INSERT INTO remote_cover_partial_cache(book_key,dependency_fingerprint,bytes,updated_at)
               VALUES('115|doomed|/z.cbz','f',x'00',1);",
        )
        .unwrap();
        let removed = delete_remote_rows_for_source_on(&conn, "doomed", "115|doomed|").unwrap();
        assert_eq!(removed, 3, "state + dependency + partial_cache 各 1 行");
        for (table, sql) in [
            ("remote_scan_state", "SELECT COUNT(*) FROM remote_scan_state WHERE source_id='doomed'"),
            (
                "remote_cover_dependency",
                "SELECT COUNT(*) FROM remote_cover_dependency WHERE book_key LIKE '115|doomed|%'",
            ),
            (
                "remote_cover_partial_cache",
                "SELECT COUNT(*) FROM remote_cover_partial_cache WHERE book_key LIKE '115|doomed|%'",
            ),
        ] {
            let left: i64 = conn.query_row(sql, [], |r| r.get(0)).unwrap();
            assert_eq!(left, 0, "{table} 应被清空");
        }
    }
}

#[cfg(test)]
mod scan_fast_path_tests {
    use super::*;

    #[test]
    fn deep_sweep_due_tracks_non_root_checks() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE remote_listing_state(
                source_id TEXT NOT NULL,
                logical_path TEXT NOT NULL,
                content_fingerprint TEXT,
                scan_generation INTEGER NOT NULL,
                listing_complete INTEGER NOT NULL,
                last_checked_at INTEGER,
                PRIMARY KEY(source_id, logical_path)
            );",
        )
        .unwrap();
        let now = 10_000_000_000_i64;
        assert!(deep_sweep_due_on(&conn, "s", "/root", now).unwrap());
        conn.execute(
            "INSERT INTO remote_listing_state VALUES('s','/root/child','fp',1,1,?1)",
            [now - 1000],
        )
        .unwrap();
        assert!(!deep_sweep_due_on(&conn, "s", "/root", now).unwrap());
        conn.execute(
            "UPDATE remote_listing_state SET last_checked_at=?1 WHERE logical_path='/root/child'",
            [now - DEEP_SWEEP_INTERVAL_MS - 1],
        )
        .unwrap();
        assert!(deep_sweep_due_on(&conn, "s", "/root", now).unwrap());
    }

    #[test]
    fn unchanged_listing_fast_path_skips_rows_and_revision() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(id TEXT PRIMARY KEY,type TEXT NOT NULL,fingerprint TEXT NOT NULL,path TEXT,root_id TEXT);\
             CREATE TABLE library_index(\
               id TEXT PRIMARY KEY,source_id TEXT NOT NULL,parent_id TEXT,name TEXT,path TEXT,entry_type TEXT,\
               size INTEGER,modified_at INTEGER,asset_kind TEXT,content_fingerprint TEXT,\
               scan_generation INTEGER,listing_complete INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,updated_at INTEGER);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO book_sources VALUES('source','webdav','canonical','/',NULL)",
            [],
        )
        .unwrap();
        let entries = vec![RemoteEntry {
            name: "book.cbz".into(),
            logical_path: "/root/book.cbz".into(),
            provider_path: Some("provider-1".into()),
            is_dir: false,
            size: Some(10),
            mtime: Some(1),
            asset_kind: super::super::model::RemoteAssetKind::ArchiveFile,
        }];
        upsert_listing_on(&conn, "source", "/root", &entries, 1, "fp-1", true, false).unwrap();
        let revision = super::super::cover_store::view_revision(&conn, "source").unwrap();
        conn.execute(
            "UPDATE library_index SET updated_at=123 WHERE source_id='source' AND path='/root/book.cbz'",
            [],
        )
        .unwrap();
        upsert_listing_on(&conn, "source", "/root", &entries, 2, "fp-1", true, false).unwrap();
        assert_eq!(
            super::super::cover_store::view_revision(&conn, "source").unwrap(),
            revision,
            "unchanged listing must not bump view revision"
        );
        let updated_at: i64 = conn
            .query_row(
                "SELECT updated_at FROM library_index WHERE source_id='source' AND path='/root/book.cbz'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            updated_at, 123,
            "unchanged listing must not rewrite entries"
        );
        let (generation, streak): (i64, i64) = conn
            .query_row(
                "SELECT scan_generation,unchanged_streak FROM remote_listing_state WHERE source_id='source' AND logical_path='/root'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((generation, streak), (2, 1));
        let route_generation: i64 = conn
            .query_row(
                "SELECT generation FROM remote_asset_route WHERE source_id='source' AND logical_path='/root/book.cbz'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(route_generation, 2);
    }
}
