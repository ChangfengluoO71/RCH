//! 资料库语义层（Phase 6.0）。
//!
//! 为 UI 提供明确的"可用性/归属"DTO，Flutter 只做 DTO → 展示，
//! 不在 Dart 侧重新判断 remote_only / fingerprint 等语义（避免 UI 与 Rust 模型漂移）。
//!
//! 三状态（由 status 字段表达，UI 映射图标）：
//! - read（🟢）：本机可直接阅读（本地资源存在）
//! - needs_network（🟡）：本机有书源/凭据，但需连接或资源暂不可直接读取
//! - index_only（⚪）：只有同步索引，本机没有对应资源（不是"不可用"）

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use crate::{db, sync};

/// 书源可用性（设备树节点）。
pub struct SourceAvailabilityDto {
    pub source_id: String,
    pub fingerprint: String,
    pub name: String,
    pub r#type: String,
    /// 书源根路径（离线浏览/在线浏览的初始目录；ADR-028 §12.5 兜底不再用 '/'）。
    pub path: String,
    /// 本机配置的书源（非同步进来的远端行）。
    pub has_local_source: bool,
    /// 本地/SMB 路径在本机存在。
    pub has_local_resource: bool,
    /// 本机具备该书源所需凭据（云端）。
    pub has_credentials: bool,
    pub device_id: String,
    pub device_name: String,
    pub is_remote: bool,
    /// 当前有效索引中符合漫画阅读条件的去重资源数。
    pub comic_count: i64,
    /// 离线索引条目数（可离线浏览）。
    pub offline_index_count: i64,
    pub can_browse_offline: bool,
    pub requires_network: bool,
    /// "read" | "needs_network" | "index_only"
    pub status: String,
}

/// 设备 → 书源树节点。
pub struct SourceTreeNodeDto {
    pub device_id: String,
    pub device_name: String,
    pub sources: Vec<SourceAvailabilityDto>,
}

/// 漫画搜索结果（跨设备资料库检索）。
pub struct BookSearchDto {
    pub book_id: String,
    pub source_id: String,
    pub source_name: String,
    pub source_type: String,
    pub path: String,
    pub title: String,
    pub device_id: String,
    pub device_name: String,
    pub is_remote: bool,
    pub status: String,
    pub last_read_at: i64,
    pub tags: String,
}

/// 跨书源搜索分页结果：total 为满足条件的真实总条数（不受 limit/offset 影响）。
pub struct BookSearchPageDto {
    pub items: Vec<BookSearchDto>,
    pub total: i64,
}

/// One deduplicated, currently indexed candidate for random reading.
pub struct RandomBookCandidateDto {
    pub book_key: String,
    pub source_id: String,
    pub source_type: String,
    pub path: String,
    pub title: String,
}

/// library_index 目录条目（书源内离线浏览）。
pub struct LibEntryDto {
    pub id: String,
    pub name: String,
    pub path: String,
    pub entry_type: String,
    pub size: Option<i64>,
    pub modified_at: Option<i64>,
    pub cover_path: Option<String>,
    pub hash: Option<String>,
}

/// 某书源离线索引总数（浏览模式判定：有索引 → 离线优先）。
pub fn db_source_index_count(source_id: String) -> Result<i64, String> {
    let conn = db::get().lock().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM library_index WHERE source_id = ?1 AND deleted = 0",
        rusqlite::params![source_id],
        |r| r.get::<_, i64>(0),
    )
    .map_err(|e| e.to_string())
}

