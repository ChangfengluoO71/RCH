//! 同步引擎 FRB 桥接（ADR-024 Phase 4）。

use std::collections::HashMap;

use anyhow::Result;

use crate::api::source;
use crate::{db, sync};

/// 各实体合并变化数。
pub struct EntityCountDto {
    pub entity: String,
    pub count: i64,
}

/// 一次同步结果。
pub struct SyncOutcomeDto {
    pub initialized: bool,
    pub revision: i64,
    pub changed_entities: Vec<EntityCountDto>,
    pub pull_count: i64,
    pub push_count: i64,
    pub merge_count: i64,
    pub deleted_count: i64,
    /// Sync Plan 的 JSON 文本（debug/诊断；正常流程不解析）。
    pub plan_json: String,
}

/// 同步状态（设置页展示）。
pub struct SyncStatusDto {
    pub initialized: bool,
    pub revision: i64,
    pub last_sync_at: i64,
    pub last_error: String,
    pub library_id: String,
}

fn outcome_to_dto(outcome: &sync::SyncOutcome) -> SyncOutcomeDto {
    let mut changed: Vec<EntityCountDto> = outcome
        .changed_entities
        .iter()
        .map(|(e, n)| EntityCountDto {
            entity: e.clone(),
            count: *n as i64,
        })
        .collect();
    changed.sort_by(|a, b| a.entity.cmp(&b.entity));
    SyncOutcomeDto {
        initialized: outcome.initialized,
        revision: outcome.revision,
        changed_entities: changed,
        pull_count: outcome.counts.remote as i64,
        push_count: (outcome.counts.local + outcome.counts.merged + outcome.counts.deleted) as i64,
        merge_count: outcome.counts.merged as i64,
        deleted_count: outcome.counts.deleted as i64,
        plan_json: serde_json::to_string(&outcome.plan).unwrap_or_else(|_| "[]".into()),
    }
}

// Keep stale Flutter clients from reaching the writer. Only lift together
// with the client hold after multi-writer and legacy recovery validation.
fn check_sync_write_admission() -> Result<(), String> {
    Err("为保护阅读记录和元数据，本版本已暂停跨设备同步。".into())
}

/// 执行一次完整同步（WebDAV session + 同步目录 + 本机平台标识）。
pub fn sync_now(session: u64, dir: String, platform: String) -> Result<SyncOutcomeDto, String> {
    check_sync_write_admission()?;
    let client = source::get_session(session).map_err(|e| e.to_string())?;
    // P1-6：生产路径走锁外网络（网络阶段不持有 DB 锁）。
    let outcome =
        sync::sync_with_webdav_global(&client, &dir, &platform).map_err(|e| e.to_string())?;
    Ok(outcome_to_dto(&outcome))
}

#[cfg(test)]
#[test]
fn sync_now_rejects_before_resolving_session() {
    let error = sync_now(u64::MAX, String::new(), String::new()).err();
    assert!(error.unwrap().contains("暂停跨设备同步"));
}

/// 轻量轮询：只读远端 manifest revision（无 manifest → 0）。
/// ADR-028 §12.6：定时轮询先比较 revision，未变化则不触发全量同步
/// （避免每 60 秒全量下载状态文件 + 写历史，坚果云被打到 503 的根因之一）。
pub fn sync_remote_revision(session: u64, dir: String) -> Result<i64, String> {
    let client = source::get_session(session).map_err(|e| e.to_string())?;
    let rev = sync::webdav::read_manifest(&client, &dir)
        .map_err(|e| e.to_string())?
        .map(|m| m.revision)
        .unwrap_or(0);
    Ok(rev)
}

/// 历史预览仅列出可唯一定位的旧文件，不执行同步或绑定。
pub fn sync_preview_versions(session: u64, dir: String) -> Result<String, String> {
    let client = source::get_session(session).map_err(|_| "连接已失效")?;
    let Some(manifest) =
        sync::webdav::read_manifest(&client, &dir).map_err(|_| "无法读取同步清单")?
    else {
        return Ok("[]".into());
    };
    sync::preview::check_library(&*db::get().lock().map_err(|_| "本地库不可用")?, &manifest)
        .map_err(|_| "同步库不匹配")?;
    Ok(serde_json::Value::Array(sync::preview::choices(&manifest)).to_string())
}
fn preview_state(row: &sync::preview::RowState) -> serde_json::Value {
    use sync::preview::RowState::*;
    let (kind, time, hash) = match row {
        Missing => ("missing", 0, ""),
        Live {
            updated_at,
            data_hash,
        } => ("live", *updated_at, data_hash.as_str()),
        Tombstone {
            updated_at,
            data_hash,
        } => ("deleted", *updated_at, data_hash.as_str()),
    };
    serde_json::json!({"kind":kind,"updatedAt":time,"hash":hash})
}
/// 比对单实体。限制跨桥返回量，不传原始记录键、路径或载荷。
pub fn sync_preview_history(
    session: u64,
    dir: String,
    entity: String,
    revision: String,
) -> Result<String, String> {
    let client = source::get_session(session).map_err(|_| "连接已失效")?;
    let revision = revision.parse::<i64>().map_err(|_| "版本号无效")?;
    let manifest = sync::webdav::read_manifest(&client, &dir)
        .map_err(|_| "无法读取同步清单")?
        .ok_or("未找到同步清单")?;
    sync::preview::check_library(&*db::get().lock().map_err(|_| "本地库不可用")?, &manifest)
        .map_err(|_| "同步库不匹配")?;
    let files = sync::preview::fetch_versions(&client, &dir, &manifest, &entity, revision)
        .map_err(|_| "无法读取所选历史，请刷新后重试")?;
    let result = sync::preview::compare_versions(
        &*db::get().lock().map_err(|_| "本地库不可用")?,
        &manifest,
        &entity,
        revision,
        files,
    )
    .map_err(|_| "本地比对失败，请核对同步库")?;
    let rows: Vec<_> = result
        .differences
        .iter()
        .take(200)
        .map(|r| {
            serde_json::json!({
                "key": &sync::state::entity_hash(r.key.as_bytes())[..12],
                "local": preview_state(&r.local),
                "remote": preview_state(&r.remote),
                "base": preview_state(&r.base),
                "history": preview_state(&r.history),
            })
        })
        .collect();
    Ok(serde_json::json!({"manifestRevision":result.manifest_revision.to_string(),"total":result.differences.len(),"differences":rows}).to_string())
}

