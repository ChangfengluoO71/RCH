//! 同步历史可观测性（P1-9）。
//!
//! 每次同步记录一条：起止时间、revision 前后、pull/push/merge/conflict 计数、
//! 错误与实体变更摘要（JSON）。用户可据此排查"为什么没同步"。

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::db;

#[derive(Debug, Clone)]
pub struct SyncHistoryRow {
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

#[allow(clippy::too_many_arguments)]
fn insert_row_on(
    conn: &Connection,
    start_time: i64,
    end_time: i64,
    revision_before: i64,
    revision_after: i64,
    pull_count: i64,
    push_count: i64,
    merge_count: i64,
    conflict_count: i64,
    error: &str,
    summary: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_history
         (start_time, end_time, revision_before, revision_after, pull_count, push_count, merge_count, conflict_count, error, summary)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            start_time,
            end_time,
            revision_before,
            revision_after,
            pull_count,
            push_count,
            merge_count,
            conflict_count,
            error,
            summary,
        ],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_on(
    conn: &Connection,
    start_time: i64,
    end_time: i64,
    revision_before: i64,
    revision_after: i64,
    pull_count: i64,
    push_count: i64,
    merge_count: i64,
    conflict_count: i64,
    error: &str,
    changed: &[(String, usize)],
) -> Result<()> {
    let mut map = serde_json::Map::new();
    for (e, n) in changed {
        map.insert(e.clone(), serde_json::json!(n));
    }
    let summary = serde_json::Value::Object(map).to_string();
    insert_row_on(
        conn,
        start_time,
        end_time,
        revision_before,
        revision_after,
        pull_count,
        push_count,
        merge_count,
        conflict_count,
        error,
        &summary,
    )
}

/// 同步前阶段（建连等）的合法取值。未知值一律归为 `unknown`。
///
/// 白名单化的理由：`stage` 会落进 `sync_history.summary` 并被长期保留，
/// 不能把调用方传进来的任意字符串原样落库。
const KNOWN_STAGES: [&str; 2] = ["connect", "probe"];

pub(crate) fn normalize_stage(stage: &str) -> &'static str {
    let trimmed = stage.trim();
    for known in KNOWN_STAGES {
        if trimmed == known {
            return known;
        }
    }
    "unknown"
}

/// 记录一次“同步开始前”阶段的失败（目前只有 Dart 侧建连失败）。
///
/// 约束：
/// * 不增列、不迁移。「阶段」借道 `summary` 的 `_stage` 键（下划线前缀与实体名区分）；
/// * 四个变更计数恒为 0；revision 前后相同（不能用 0，否则 UI 会读成“库被清零”）；
/// * `error` 由调用方传入**已经脱敏**的文本。
///
/// 与 `record_on` 共存而不是替换：`sync/mod.rs` 的成功/失败记录路径仍然走 `record_on`，
/// 因此同一轮同步不会出现两条记录（Dart 只负责建连阶段）。
pub(crate) fn record_stage_on(
    conn: &Connection,
    stage: &str,
    message: &str,
    now_ms: i64,
    revision: i64,
) -> Result<()> {
    let summary = serde_json::json!({ "_stage": normalize_stage(stage) }).to_string();
    insert_row_on(
        conn, now_ms, now_ms, revision, revision, 0, 0, 0, 0, message, &summary,
    )
}

pub fn record(
    start_time: i64,
    end_time: i64,
    revision_before: i64,
    revision_after: i64,
    pull_count: i64,
    push_count: i64,
    merge_count: i64,
    conflict_count: i64,
    error: &str,
    changed: &[(String, usize)],
) -> Result<()> {
    let conn = db::get().lock().unwrap();
    record_on(
        &conn,
        start_time,
        end_time,
        revision_before,
        revision_after,
        pull_count,
        push_count,
        merge_count,
        conflict_count,
        error,
        changed,
    )
}

/// 最近 N 条历史（倒序）。
pub fn recent(limit: i64) -> Vec<SyncHistoryRow> {
    let conn = db::get().lock().unwrap();
    recent_on(&conn, limit)
}