/// 某书源目录的直接子条目（离线浏览；parent_id = book_id(fingerprint, dir)）。
pub fn db_source_dir_entries(
    source_id: String,
    dir_path: String,
) -> Result<Vec<LibEntryDto>, String> {
    let conn = db::get().lock().unwrap();
    let fp: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM book_sources WHERE id = ?1",
            rusqlite::params![source_id],
            |r| r.get(0),
        )
        .ok();
    let Some(fp) = fp else {
        return Ok(Vec::new());
    };
    let parent_id = db::library_index_id(&fp, &dir_path);
    // Index-backed: children of one parent come from
    // idx_library_index_parent instead of scanning the whole source on every
    // folder open.  Files still precede directories (original behaviour);
    // the natural-order key breaks ties within each group.
    let mut stmt = conn
        .prepare(
            "SELECT id, name, path, entry_type, size, modified_at, cover_path, hash
             FROM library_index WHERE source_id = ?1 AND parent_id = ?2 AND deleted = 0
             ORDER BY entry_type = 'file', sort_key IS NULL, sort_key, name, id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![source_id, parent_id], |r| {
            Ok(LibEntryDto {
                id: r.get(0)?,
                name: r.get(1)?,
                path: r.get(2)?,
                entry_type: r.get(3)?,
                size: r.get(4)?,
                modified_at: r.get(5)?,
                cover_path: r.get(6)?,
                hash: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

fn cloud_has_credentials(
    r#type: &str,
    row: &(
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    credential_ref: Option<&str>,
    sftp_auth_method: Option<&str>,
) -> bool {
    let (username, password, refresh_token, cookie, _client_secret) = row;
    let has_vault_credentials = credential_ref
        .map(str::trim)
        .map(|reference| !reference.is_empty())
        .unwrap_or(false);
    let has_username = username
        .as_deref()
        .map(str::trim)
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let has_password = password
        .as_deref()
        .map(str::trim)
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    match r#type {
        "webdav" | "smb" => has_username && (has_password || has_vault_credentials),
        "sftp" => {
            let private_key_auth = sftp_auth_method == Some("privateKey");
            has_username
                && if private_key_auth {
                    has_vault_credentials
                } else {
                    has_password || has_vault_credentials
                }
        }
        "baidu" => {
            refresh_token
                .as_deref()
                .map(|t| !t.is_empty())
                .unwrap_or(false)
                || has_vault_credentials
        }
        "115" | "quark" | "139" => {
            cookie.as_deref().map(|c| !c.is_empty()).unwrap_or(false) || has_vault_credentials
        }
        _ => false,
    }
}

fn source_status(
    r#type: &str,
    has_local_source: bool,
    has_local_resource: bool,
    has_credentials: bool,
) -> &'static str {
    let is_local = r#type == "local";
    if is_local && has_local_resource {
        "read"
    } else if has_local_source && (has_credentials || is_local || r#type == "smb") {
        "needs_network"
    } else {
        "index_only"
    }
}

/// 设备 → 书源树（本机逻辑书源 + 远端书源按设备分组）。
pub fn db_source_tree() -> Result<Vec<SourceTreeNodeDto>, String> {
    let conn = db::get().lock().unwrap();
    let own_id = db::get_or_create_device_id_on(&conn).map_err(|e| e.to_string())?;
    let own_name = sync::actor::list_devices_on(&conn)
        .into_iter()
        .find(|d| d.device_id == own_id)
        .map(|d| d.device_name)
        .unwrap_or_else(|| "本机".to_string());

    // 离线索引计数（保留现有浏览能力语义）。
    let mut index_counts: HashMap<String, i64> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT source_id, COUNT(*) FROM library_index WHERE deleted = 0 GROUP BY source_id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for r in rows.flatten() {
                index_counts.insert(r.0, r.1);
            }
        }
    }

    // 漫画数只统计当前有效索引中的可阅读候选，不把普通目录、散图或远端
    // 尚未完整发布的列表算作漫画。路径键复用随机阅读的别名归一化规则。
    let comic_key = random_book_key_sql("li.path");
    let comic_predicate = readable_comic_candidate_predicate_sql();
    let preview_count_cte = if remote_preview_tables_available(&conn) {
        let preview_key = random_book_key_sql("p.logical_path");
        let preview_predicate = preview_readable_comic_predicate_sql("p", remote_progress_table_available(&conn));
        format!(
            ", preview_eligible AS (
                SELECT p.source_id, {preview_key} AS comic_key
                FROM remote_scan_preview p
                JOIN remote_scan_state st ON st.source_id = p.source_id
                                         AND st.generation = p.generation
                                         AND st.status = 'Running'
                JOIN remote_scan_epoch e ON e.source_id = p.source_id
                                         AND e.generation = p.generation
                JOIN book_sources s ON s.id = p.source_id
                                    AND s.deleted = 0
                                    AND s.remote_only = 0
                WHERE p.session_epoch <> ''
                  AND p.session_epoch = e.session_epoch
                  AND p.source_fingerprint = COALESCE(s.fingerprint, '')
                  AND ({preview_predicate})
            ), combined AS (
                SELECT source_id, comic_key FROM eligible
                UNION
                SELECT source_id, comic_key FROM preview_eligible
            )"
        )
    } else {
        ", combined AS (SELECT source_id, comic_key FROM eligible)".to_string()
    };
    let comic_count_sql = format!(
        "WITH eligible AS (
            SELECT li.source_id, {comic_key} AS comic_key
            FROM library_index li
            JOIN book_sources s ON s.id = li.source_id
                               AND s.deleted = 0
                               AND s.remote_only = 0
            WHERE li.deleted = 0
              AND ({comic_predicate})
        ){preview_count_cte}
        SELECT source_id, COUNT(DISTINCT comic_key)
        FROM combined
        GROUP BY source_id"
    );
    let mut comic_counts: HashMap<String, i64> = HashMap::new();
    let mut stmt = conn
        .prepare(&comic_count_sql)
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (source_id, count) = row.map_err(|error| error.to_string())?;
        comic_counts.insert(source_id, count);
    }

    let mut stmt = conn
        .prepare(
            "SELECT id, type, name, path, url, username, password, refresh_token, client_secret, cookie,
                    root_id, client_id, capability_label, fingerprint, remote_only, origin_device_id,
                    credential_ref, sftp_auth_method
             FROM book_sources WHERE deleted = 0",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<_> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,          // id
                r.get::<_, String>(1)?,          // type
                r.get::<_, String>(2)?,          // name
                r.get::<_, String>(3)?,          // path
                r.get::<_, Option<String>>(4)?,  // url
                r.get::<_, Option<String>>(5)?,  // username
                r.get::<_, Option<String>>(6)?,  // password
                r.get::<_, Option<String>>(7)?,  // refresh_token
                r.get::<_, Option<String>>(8)?,  // client_secret
                r.get::<_, Option<String>>(9)?,  // cookie
                r.get::<_, Option<String>>(10)?, // root_id
                r.get::<_, Option<String>>(11)?, // client_id
                r.get::<_, String>(12)?,         // capability_label
                r.get::<_, String>(13)?,         // fingerprint
                r.get::<_, i64>(14)?,            // remote_only
                r.get::<_, Option<String>>(15)?, // origin_device_id
                r.get::<_, Option<String>>(16)?, // credential_ref
                r.get::<_, Option<String>>(17)?, // sftp_auth_method
            ))
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();

    let mut devices: Vec<SourceTreeNodeDto> = Vec::new();
    let mut by_device: HashMap<String, usize> = HashMap::new();
    let push = |devices: &mut Vec<SourceTreeNodeDto>,
                by_device: &mut HashMap<String, usize>,
                id: String,
                name: String|
     -> usize {
        if let Some(&i) = by_device.get(&id) {
            return i;
        }
        devices.push(SourceTreeNodeDto {
            device_id: id.clone(),
            device_name: name,
            sources: Vec::new(),
        });
        let i = devices.len() - 1;
        by_device.insert(id, i);
        i
    };

    for (
        id,
        r#type,
        name,
        path,
        _url,
        username,
        password,
        refresh_token,
        client_secret,
        cookie,
        _root_id,
        _client_id,
        _capability,
        fingerprint,
        remote_only,
        origin_device_id,
        credential_ref,
        sftp_auth_method,
    ) in rows
    {
        let is_remote = remote_only != 0;
        let has_credentials = cloud_has_credentials(
            &r#type,
            &(
                username.clone(),
                password.clone(),
                refresh_token.clone(),
                cookie.clone(),
                client_secret.clone(),
            ),
            credential_ref.as_deref(),
            sftp_auth_method.as_deref(),
        );
        let has_local_resource = r#type == "local" && std::path::Path::new(&path).exists();
        let device_id = if is_remote {
            origin_device_id.clone().unwrap_or_else(|| own_id.clone())
        } else {
            own_id.clone()
        };
        let device_name = if device_id == own_id {
            own_name.clone()
        } else {
            sync::actor::list_devices_on(&conn)
                .into_iter()
                .find(|d| d.device_id == device_id)
                .map(|d| d.device_name)
                .unwrap_or_else(|| "其他设备".to_string())
        };
        let idx = push(&mut devices, &mut by_device, device_id, device_name);
        let count = index_counts.get(&id).copied().unwrap_or(0);
        let comic_count = comic_counts.get(&id).copied().unwrap_or(0);
        let device_id_out = devices[idx].device_id.clone();
        let device_name_out = devices[idx].device_name.clone();
        let status =
            source_status(&r#type, !is_remote, has_local_resource, has_credentials).to_string();
        let requires_network = r#type != "local" && (has_credentials || r#type == "smb");
        devices[idx].sources.push(SourceAvailabilityDto {
            source_id: id,
            fingerprint,
            name,
            r#type,
            path,
            has_local_source: !is_remote,
            has_local_resource,
            has_credentials,
            device_id: device_id_out,
            device_name: device_name_out,
            is_remote,
            comic_count,
            offline_index_count: count,
            can_browse_offline: count > 0,
            requires_network,
            status,
        });
    }

    // 本机设备排最前
    if let Some(i) = by_device.remove(&own_id) {
        let node = devices.remove(i);
        devices.insert(0, node);
    }
    Ok(devices)
}