/// 读取同步状态。
pub fn sync_status() -> Result<SyncStatusDto, String> {
    let conn = db::get().lock().unwrap();
    let last_rev = sync::base::get_meta_on(&conn, sync::base::META_LAST_REVISION)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let last_sync_at = sync::base::get_meta_on(&conn, sync::base::META_LAST_SYNC_AT)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    Ok(SyncStatusDto {
        initialized: last_rev > 0,
        revision: last_rev,
        last_sync_at,
        last_error: sync::base::get_meta_on(&conn, sync::base::META_LAST_ERROR).unwrap_or_default(),
        library_id: sync::base::get_meta_on(&conn, sync::base::META_LIBRARY_ID).unwrap_or_default(),
    })
}

/// 记录最近一次同步错误（设置页展示）。
pub fn sync_set_last_error(message: String) -> Result<(), String> {
    let conn = db::get().lock().unwrap();
    sync::base::set_meta_on(&conn, sync::base::META_LAST_ERROR, &message).map_err(|e| e.to_string())
}

/// 记录一次同步前阶段（建连等）的失败。
///
/// `stage` 白名单：`connect` / `probe`，其它值统一归一为 `unknown`（不报错）。
/// 记录只在异常路径上调用，不能因为一个参数不合法就把整条记录丢掉。
///
/// `message` 必须是调用方**已经脱敏**的文本（见 Dart 侧 `sanitizeSyncError`）。
/// 这里不再做二次脱敏：Rust 侧拿不到“什么是敏感”的完整上下文（比如 UI 文案策略）。
///
/// 不增列、不迁移：阶段写进 `summary` 的 `_stage` 键。
pub fn sync_record_sync_failure(stage: String, message: String) -> Result<(), String> {
    let conn = db::get().lock().unwrap();
    let revision = sync::base::get_meta_on(&conn, sync::base::META_LAST_REVISION)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    sync::history::record_stage_on(&conn, &stage, &message, db::now_ms(), revision)
        .map_err(|e| e.to_string())
}

/// 清除同步错误标记。
pub fn sync_clear_last_error() -> Result<(), String> {
    let conn = db::get().lock().unwrap();
    sync::base::set_meta_on(&conn, sync::base::META_LAST_ERROR, "").map_err(|e| e.to_string())
}

/// 供诊断/调试：各实体本地快照规模。
pub fn sync_local_counts() -> Result<HashMap<String, i64>, String> {
    let conn = db::get().lock().unwrap();
    let snap = sync::snapshot::load_local_snapshots(&conn).map_err(|e| e.to_string())?;
    Ok(snap.into_iter().map(|(e, m)| (e, m.len() as i64)).collect())
}

/// 同步历史条目（可观测性）。
pub struct SyncHistoryDto {
    pub id: i64,
    pub start_time: i64,
    pub end_time: i64,
    pub revision_before: i64,
    pub revision_after: i64,
    pub pull_count: i64,
    pub push_count: i64,
    pub merge_count: i64,
    pub conflict_count: i64,
    pub error: String,
    pub summary: String,
}

/// 最近 N 条同步历史（倒序）。
pub fn sync_history_recent(limit: i64) -> Result<Vec<SyncHistoryDto>, String> {
    Ok(sync::history::recent(limit)
        .into_iter()
        .map(|r| SyncHistoryDto {
            id: r.id,
            start_time: r.start_time,
            end_time: r.end_time,
            revision_before: r.revision_before,
            revision_after: r.revision_after,
            pull_count: r.pull_count,
            push_count: r.push_count,
            merge_count: r.merge_count,
            conflict_count: r.conflict_count,
            error: r.error,
            summary: r.summary,
        })
        .collect())
}

/// 同步参与者列表（Phase 6 设备分组 UI 用）。
pub struct SyncDeviceDto {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub last_seen_at: i64,
    pub last_revision: i64,
}

pub fn sync_devices_list() -> Result<Vec<SyncDeviceDto>, String> {
    Ok(sync::actor::list_devices()
        .into_iter()
        .map(|r| SyncDeviceDto {
            device_id: r.device_id,
            device_name: r.device_name,
            platform: r.platform,
            last_seen_at: r.last_seen_at,
            last_revision: r.last_revision,
        })
        .collect())
}