pub(crate) fn recent_on(conn: &Connection, limit: i64) -> Vec<SyncHistoryRow> {
    let mut stmt = conn
        .prepare(
            "SELECT id, start_time, end_time, revision_before, revision_after,
                    pull_count, push_count, merge_count, conflict_count, error, summary
             FROM sync_history ORDER BY id DESC LIMIT ?1",
        )
        .unwrap();
    stmt.query_map([limit], |r| {
        Ok(SyncHistoryRow {
            id: r.get(0)?,
            start_time: r.get(1)?,
            end_time: r.get(2)?,
            revision_before: r.get(3)?,
            revision_after: r.get(4)?,
            pull_count: r.get(5)?,
            push_count: r.get(6)?,
            merge_count: r.get(7)?,
            conflict_count: r.get(8)?,
            error: r.get(9)?,
            summary: r.get(10)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn schema_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::init_tables(&conn).unwrap();
        conn
    }

    #[test]
    fn history_records_and_lists_desc() {
        let conn = schema_conn();
        record_on(&conn, 1, 2, 0, 5, 3, 12, 1, 0, "", &[("metas".into(), 12)]).unwrap();
        record_on(&conn, 3, 4, 5, 5, 0, 0, 0, 0, "网络中断", &[]).unwrap();
        let rows = recent_on(&conn, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].error, "网络中断");
        assert_eq!(rows[0].revision_before, 5);
        assert!(rows[1].summary.contains("metas"));
        assert!(rows[1].summary.contains("12"));
    }

    /// 既有实体变更摘要的形状不得被“阶段”改动影响（回归护栏）。
    #[test]
    fn legacy_summary_shape_is_unchanged() {
        let conn = schema_conn();
        record_on(&conn, 1, 2, 0, 5, 1, 2, 3, 0, "", &[("metas".into(), 7)]).unwrap();
        let rows = recent_on(&conn, 1);
        let summary: serde_json::Value = serde_json::from_str(&rows[0].summary).unwrap();
        assert_eq!(summary["metas"], serde_json::json!(7));
        assert!(summary.get("_stage").is_none());
    }

    #[test]
    fn stage_failure_records_a_row_with_zero_counts() {
        let conn = schema_conn();
        record_stage_on(&conn, "connect", "连接同步服务失败：认证失败", 1_000, 7).unwrap();
        let rows = recent_on(&conn, 10);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.start_time, 1_000);
        assert_eq!(row.end_time, 1_000);
        assert!(row.error.contains("认证失败"));
        assert_eq!(row.pull_count, 0);
        assert_eq!(row.push_count, 0);
        assert_eq!(row.merge_count, 0);
        assert_eq!(row.conflict_count, 0);
    }

    #[test]
    fn stage_failure_keeps_revision_unchanged() {
        let conn = schema_conn();
        record_stage_on(&conn, "connect", "x", 1_000, 7).unwrap();
        let row = &recent_on(&conn, 1)[0];
        assert_eq!(row.revision_before, 7);
        assert_eq!(row.revision_after, 7);
    }

    #[test]
    fn stage_failure_summary_carries_underscore_stage() {
        let conn = schema_conn();
        record_stage_on(&conn, "connect", "x", 1_000, 0).unwrap();
        let summary: serde_json::Value =
            serde_json::from_str(&recent_on(&conn, 1)[0].summary).unwrap();
        assert_eq!(summary["_stage"], serde_json::json!("connect"));
    }

    #[test]
    fn probe_stage_is_preserved_and_unknown_is_normalized() {
        let conn = schema_conn();
        record_stage_on(&conn, "probe", "x", 1, 0).unwrap();
        record_stage_on(&conn, "weird-stage", "y", 2, 0).unwrap();
        let rows = recent_on(&conn, 10);
        let newest: serde_json::Value = serde_json::from_str(&rows[0].summary).unwrap();
        let older: serde_json::Value = serde_json::from_str(&rows[1].summary).unwrap();
        assert_eq!(newest["_stage"], serde_json::json!("unknown"));
        assert_eq!(older["_stage"], serde_json::json!("probe"));
    }

    /// 阶段行与普通行可以混排，现有倒序查询不受影响。
    #[test]
    fn stage_rows_and_legacy_rows_coexist() {
        let conn = schema_conn();
        record_on(&conn, 1, 2, 0, 5, 3, 12, 1, 0, "", &[("metas".into(), 12)]).unwrap();
        record_stage_on(&conn, "connect", "建连失败", 3, 5).unwrap();
        let rows = recent_on(&conn, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].error, "建连失败");
        assert!(rows[1].summary.contains("metas"));
    }
}