fn normalized_library_path_sql(path_expr: &str) -> String {
    format!(
        "CASE
            WHEN lower({path_expr}) LIKE '%.cbz' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.zip' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.cbr' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.rar' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.cb7' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.7z' THEN substr({path_expr}, 1, length({path_expr}) - 3)
            WHEN lower({path_expr}) LIKE '%.cbt' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.tar' THEN substr({path_expr}, 1, length({path_expr}) - 4)
            WHEN lower({path_expr}) LIKE '%.azw3' THEN substr({path_expr}, 1, length({path_expr}) - 5) || '.mobi'
            WHEN lower({path_expr}) LIKE '%.azw' THEN substr({path_expr}, 1, length({path_expr}) - 4) || '.mobi'
            ELSE {path_expr}
         END"
    )
}

fn random_book_key_sql(path_expr: &str) -> String {
    let slash_normalized = format!("rtrim(trim(replace({path_expr}, char(92), '/')), '/')");
    let drive_normalized = format!(
        "CASE WHEN substr({slash_normalized}, 2, 1) = ':' \
         THEN lower(substr({slash_normalized}, 1, 1)) || substr({slash_normalized}, 2) \
         ELSE {slash_normalized} END"
    );
    format!(
        "CASE
            WHEN lower({drive_normalized}) LIKE '%.cbz' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.zip' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.cbr' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.rar' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.cb7' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.7z' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 3)
            WHEN lower({drive_normalized}) LIKE '%.cbt' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.tar' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4)
            WHEN lower({drive_normalized}) LIKE '%.azw3' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 5) || '.mobi'
            WHEN lower({drive_normalized}) LIKE '%.azw' THEN substr({drive_normalized}, 1, length({drive_normalized}) - 4) || '.mobi'
            ELSE {drive_normalized}
         END"
    )
}

fn local_archive_path_predicate_sql() -> String {
    ["li.path", "li.name"]
        .into_iter()
        .flat_map(|expr| {
            [
                ".cbz", ".zip", ".epub", ".cb7", ".7z", ".cbt", ".tar", ".pdf", ".cbr", ".rar",
                ".mobi", ".azw", ".azw3",
            ]
            .into_iter()
            .map(move |ext| format!("lower({expr}) LIKE '%{ext}'"))
        })
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Shared comic eligibility rule for source counts and random reading.
/// Local sources use recognized archive extensions as a legacy fallback;
/// remote sources require complete listing proof for every counted resource.
fn readable_comic_candidate_predicate_sql() -> String {
    let local_archive = local_archive_path_predicate_sql();
    // 远端扫描只把列出的文件写入 library_index，父目录行不一定落库，因此不能
    // 依赖 parent_id 反查父目录；从文件 path 去掉 name 后推导父路径，再核对
    // remote_listing_state 是否完整。
    let parent_path = "CASE \
        WHEN rtrim(substr(li.path, 1, length(li.path) - length(li.name)), '/') = '' \
        THEN '/' \
        ELSE rtrim(substr(li.path, 1, length(li.path) - length(li.name)), '/') \
        END";
    format!(
        "(s.type = 'local' AND (
            (li.entry_type = 'file' AND (li.asset_kind = 'ArchiveFile' OR ({local_archive})))
            OR (li.entry_type = 'dir' AND li.asset_kind = 'ImageFolder')
         )) OR (s.type != 'local' AND (
            (li.entry_type = 'file' AND li.asset_kind = 'ArchiveFile' AND EXISTS (
                SELECT 1
                FROM remote_listing_state listing
                WHERE listing.source_id = li.source_id
                  AND listing.logical_path = ({parent_path})
                  AND listing.scan_generation = li.scan_generation
                  AND listing.listing_complete = 1
            ))
            OR (li.entry_type = 'dir' AND li.asset_kind = 'ImageFolder'
                AND li.listing_complete = 1 AND EXISTS (
                    SELECT 1 FROM remote_listing_state listing
                    WHERE listing.source_id = li.source_id
                      AND listing.logical_path = li.path
                      AND listing.scan_generation = li.scan_generation
                      AND listing.listing_complete = 1
                ))
         ))"
    )
}

/// During an initial/ongoing scan the discovery rows live in
/// `remote_scan_preview` until the generation is published. They are only
/// readable when the owning directory page is still staged for the same
/// running generation and session epoch; a cancelled/interrupted generation
/// can therefore never leak into random reading or source counts.
fn preview_readable_comic_predicate_sql(alias: &str, has_progress: bool) -> String {
    let parent_path = format!(
        "CASE \
            WHEN rtrim(substr({alias}.logical_path, 1, length({alias}.logical_path) - length({alias}.name)), '/') = '' \
            THEN '/' \
            ELSE rtrim(substr({alias}.logical_path, 1, length({alias}.logical_path) - length({alias}.name)), '/') \
            END"
    );
    // P2: an in-progress directory lives only in remote_scan_dir_progress
    // until its final page commits a complete legacy stage row. Preview rows
    // of committed pages are readable when EITHER the complete legacy stage
    // row OR the durable progress row proves the owning directory is current.
    let progress_clause = if has_progress {
        format!(
            " OR EXISTS (
                SELECT 1 FROM remote_scan_dir_progress progress
                WHERE progress.source_id = {alias}.source_id
                  AND progress.generation = {alias}.generation
                  AND progress.session_epoch = {alias}.session_epoch
                  AND progress.logical_path = CASE
                      WHEN {alias}.entry_type = 'dir' THEN {alias}.logical_path
                      ELSE ({parent_path})
                  END
            )"
        )
    } else {
        String::new()
    };
    format!(
        "((({alias}.entry_type = 'file' AND {alias}.asset_kind = 'ArchiveFile') \
           OR ({alias}.entry_type = 'dir' AND {alias}.asset_kind = 'ImageFolder')) \
          AND (EXISTS (
              SELECT 1 FROM remote_scan_listing_stage stage
              WHERE stage.source_id = {alias}.source_id
                AND stage.generation = {alias}.generation
                AND stage.session_epoch = {alias}.session_epoch
                AND stage.logical_path = CASE
                    WHEN {alias}.entry_type = 'dir' THEN {alias}.logical_path
                    ELSE ({parent_path})
                END
          ){progress_clause}))"
    )
}

fn remote_progress_table_available(conn: &rusqlite::Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='remote_scan_dir_progress')",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|value| value != 0)
    .unwrap_or(false)
}

fn remote_preview_tables_available(conn: &rusqlite::Connection) -> bool {
    let required = [
        "remote_scan_preview",
        "remote_scan_state",
        "remote_scan_epoch",
        "remote_scan_listing_stage",
    ];
    required.iter().all(|name| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
            != 0
    })
}

/// Resolve an indexed logical path to the current provider-facing identifier.
///
/// Opaque providers (Baidu, 115 and Quark) expose stable catalog paths to the
/// UI, but their open APIs require the file identifier stored in the remote
/// route table. A path that is not a live catalog entry is left untouched so
/// source-browser callers can continue passing provider identifiers directly.
pub fn db_resolve_remote_provider_path(
    source_id: String,
    logical_path: String,
) -> Result<Option<String>, String> {
    let conn = db::get().lock().map_err(|error| error.to_string())?;
    let source: Option<(String, String)> = conn
        .query_row(
            "SELECT type,fingerprint FROM book_sources
             WHERE id=?1 AND deleted=0 AND remote_only=0",
            params![source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((source_type, fingerprint)) = source else {
        return Ok(None);
    };
    if !matches!(source_type.as_str(), "baidu" | "115" | "quark" | "139") {
        return Ok(None);
    }

    let preview_path: Option<String> = conn
        .query_row(
            "SELECT preview.provider_file_id
             FROM remote_scan_preview preview
             JOIN remote_scan_state state
               ON state.source_id=preview.source_id
              AND state.generation=preview.generation
              AND state.status='Running'
             WHERE preview.source_id=?1 AND preview.logical_path=?2
               AND preview.session_epoch<>''
               AND preview.source_fingerprint=?3
               AND preview.provider_file_id IS NOT NULL
               AND preview.provider_file_id<>''
             ORDER BY preview.generation DESC
             LIMIT 1",
            params![source_id, logical_path, fingerprint],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if preview_path.is_some() {
        return Ok(preview_path);
    }

    let provider_path: Option<String> = conn
        .query_row(
            "SELECT route.provider_file_id
             FROM remote_asset_route route
             JOIN library_index item
               ON item.source_id=route.source_id AND item.id=route.asset_id
              AND item.path=route.logical_path AND item.deleted=0
             WHERE route.source_id=?1 AND route.logical_path=?2
               AND route.source_fingerprint=?3
               AND route.provider_file_id IS NOT NULL AND route.provider_file_id<>''
             ORDER BY route.generation DESC,route.route_revision DESC
             LIMIT 1",
            params![source_id, logical_path, fingerprint],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if provider_path.is_some() {
        return Ok(provider_path);
    }

    let is_indexed_book: bool = conn
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM library_index
                 WHERE source_id=?1 AND path=?2 AND deleted=0
                   AND entry_type='file' AND asset_kind='ArchiveFile'
             )",
            params![source_id, logical_path],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if is_indexed_book {
        return Err("远程书籍索引缺少有效的文件映射，请刷新书源后重试".to_string());
    }

    Ok(None)
}

/// Return a random batch from complete catalog data only. Remote candidates
/// require a published listing proof; this API never starts a source session
/// or scans the network.
pub fn db_random_library_candidates(
    excluded_book_keys: Vec<String>,
    unavailable_candidate_keys: Vec<String>,
    limit: i64,
) -> Result<Vec<RandomBookCandidateDto>, String> {
    let conn = db::get().lock().map_err(|error| error.to_string())?;
    query_random_library_candidates(
        &conn,
        excluded_book_keys,
        unavailable_candidate_keys,
        limit,
    )
}

fn query_random_library_candidates(
    conn: &rusqlite::Connection,
    excluded_book_keys: Vec<String>,
    unavailable_candidate_keys: Vec<String>,
    limit: i64,
) -> Result<Vec<RandomBookCandidateDto>, String> {
    let book_key = format!(
        "(s.type || '|' || s.id || '|' || {})",
        random_book_key_sql("li.path")
    );
    let comic_predicate = readable_comic_candidate_predicate_sql();
    let preview_cte = if remote_preview_tables_available(&conn) {
        let preview_book_key = format!(
            "(s.type || '|' || s.id || '|' || {})",
            random_book_key_sql("p.logical_path")
        );
        let preview_predicate = preview_readable_comic_predicate_sql("p", remote_progress_table_available(&conn));
        format!(
            ", preview_eligible AS (
                SELECT {preview_book_key} AS book_key, s.id AS source_id, s.type AS source_type,
                       p.logical_path AS path, COALESCE(NULLIF(m.title, ''), p.name) AS title
                FROM remote_scan_preview p
                JOIN remote_scan_state st ON st.source_id = p.source_id
                                         AND st.generation = p.generation
                                         AND st.status = 'Running'
                JOIN remote_scan_epoch e ON e.source_id = p.source_id
                                         AND e.generation = p.generation
                JOIN book_sources s ON s.id = p.source_id AND s.deleted = 0 AND s.remote_only = 0
                LEFT JOIN book_metas m ON m.key = {preview_book_key} AND m.deleted = 0
                WHERE p.session_epoch <> ''
                  AND p.session_epoch = e.session_epoch
                  AND p.source_fingerprint = COALESCE(s.fingerprint, '')
                  AND ({preview_predicate})
            ), combined AS (
                SELECT book_key, source_id, source_type, path, title FROM eligible
                UNION
                SELECT book_key, source_id, source_type, path, title FROM preview_eligible
            )"
        )
    } else {
        ", combined AS (SELECT book_key, source_id, source_type, path, title FROM eligible)"
            .to_string()
    };
    let sql = format!(
        "WITH eligible AS (
            SELECT {book_key} AS book_key, s.id AS source_id, s.type AS source_type,
                   li.path AS path, COALESCE(NULLIF(m.title, ''), li.name) AS title
            FROM library_index li
            JOIN book_sources s ON s.id = li.source_id AND s.deleted = 0 AND s.remote_only = 0
            LEFT JOIN book_metas m ON m.key = {book_key} AND m.deleted = 0
            WHERE li.deleted = 0
              AND ({comic_predicate})
        ){preview_cte}, unique_candidates AS (
            SELECT book_key, MIN(source_id) AS source_id, MIN(source_type) AS source_type,
                   MIN(path) AS path, MIN(title) AS title
            FROM combined
            WHERE book_key NOT IN (SELECT value FROM json_each(?1))
              AND book_key NOT IN (SELECT value FROM json_each(?2))
            GROUP BY book_key
        )
        SELECT book_key, source_id, source_type, path, title
        FROM unique_candidates
        ORDER BY RANDOM()
        LIMIT ?3"
    );
    let excluded_json = serde_json::to_string(&excluded_book_keys).map_err(|e| e.to_string())?;
    let unavailable_json =
        serde_json::to_string(&unavailable_candidate_keys).map_err(|e| e.to_string())?;
    let limit = limit.clamp(1, 32);
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            rusqlite::params![excluded_json, unavailable_json, limit],
            |row| {
                Ok(RandomBookCandidateDto {
                    book_key: row.get(0)?,
                    source_id: row.get(1)?,
                    source_type: row.get(2)?,
                    path: row.get(3)?,
                    title: row.get(4)?,
                })
            },
        )
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}

struct BookQueryParts {
    select_sql: String,
    count_sql: String,
    params: Vec<Box<dyn rusqlite::ToSql>>,
}

fn build_book_query_parts(
    source_id: Option<&str>,
    own_id: &str,
    query: &str,
    tags: &[String],
    include_remote: bool,
    include_preview: bool,
    include_progress: bool,
) -> BookQueryParts {
    let normalized_path = normalized_library_path_sql("li.path");
    let book_key_expr = format!("(s.type || '|' || s.id || '|' || {normalized_path})");
    let catalog_cte = if include_preview {
        let preview_predicate = preview_readable_comic_predicate_sql("p", include_progress);
        format!(
            "WITH catalog AS (
                SELECT id, source_id, parent_id, name, path, entry_type, asset_kind, size, modified_at, deleted
                FROM library_index
                UNION ALL
                SELECT p.asset_id AS id, p.source_id, p.parent_asset_id AS parent_id,
                       p.name, p.logical_path AS path, p.entry_type, p.asset_kind,
                       p.size, p.modified_at, 0 AS deleted
                FROM remote_scan_preview p
                JOIN remote_scan_state st ON st.source_id = p.source_id
                                         AND st.generation = p.generation
                                         AND st.status = 'Running'
                JOIN remote_scan_epoch e ON e.source_id = p.source_id
                                         AND e.generation = p.generation
                JOIN book_sources ps ON ps.id = p.source_id
                                     AND ps.deleted = 0
                                     AND ps.remote_only = 0
                WHERE p.session_epoch <> ''
                  AND p.session_epoch = e.session_epoch
                  AND p.source_fingerprint = COALESCE(ps.fingerprint, '')
                  AND ({preview_predicate})
                  AND NOT EXISTS (
                      SELECT 1 FROM library_index li2
                      WHERE li2.source_id = p.source_id
                        AND li2.path = p.logical_path
                        AND li2.deleted = 0
                  )
            )
            "
        )
    } else {
        String::new()
    };
    let table = if include_preview { "catalog" } else { "library_index" };
    let from_where = format!(
        " FROM {table} li
         JOIN book_sources s ON s.id = li.source_id AND s.deleted = 0
         LEFT JOIN book_metas m ON m.key = {book_key_expr} AND m.deleted = 0
         LEFT JOIN read_records r ON r.key = {book_key_expr} AND r.deleted = 0
         WHERE li.deleted = 0"
    );
    let mut filter = String::new();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(sid) = source_id {
        filter.push_str(" AND s.id = ?1");
        params.push(Box::new(sid.to_string()));
    }
    if !query.trim().is_empty() {
        let q = format!("%{}%", query.trim());
        let q_idx = params.len() + 1;
        params.push(Box::new(q));
        let own_idx = params.len() + 1;
        params.push(Box::new(own_id.to_string()));
        filter.push_str(&format!(
            " AND (li.name LIKE ?{q_idx} OR li.path LIKE ?{q_idx} OR m.title LIKE ?{q_idx} OR m.chinese_title LIKE ?{q_idx} OR m.series LIKE ?{q_idx} OR m.author LIKE ?{q_idx} OR s.name LIKE ?{q_idx} OR EXISTS (SELECT 1 FROM sync_devices sd WHERE sd.device_id = COALESCE(s.origin_device_id, ?{own_idx}) AND sd.device_name LIKE ?{q_idx}))"
        ));
    }
    if include_remote {
        // 无过滤
    } else {
        filter.push_str(" AND s.remote_only = 0");
    }
    if !tags.is_empty() {
        filter.push_str(&format!(
            " AND EXISTS (
            SELECT 1 FROM book_tags bt JOIN tags t ON t.id = bt.tag_id AND t.deleted = 0
            WHERE bt.deleted = 0
              AND bt.book_key = {book_key_expr}
              AND t.name IN (",
        ));
        for tag in tags {
            filter.push_str(&format!("?{}", params.len() + 1));
            params.push(Box::new(tag.clone()));
            filter.push(',');
        }
        filter.pop();
        filter.push_str("))");
    }
    // opaque 远端书源的规范索引同时包含 zip 容器目录（ContainerDir）与内部
    // ArchiveFile、PlainDir/Other；跨书源搜索只返回可阅读的漫画单元，避免同一
    // 压缩包因容器目录+文件两行而重复。非 opaque 源（本地 legacy、WebDAV 等）
    // 保持原行为，旧版 asset_kind 为空的合法索引仍可搜索。
    filter.push_str(
        " AND (s.type NOT IN ('115','quark','baidu','139') OR li.asset_kind IN ('ArchiveFile','ImageFolder'))",
    );
    let select_prefix = format!(
        "{catalog_cte}SELECT li.id, s.id, s.name, s.type, li.path,
                COALESCE(NULLIF(m.title, ''), li.name),
                s.remote_only, s.origin_device_id,
                COALESCE(r.last_read_at, 0),
                s.username, s.password, s.refresh_token, s.cookie, s.client_secret,
                (SELECT GROUP_CONCAT(t.name, ',') FROM book_tags bt
                 JOIN tags t ON t.id = bt.tag_id AND t.deleted = 0
                 WHERE bt.deleted = 0
                   AND bt.book_key = {book_key_expr}),
                s.credential_ref, s.sftp_auth_method"
    );
    let limit_idx = params.len() + 1;
    let offset_idx = params.len() + 2;
    let select_sql = format!(
        "{select_prefix}{from_where}{filter} ORDER BY COALESCE(NULLIF(m.title, ''), li.name) COLLATE NOCASE LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
    );
    let count_sql = format!("{catalog_cte}SELECT COUNT(*){from_where}{filter}");
    BookQueryParts { select_sql, count_sql, params }
}

#[cfg(test)]
fn build_book_query(
    source_id: Option<&str>,
    own_id: &str,
    query: &str,
    tags: &[String],
    include_remote: bool,
    include_preview: bool,
    include_progress: bool,
) -> String {
    build_book_query_parts(
        source_id,
        own_id,
        query,
        tags,
        include_remote,
        include_preview,
        include_progress,
    )
    .select_sql
}
fn run_book_query(
    conn: &rusqlite::Connection,
    sql: &str,
    params: &[Box<dyn rusqlite::ToSql>],
) -> Result<Vec<BookSearchDto>, String> {
    let own_id = db::get_or_create_device_id_on(&conn).map_err(|e| e.to_string())?;
    let own_name = sync::actor::list_devices_on(&conn)
        .into_iter()
        .find(|d| d.device_id == own_id)
        .map(|d| d.device_name)
        .unwrap_or_else(|| "本机".to_string());

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let param_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = stmt
        .query_map(param_refs.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, Option<String>>(14)?,
                r.get::<_, Option<String>>(15)?,
                r.get::<_, Option<String>>(16)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for r in rows.flatten() {
        let (
            book_id,
            source_id,
            source_name,
            source_type,
            path,
            title,
            remote_only,
            origin,
            last_read_at,
            username,
            password,
            refresh_token,
            cookie,
            client_secret,
            tags_str,
            credential_ref,
            sftp_auth_method,
        ) = r;
        let is_remote = remote_only != 0;
        let has_credentials = cloud_has_credentials(
            &source_type,
            &(username, password, refresh_token, cookie, client_secret),
            credential_ref.as_deref(),
            sftp_auth_method.as_deref(),
        );
        let has_local_resource = source_type == "local" && std::path::Path::new(&path).exists();
        let status = source_status(
            &source_type,
            !is_remote,
            has_local_resource,
            has_credentials,
        )
        .to_string();
        let device_id = if is_remote {
            origin.unwrap_or_else(|| own_id.clone())
        } else {
            own_id.clone()
        };
        let device_name = if device_id == own_id {
            own_name.clone()
        } else {
            sync::actor::list_devices_on(&conn)
                .into_iter()
                .find(|d| d.device_id == device_id)
                .map(|d| d.device_name)
                .unwrap_or_else(|| "其他设备".to_string())
        };
        out.push(BookSearchDto {
            book_id,
            source_id,
            source_name,
            source_type,
            path,
            title,
            device_id,
            device_name,
            is_remote,
            status,
            last_read_at,
            tags: tags_str.unwrap_or_default(),
        });
    }
    Ok(out)
}

/// 跨设备资料库搜索（分页；直接走 SQL，不整载 library_index）。
pub fn db_search_books(
    query: String,
    tags: Vec<String>,
    include_remote: bool,
    limit: i64,
    offset: i64,
) -> Result<Vec<BookSearchDto>, String> {
    Ok(db_search_books_page(query, tags, include_remote, limit, offset)?.items)
}

/// 跨设备资料库搜索分页 + 真实总数（total 与 items 使用完全相同的过滤条件）。
pub fn db_search_books_page(
    query: String,
    tags: Vec<String>,
    include_remote: bool,
    limit: i64,
    offset: i64,
) -> Result<BookSearchPageDto, String> {
    let conn = db::get().lock().unwrap();
    let own_id = db::get_or_create_device_id_on(&conn).map_err(|e| e.to_string())?;
    run_book_search_page_on(
        &conn,
        None,
        &own_id,
        &query,
        &tags,
        include_remote,
        limit,
        offset,
    )
}

fn run_book_search_page_on(
    conn: &rusqlite::Connection,
    source_id: Option<&str>,
    own_id: &str,
    query: &str,
    tags: &[String],
    include_remote: bool,
    limit: i64,
    offset: i64,
) -> Result<BookSearchPageDto, String> {
    let parts = build_book_query_parts(
        source_id,
        own_id,
        query,
        tags,
        include_remote,
        remote_preview_tables_available(conn),
        remote_progress_table_available(conn),
    );
    let count_refs: Vec<&dyn rusqlite::ToSql> = parts.params.iter().map(|p| p.as_ref()).collect();
    let total: i64 = conn
        .query_row(&parts.count_sql, count_refs.as_slice(), |row| row.get(0))
        .map_err(|e| e.to_string())?;
    let mut params = parts.params;
    params.push(Box::new(limit));
    params.push(Box::new(offset));
    let items = run_book_query(conn, &parts.select_sql, &params)?;
    Ok(BookSearchPageDto { items, total })
}

/// 某书源下的漫画（分页；三级树书源节点展开时懒加载）。
pub fn db_source_books(
    source_id: String,
    query: String,
    tags: Vec<String>,
    limit: i64,
    offset: i64,
) -> Result<Vec<BookSearchDto>, String> {
    let conn = db::get().lock().unwrap();
    let own_id = db::get_or_create_device_id_on(&conn).map_err(|e| e.to_string())?;
    let parts = build_book_query_parts(
        Some(&source_id),
        &own_id,
        &query,
        &tags,
        true,
        remote_preview_tables_available(&conn),
        remote_progress_table_available(&conn),
    );
    let mut params = parts.params;
    params.push(Box::new(limit));
    params.push(Box::new(offset));
    run_book_query(&conn, &parts.select_sql, &params)
}

#[cfg(test)]
mod tests {
    use super::{
        build_book_query, build_book_query_parts, cloud_has_credentials,
        query_random_library_candidates, source_status,
    };

    #[test]
    fn vault_backed_sftp_private_key_is_available_to_local_search() {
        let credentials = (Some("reader".to_string()), None, None, None, None);
        let has_credentials = cloud_has_credentials(
            "sftp",
            &credentials,
            Some("source:sftp-library"),
            Some("privateKey"),
        );

        assert!(has_credentials);
        assert_eq!(
            source_status("sftp", true, false, has_credentials),
            "needs_network"
        );
    }

    #[test]
    fn vault_backed_cloud_cookie_keeps_search_results_openable() {
        let credentials = (None, None, None, None, None);
        let has_credentials =
            cloud_has_credentials("115", &credentials, Some("source:115-library"), None);

        assert!(has_credentials);
        assert_eq!(
            source_status("115", true, false, has_credentials),
            "needs_network"
        );
    }

    #[test]
    fn random_candidates_include_running_preview_but_not_interrupted_preview() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(id TEXT, type TEXT, deleted INTEGER, remote_only INTEGER, fingerprint TEXT);
             CREATE TABLE book_metas(key TEXT, title TEXT, deleted INTEGER);
             CREATE TABLE library_index(id TEXT, source_id TEXT, parent_id TEXT, name TEXT, path TEXT, entry_type TEXT, asset_kind TEXT, scan_generation INTEGER, listing_complete INTEGER, deleted INTEGER);
             CREATE TABLE remote_scan_state(source_id TEXT, status TEXT, generation INTEGER);
             CREATE TABLE remote_scan_epoch(source_id TEXT, generation INTEGER, session_epoch TEXT);
             CREATE TABLE remote_scan_listing_stage(source_id TEXT, generation INTEGER, logical_path TEXT, session_epoch TEXT);
             CREATE TABLE remote_scan_preview(source_id TEXT, generation INTEGER, session_epoch TEXT, source_fingerprint TEXT, logical_path TEXT, name TEXT, entry_type TEXT, asset_kind TEXT);
             CREATE TABLE remote_listing_state(source_id TEXT, logical_path TEXT, scan_generation INTEGER, listing_complete INTEGER);
             INSERT INTO book_sources VALUES('s','115',0,0,'fp');
             INSERT INTO remote_scan_state VALUES('s','Running',1);
             INSERT INTO remote_scan_epoch VALUES('s',1,'epoch-1');
             INSERT INTO remote_scan_listing_stage VALUES('s',1,'/root/books','epoch-1');
             INSERT INTO remote_scan_preview VALUES('s',1,'epoch-1','fp','/root/books/book.zip','book.zip','file','ArchiveFile');",
        )
        .unwrap();
        let rows = query_random_library_candidates(&conn, vec![], vec![], 32).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "book.zip");
        assert_eq!(rows[0].path, "/root/books/book.zip");

        conn.execute("UPDATE remote_scan_state SET status='interrupted'", [])
            .unwrap();
        assert!(query_random_library_candidates(&conn, vec![], vec![], 32)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn running_progress_preview_is_readable_without_complete_stage_row() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(id TEXT, type TEXT, deleted INTEGER, remote_only INTEGER, fingerprint TEXT);
             CREATE TABLE book_metas(key TEXT, title TEXT, deleted INTEGER);
             CREATE TABLE library_index(id TEXT, source_id TEXT, parent_id TEXT, name TEXT, path TEXT, entry_type TEXT, asset_kind TEXT, scan_generation INTEGER, listing_complete INTEGER, deleted INTEGER);
             CREATE TABLE remote_scan_state(source_id TEXT, status TEXT, generation INTEGER);
             CREATE TABLE remote_scan_epoch(source_id TEXT, generation INTEGER, session_epoch TEXT);
             CREATE TABLE remote_scan_listing_stage(source_id TEXT, generation INTEGER, logical_path TEXT, session_epoch TEXT);
             CREATE TABLE remote_scan_dir_progress(source_id TEXT, generation INTEGER, logical_path TEXT, session_epoch TEXT);
             CREATE TABLE remote_scan_preview(source_id TEXT, generation INTEGER, session_epoch TEXT, source_fingerprint TEXT, logical_path TEXT, name TEXT, entry_type TEXT, asset_kind TEXT);
             CREATE TABLE remote_listing_state(source_id TEXT, logical_path TEXT, scan_generation INTEGER, listing_complete INTEGER);
             INSERT INTO book_sources VALUES('s','115',0,0,'fp');
             INSERT INTO remote_scan_state VALUES('s','Running',1);
             INSERT INTO remote_scan_epoch VALUES('s',1,'epoch-1');
             INSERT INTO remote_scan_dir_progress VALUES('s',1,'/root/books','epoch-1');
             INSERT INTO remote_scan_preview VALUES('s',1,'epoch-1','fp','/root/books/book.zip','book.zip','file','ArchiveFile');",
        )
        .unwrap();
        let rows = query_random_library_candidates(&conn, vec![], vec![], 32).unwrap();
        assert_eq!(rows.len(), 1, "in-progress page previews are readable via durable progress proof");
        assert_eq!(rows[0].title, "book.zip");
        conn.execute("DELETE FROM remote_scan_dir_progress", []).unwrap();
        assert!(query_random_library_candidates(&conn, vec![], vec![], 32).unwrap().is_empty());
    }

    fn catalog_search_fixture() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources(id TEXT, type TEXT, name TEXT, remote_only INTEGER, origin_device_id TEXT, username TEXT, password TEXT, refresh_token TEXT, cookie TEXT, client_secret TEXT, credential_ref TEXT, sftp_auth_method TEXT, deleted INTEGER, fingerprint TEXT);
             CREATE TABLE library_index(id TEXT, source_id TEXT, parent_id TEXT, name TEXT, path TEXT, entry_type TEXT, asset_kind TEXT, size INTEGER, modified_at INTEGER, deleted INTEGER);
             CREATE TABLE book_metas(key TEXT, title TEXT, chinese_title TEXT, series TEXT, author TEXT, deleted INTEGER);
             CREATE TABLE read_records(key TEXT, title TEXT, last_read_at INTEGER, deleted INTEGER);
             CREATE TABLE book_tags(tag_id INTEGER, book_key TEXT, deleted INTEGER);
             CREATE TABLE tags(id INTEGER, name TEXT, deleted INTEGER);
             CREATE TABLE sync_devices(device_id TEXT, device_name TEXT);
             CREATE TABLE remote_scan_state(source_id TEXT, status TEXT, generation INTEGER);
             CREATE TABLE remote_scan_epoch(source_id TEXT, generation INTEGER, session_epoch TEXT);
             CREATE TABLE remote_scan_listing_stage(source_id TEXT, generation INTEGER, logical_path TEXT, session_epoch TEXT);
             CREATE TABLE remote_scan_dir_progress(source_id TEXT, generation INTEGER, session_epoch TEXT, logical_path TEXT);
             CREATE TABLE remote_scan_preview(asset_id TEXT, source_id TEXT, parent_asset_id TEXT, name TEXT, logical_path TEXT, entry_type TEXT, asset_kind TEXT, size INTEGER, modified_at INTEGER, generation INTEGER, session_epoch TEXT, source_fingerprint TEXT);
             INSERT INTO book_sources VALUES('s','quark','漫画',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,0,'fp');
             INSERT INTO sync_devices VALUES('own','本机');
             INSERT INTO library_index VALUES('1','s',NULL,'001 妖刀浩劫.pdf','/root/folder/001 妖刀浩劫.pdf','file','ArchiveFile',1,0,0);
             INSERT INTO library_index VALUES('2','s',NULL,'beta.pdf','/root/folder/beta.pdf','file','ArchiveFile',1,0,0);
             INSERT INTO library_index VALUES('3','s',NULL,'Alpha.pdf','/root/folder/Alpha.pdf','file','ArchiveFile',1,0,0);
             INSERT INTO library_index VALUES('4','s',NULL,'Beta.zip','/root/folder/Beta.zip','dir','ContainerDir',1,0,0);
             INSERT INTO library_index VALUES('5','s',NULL,'Shadow001.pdf','shadow-provider-id','file',NULL,1,0,0);
             INSERT INTO library_index VALUES('6','s',NULL,'Beta.zip','/root/folder/Beta.zip/Beta.zip','file','ArchiveFile',1,0,0);
             INSERT INTO library_index VALUES('7','s',NULL,'plain-dir','/root/folder/plain-dir','dir','PlainDir',1,0,0);
             INSERT INTO book_sources VALUES('l','local','本地',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,0,'fpl');
             INSERT INTO library_index VALUES('8','l',NULL,'Legacy.cbz','D:/Comics/Legacy.cbz','file',NULL,1,0,0);
             INSERT INTO book_metas VALUES('quark|s|/root/folder/beta.pdf','Zeta cover title','','','',0);
             INSERT INTO book_metas VALUES('quark|s|/root/folder/001 妖刀浩劫.pdf','','','','',0);
             INSERT INTO read_records VALUES('quark|s|/root/folder/beta.pdf','Read record title',123,0);
             INSERT INTO read_records VALUES('quark|s|/root/folder/001 妖刀浩劫.pdf','001 妖刀浩劫.pdf',456,0);",
        )
        .unwrap();
        conn
    }

    fn run_catalog_search(
        conn: &rusqlite::Connection,
        source_id: Option<&str>,
        query: &str,
    ) -> Vec<(String, String, i64)> {
        let sql = build_book_query(source_id, "own", query, &[], true, true, true);
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(sid) = source_id {
            params.push(Box::new(sid.to_string()));
        }
        if !query.trim().is_empty() {
            params.push(Box::new(format!("%{}%", query.trim())));
            params.push(Box::new("own".to_string()));
        }
        params.push(Box::new(100_i64));
        params.push(Box::new(0_i64));
        let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let mut stmt = conn.prepare(&sql).expect("catalog search SQL must prepare");
        let rows = stmt
            .query_map(refs.as_slice(), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(8)?,
                ))
            })
            .expect("catalog search SQL must execute");
        rows.map(|row| row.expect("catalog row must decode"))
            .collect()
    }

    fn run_catalog_search_page(
        conn: &rusqlite::Connection,
        source_id: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> (Vec<(String, String, i64)>, i64) {
        let parts = build_book_query_parts(source_id, "own", query, &[], true, true, true);
        let count_refs: Vec<&dyn rusqlite::ToSql> =
            parts.params.iter().map(|p| p.as_ref()).collect();
        let total: i64 = conn
            .query_row(&parts.count_sql, count_refs.as_slice(), |row| row.get(0))
            .expect("catalog count SQL must execute");
        let mut params = parts.params;
        params.push(Box::new(limit));
        params.push(Box::new(offset));
        let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let mut stmt = conn
            .prepare(&parts.select_sql)
            .expect("catalog page SQL must prepare");
        let rows = stmt
            .query_map(refs.as_slice(), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(8)?,
                ))
            })
            .expect("catalog page SQL must execute");
        (
            rows.map(|row| row.expect("catalog page row must decode"))
                .collect(),
            total,
        )
    }

    #[test]
    fn catalog_search_page_total_is_real_count_not_page_length() {
        let conn = catalog_search_fixture();
        // 5 readable rows in fixture (> page size 2); total stays 5 across pages.
        let (page0, total0) = run_catalog_search_page(&conn, None, "", 2, 0);
        assert_eq!(total0, 5);
        assert_eq!(page0.len(), 2);
        let (page1, total1) = run_catalog_search_page(&conn, None, "", 2, 2);
        assert_eq!(total1, 5);
        assert_eq!(page1.len(), 2);
        let (tail, total2) = run_catalog_search_page(&conn, None, "", 2, 4);
        assert_eq!(total2, 5);
        assert_eq!(tail.len(), 1);
        let (after, total3) = run_catalog_search_page(&conn, None, "", 2, 99);
        assert_eq!(total3, 5, "out-of-range page still reports real total");
        assert!(after.is_empty());

        let (filtered, filtered_total) = run_catalog_search_page(&conn, None, "Beta.zip", 100, 0);
        assert_eq!(filtered_total, 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "6");

        let (scoped, scoped_total) = run_catalog_search_page(&conn, Some("s"), "", 2, 0);
        assert_eq!(scoped_total, 4);
        assert_eq!(scoped.len(), 2);
    }

    #[test]
    fn catalog_search_orders_by_display_title_and_dedupes_opaque_container_rows() {
        let conn = catalog_search_fixture();
        let all = run_catalog_search(&conn, None, "");
        let titles: Vec<&str> = all.iter().map(|(_, title, _)| title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "001 妖刀浩劫.pdf",
                "Alpha.pdf",
                "Beta.zip",
                "Legacy.cbz",
                "Zeta cover title"
            ],
            "ORDER BY must use the display title; shadow/container rows must not appear"
        );
        assert_eq!(
            all[4].2, 123,
            "read_records join must keep its progress value for metadata-titled rows"
        );

        let filtered = run_catalog_search(&conn, None, "妖刀");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "1");
        assert_eq!(filtered[0].1, "001 妖刀浩劫.pdf");

        let by_meta_title = run_catalog_search(&conn, None, "Zeta");
        assert_eq!(by_meta_title.len(), 1);
        assert_eq!(by_meta_title[0].1, "Zeta cover title");

        let container_and_inner = run_catalog_search(&conn, None, "Beta.zip");
        assert_eq!(
            container_and_inner.len(),
            1,
            "ContainerDir container row must not duplicate its ArchiveFile hit"
        );
        assert_eq!(container_and_inner[0].0, "6");

        let shadow_query = run_catalog_search(&conn, None, "Shadow001");
        assert!(
            shadow_query.is_empty(),
            "legacy opaque provider-ID rows without asset_kind must not be searchable"
        );
        let plain_dir_query = run_catalog_search(&conn, None, "plain-dir");
        assert!(plain_dir_query.is_empty());

        let legacy_local = run_catalog_search(&conn, None, "Legacy");
        assert_eq!(
            legacy_local.len(),
            1,
            "non-opaque local legacy rows stay searchable"
        );

        let scoped = run_catalog_search(&conn, Some("s"), "");
        assert_eq!(
            scoped.len(),
            4,
            "source-scoped search shares the same filter"
        );
        assert!(run_catalog_search(&conn, Some("missing"), "").is_empty());
    }
}
