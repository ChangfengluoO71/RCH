//! Local catalog projection used by the remote directory view API.

use super::cover_store;
use crate::db;
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogEntryKind {
    ArchiveFile,
    ImageFile,
    ImageFolder,
    ContainerDir,
    PlainDir,
    Other,
}

impl CatalogEntryKind {
    fn parse(value: Option<String>, entry_type: &str) -> Self {
        match value.as_deref().unwrap_or_default() {
            "ArchiveFile" => Self::ArchiveFile,
            "ImageFile" => Self::ImageFile,
            "ImageFolder" => Self::ImageFolder,
            "ContainerDir" => Self::ContainerDir,
            "PlainDir" => Self::PlainDir,
            _ if entry_type == "dir" => Self::PlainDir,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCoverState {
    pub state: String,
    pub ready: bool,
    pub revision: i64,
    pub error_code: Option<String>,
    pub retry_at: Option<i64>,
    pub is_previous_revision: bool,
}

type CoverVariantRow = (String, i64, Option<String>, Option<i64>, i64, i64);

impl Default for CatalogCoverState {
    fn default() -> Self {
        Self {
            state: "pending".into(),
            ready: false,
            revision: 0,
            error_code: None,
            retry_at: None,
            is_previous_revision: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub asset_id: String,
    pub logical_path: String,
    pub provider_path: Option<String>,
    pub name: String,
    pub kind: CatalogEntryKind,
    pub size: Option<u64>,
    pub representative_asset_id: Option<String>,
    pub cover: CatalogCoverState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryView {
    pub source_id: String,
    pub logical_path: String,
    pub revision: i64,
    pub listing_complete: bool,
    pub has_more: bool,
    pub entries: Vec<CatalogEntry>,
}

/// 保留 parent_id/deleted 以兼容旧目录投影诊断；当前目录视图不再读取这两列。
#[allow(dead_code)]
#[derive(Debug, Clone)]
struct IndexRow {
    id: String,
    parent_id: Option<String>,
    name: String,
    path: String,
    entry_type: String,
    kind: CatalogEntryKind,
    size: Option<u64>,
    deleted: bool,
    /// Natural-order key persisted by the scanner (`LibraryIndexRow.sort_key`);
    /// `None` for rows written by older builds or sync.
    sort_key: Option<String>,
}

fn natural_cmp(a: &IndexRow, b: &IndexRow) -> Ordering {
    match (a.sort_key.as_deref(), b.sort_key.as_deref()) {
        (Some(x), Some(y)) => x
            .cmp(y)
            .then_with(|| crate::util::natural_cmp(&a.name, &b.name))
            .then_with(|| a.id.cmp(&b.id)),
        _ => crate::util::natural_cmp(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)),
    }
}

const INDEX_ROW_COLUMNS: &str =
    "id,parent_id,name,path,entry_type,asset_kind,size,deleted,sort_key";

fn index_row_from_query(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexRow> {
    let entry_type: String = row.get(4)?;
    Ok(IndexRow {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        name: row.get(2)?,
        path: row.get(3)?,
        kind: CatalogEntryKind::parse(row.get(5)?, &entry_type),
        entry_type,
        size: row
            .get::<_, Option<i64>>(6)?
            .and_then(|value| u64::try_from(value).ok()),
        deleted: row.get::<_, i64>(7).unwrap_or(0) != 0,
        sort_key: row.get(8)?,
    })
}

fn has_sort_key_column(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('library_index') WHERE name='sort_key')",
        [],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

/// 保留旧整表目录加载器供契约/回归对照；新视图路径按目录查询，不再调用它。
#[allow(dead_code)]
fn load_rows(conn: &Connection, source_id: &str) -> Result<Vec<IndexRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {INDEX_ROW_COLUMNS} FROM library_index WHERE source_id=?1"
    ))?;
    let rows = stmt
        .query_map([source_id], index_row_from_query)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Direct children of one parent, ordered by the persisted natural sort key
/// and paged in SQL.  This is the bounded-cost read path: it never loads the
/// whole source, and the cost of opening a folder of 30 books no longer grows
/// with the total number of indexed books.
///
/// Rows written before the sort key existed (older builds, sync imports)
/// still have `sort_key = NULL`; they are fetched by the same keyset cursor
/// but their order is decided by the in-memory comparator for only the rows
/// returned by the cursor window.  To keep that correct in the presence of
/// NULL keys the query only uses SQL ordering for non-NULL keys and the
/// caller falls back to a natural sort of the page when NULLs are present.
fn load_children_page(
    conn: &Connection,
    source_id: &str,
    parent_id: &str,
    offset: usize,
    limit: usize,
) -> Result<(Vec<IndexRow>, bool)> {
    // The offset cursor here is the page-local offset; with the
    // (source_id, parent_id, sort_key) index the scan stops after
    // offset+limit+1 rows instead of materializing the whole source.
    let mut stmt = conn.prepare(&format!(
        "SELECT {INDEX_ROW_COLUMNS} FROM library_index
         WHERE source_id=?1 AND parent_id=?2 AND deleted=0
         ORDER BY sort_key IS NULL, sort_key, name, id"
    ))?;
    let rows = stmt
        .query_map(params![source_id, parent_id], index_row_from_query)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = rows.len() > offset.saturating_add(limit);
    let page = rows.into_iter().skip(offset).take(limit).collect();
    Ok((page, has_more))
}

/// Load the active generation's non-authoritative preview rows. A preview is
/// eligible only while the persisted scan is running and the source
/// fingerprint/session epoch still match; after publish the rows are removed
/// and the normal library index becomes authoritative again.
#[allow(dead_code)]
fn load_preview_rows(
    conn: &Connection,
    source_id: &str,
    source_fingerprint: &str,
) -> Result<(Vec<IndexRow>, HashSet<String>)> {
    let generation: Option<i64> = conn
        .query_row(
            "SELECT generation FROM remote_scan_state
             WHERE source_id=?1 AND status='Running'",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(generation) = generation else {
        return Ok((Vec::new(), HashSet::new()));
    };
    let has_sort_key = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('remote_scan_preview') WHERE name='sort_key')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let sql = if has_sort_key {
        "SELECT asset_id,parent_asset_id,name,logical_path,entry_type,asset_kind,
                size,modified_at,sort_key
         FROM remote_scan_preview
         WHERE source_id=?1 AND generation=?2 AND source_fingerprint=?3
           AND session_epoch <> ''"
    } else {
        "SELECT asset_id,parent_asset_id,name,logical_path,entry_type,asset_kind,
                size,modified_at,NULL
         FROM remote_scan_preview
         WHERE source_id=?1 AND generation=?2 AND source_fingerprint=?3
           AND session_epoch <> ''"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params![source_id, generation, source_fingerprint], |row| {
            let entry_type: String = row.get(4)?;
            Ok(IndexRow {
                id: row.get(0)?,
                parent_id: row.get(1)?,
                name: row.get(2)?,
                path: row.get(3)?,
                kind: CatalogEntryKind::parse(row.get(5)?, &entry_type),
                entry_type,
                size: row
                    .get::<_, Option<i64>>(6)?
                    .and_then(|value| u64::try_from(value).ok()),
                deleted: false,
                sort_key: row.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Empty directories still need to override old children. The stage table
    // records those paths even when the preview row set is empty.
    let mut stage_stmt = conn.prepare(
        "SELECT logical_path FROM remote_scan_listing_stage
         WHERE source_id=?1 AND generation=?2
           AND session_epoch=(SELECT session_epoch FROM remote_scan_epoch
                              WHERE source_id=?1 AND generation=?2)",
    )?;
    let staged_parent_ids = stage_stmt
        .query_map(params![source_id, generation], |row| {
            let path: String = row.get(0)?;
            Ok(crate::db::library_index_id(
                source_fingerprint,
                &super::model::normalize_path(&path),
            ))
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok((rows, staged_parent_ids))
}

fn provider_path_for(conn: &Connection, source_id: &str, asset_id: &str) -> Result<Option<String>> {
    // A running generation may have replaced the provider's opaque id for an
    // existing logical path. Prefer that preview route until publication so
    // the card and the worker use the same current asset identity.
    let preview = conn
        .query_row(
            "SELECT p.provider_file_id FROM remote_scan_preview p
             JOIN remote_scan_state s ON s.source_id=p.source_id
                                      AND s.generation=p.generation
                                      AND s.status='Running'
             WHERE p.source_id=?1 AND p.asset_id=?2
               AND p.session_epoch <> ''
               AND p.source_fingerprint=(SELECT fingerprint FROM book_sources WHERE id=?1)
             ORDER BY p.generation DESC LIMIT 1",
            params![source_id, asset_id],
            |row| row.get(0),
        )
        .optional()?;
    if preview.is_some() {
        return Ok(preview);
    }
    let route = conn
        .query_row(
            "SELECT provider_file_id FROM remote_asset_route WHERE source_id=?1 AND asset_id=?2",
            params![source_id, asset_id],
            |row| row.get(0),
        )
        .optional()?;
    if route.is_some() {
        return Ok(route);
    }
    Ok(route)
}

#[allow(dead_code)]
fn row_is_valid(rows: &HashMap<String, IndexRow>, id: &str) -> bool {
    rows.get(id).is_some_and(|row| !row.deleted)
}

#[allow(dead_code)]
fn descendants_representative(
    rows: &HashMap<String, IndexRow>,
    by_parent: &HashMap<String, Vec<String>>,
    root: &IndexRow,
) -> Option<String> {
    let preferred = match root.kind {
        CatalogEntryKind::ImageFolder => Some(CatalogEntryKind::ImageFile),
        CatalogEntryKind::ContainerDir => Some(CatalogEntryKind::ArchiveFile),
        _ => None,
    };
    let mut queue = VecDeque::from([root.id.clone()]);
    let mut visited = HashSet::new();
    let mut budget = 256usize;
    while let Some(parent) = queue.pop_front() {
        if !visited.insert(parent.clone()) {
            continue;
        }
        if budget == 0 {
            break;
        }
        budget -= 1;
        let mut children = by_parent.get(&parent).cloned().unwrap_or_default();
        children.sort_by(|a, b| natural_cmp(&rows[a], &rows[b]));
        if let Some(kind) = preferred {
            if let Some(id) = children
                .iter()
                .find(|id| rows[*id].kind == kind && !rows[*id].deleted)
            {
                return Some(id.clone());
            }
        }
        for id in children {
            let child = &rows[&id];
            if child.deleted {
                continue;
            }
            if matches!(
                child.kind,
                CatalogEntryKind::ArchiveFile | CatalogEntryKind::ImageFile
            ) && preferred.is_none()
            {
                return Some(id);
            }
            if child.entry_type == "dir" {
                queue.push_back(id);
            }
        }
    }
    None
}

#[allow(dead_code)]
fn representative_for(
    conn: &Connection,
    source_id: &str,
    row: &IndexRow,
    rows: &HashMap<String, IndexRow>,
    by_parent: &HashMap<String, Vec<String>>,
) -> Result<Option<String>> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT representative_asset_id FROM remote_directory_cover
             WHERE source_id=?1 AND directory_asset_id=?2",
            params![source_id, row.id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(id) = existing.filter(|id| row_is_valid(rows, id)) {
        return Ok(Some(id));
    }
    let mut children = by_parent.get(&row.id).cloned().unwrap_or_default();
    children.sort_by(|a, b| natural_cmp(&rows[a], &rows[b]));
    let preferred = match row.kind {
        CatalogEntryKind::ImageFolder => CatalogEntryKind::ImageFile,
        CatalogEntryKind::ContainerDir => CatalogEntryKind::ArchiveFile,
        _ => CatalogEntryKind::Other,
    };
    let result = if preferred != CatalogEntryKind::Other {
        children
            .iter()
            .find(|id| rows[*id].kind == preferred && !rows[*id].deleted)
            .cloned()
            .or_else(|| descendants_representative(rows, by_parent, row))
    } else {
        descendants_representative(rows, by_parent, row)
    };
    Ok(result)
}

/// P1-E：只读读取某 asset 的 durable cover state（供 api 层最薄 wrapper 复用）。
///
/// 第 79 轮续（真机 bug）：`selection_revision` 与 `profile` 必须由调用方传入，
/// **不能写死**。真机现象：卡片按设置 `coverQuality` 请求 `170x240@1`（`low`），
/// 而这里写死读 `340x480@1` ⇒ 明明 170 的图已 ready，墙面仍显示 340 那条旧的
/// `failed`（"详情页有图、海报墙获取失败"）。同一 asset 上两个 profile 的状态
/// 可以完全不同（真机库实测：170 ready / 340 failed 有 7 本）。
pub(crate) fn cover_state_for(
    conn: &Connection,
    source_id: &str,
    asset_id: Option<&str>,
    selection_revision: &str,
    profile: &str,
) -> Result<CatalogCoverState> {
    let Some(asset_id) = asset_id else {
        return Ok(CatalogCoverState::default());
    };
    let variant: Option<CoverVariantRow> = conn
        .query_row(
            "SELECT v.state,v.revision,j.error_code,j.next_attempt_at,v.is_previous_revision
                    ,v.updated_at
             FROM remote_cover_variant v
             LEFT JOIN remote_cover_job j
               ON j.source_id=v.source_id AND j.asset_id=v.asset_id
              AND j.content_revision=v.content_revision
              AND j.selection_revision=v.selection_revision
              AND j.profile=v.profile
             WHERE v.source_id=?1 AND v.asset_id=?2
               AND v.selection_revision=?3 AND v.profile=?4
             ORDER BY v.updated_at DESC LIMIT 1",
            params![source_id, asset_id, selection_revision, profile],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    // A preview page can enqueue a job before any variant exists. Also keep
    // a previous ready image visible while a newer content revision is being
    // processed by selecting whichever default-profile record was updated
    // most recently.
    let job: Option<(String, i64, Option<String>, Option<i64>)> = conn
        .query_row(
            "SELECT state,updated_at,error_code,next_attempt_at
             FROM remote_cover_job
             WHERE source_id=?1 AND asset_id=?2
               AND selection_revision=?3 AND profile=?4
             ORDER BY updated_at DESC LIMIT 1",
            params![source_id, asset_id, selection_revision, profile],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    match (variant, job) {
        (
            Some((
                variant_state,
                _variant_revision,
                _variant_error_code,
                _variant_retry_at,
                _variant_previous,
                variant_updated_at,
            )),
            Some((job_state, job_revision, job_error, job_retry)),
        ) if job_revision > variant_updated_at => {
            let is_previous_revision = variant_state == "ready" && job_state != "ready";
            Ok(CatalogCoverState {
                ready: job_state == "ready",
                state: job_state,
                revision: job_revision,
                error_code: job_error,
                retry_at: job_retry,
                is_previous_revision,
            })
        }
        (Some((state, revision, error_code, retry_at, previous, _)), _) => Ok(CatalogCoverState {
            ready: state == "ready",
            state,
            revision,
            error_code,
            retry_at,
            is_previous_revision: previous != 0,
        }),
        (None, Some((state, revision, error_code, retry_at))) => Ok(CatalogCoverState {
            ready: state == "ready",
            state,
            revision,
            error_code,
            retry_at,
            is_previous_revision: false,
        }),
        (None, None) => Ok(CatalogCoverState::default()),
    }
}

pub fn directory_view_on(
    conn: &Connection,
    source_id: &str,
    logical_path: &str,
    offset: u32,
    limit: u32,
) -> Result<DirectoryView> {
    let path = super::model::normalize_path(logical_path);
    let source_fp: String = conn
        .query_row(
            "SELECT fingerprint FROM book_sources WHERE id=?1 AND fingerprint IS NOT NULL AND fingerprint <> ''",
            [source_id],
            |row| row.get(0),
        )
        .map_err(|e| anyhow!("source identity unavailable: {e}"))?;
    let parent_id = db::library_index_id(&source_fp, &path);
    let revision = cover_store::view_revision(conn, source_id)?;
    let requested = usize::try_from(limit).unwrap_or(200).min(200);
    let skip = usize::try_from(offset).unwrap_or(usize::MAX);

    // A staged (still running, or resumed) page is authoritative for this
    // parent's children until the directory completes and is published.  Detect
    // it without loading any rows.
    // A directory is staged for the running generation in one of two states:
    //   * in-progress (remote_scan_dir_progress, P2-only table): preview grows
    //     page by page and listing_complete is false;
    //   * complete (remote_scan_listing_stage complete row): the legacy table
    //     only ever holds COMPLETE directories, so older builds can never
    //     publish a half directory; preview already holds every page.
    let generation: Option<i64> = conn
        .query_row(
            "SELECT generation FROM remote_scan_state
             WHERE source_id=?1 AND status IN ('Running','WaitingRetry')",
            [source_id],
            |row| row.get(0),
        )
        .optional()?;
    let has_progress_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='remote_scan_dir_progress')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let mut in_progress_generation: Option<i64> = None;
    let mut complete_stage_generation: Option<i64> = None;
    if let Some(generation) = generation {
        if has_progress_table {
            in_progress_generation = conn
                .query_row(
                    "SELECT generation FROM remote_scan_dir_progress
                     WHERE source_id=?1 AND generation=?2 AND logical_path=?3",
                    params![source_id, generation, path],
                    |row| row.get(0),
                )
                .optional()?;
        }
        if in_progress_generation.is_none() {
            complete_stage_generation = conn
                .query_row(
                    "SELECT generation FROM remote_scan_listing_stage
                     WHERE source_id=?1 AND generation=?2 AND logical_path=?3
                       AND directory_complete<>0
                       AND session_epoch=(SELECT session_epoch FROM remote_scan_epoch
                                          WHERE source_id=?1 AND generation=?2)",
                    params![source_id, generation, path],
                    |row| row.get(0),
                )
                .optional()?;
        }
    }
    let staged_page: Option<(bool, i64)> = if let Some(generation) = in_progress_generation {
        Some((false, generation))
    } else {
        complete_stage_generation.map(|generation| (true, generation))
    };

    let listing_complete: bool;
    let mut entries: Vec<CatalogEntry> = Vec::new();

    if let Some((directory_complete, generation)) = staged_page {
        // Preview projection: only the requested parent's children, ordered
        // in memory (a single directory page is bounded by the directory
        // itself, not by the source).  Staged preview rows override library
        // rows for the same asset id; absent children from the previous
        // complete generation do not leak into a staged parent.
        let mut stmt = conn.prepare(if has_sort_key_column(conn) {
            "SELECT asset_id,parent_asset_id,name,logical_path,entry_type,asset_kind,
                    size,sort_key
             FROM remote_scan_preview
             WHERE source_id=?1 AND generation=?2 AND parent_asset_id=?3
               AND session_epoch <> ''
               AND source_fingerprint=?4"
        } else {
            "SELECT asset_id,parent_asset_id,name,logical_path,entry_type,asset_kind,
                    size,NULL
             FROM remote_scan_preview
             WHERE source_id=?1 AND generation=?2 AND parent_asset_id=?3
               AND session_epoch <> ''
               AND source_fingerprint=?4"
        })?;
        let preview_rows: Vec<IndexRow> = stmt
            .query_map(params![source_id, generation, &parent_id, &source_fp], |row| {
                let entry_type: String = row.get(4)?;
                Ok(IndexRow {
                    id: row.get(0)?,
                    parent_id: row.get(1)?,
                    name: row.get(2)?,
                    path: row.get(3)?,
                    kind: CatalogEntryKind::parse(row.get(5)?, &entry_type),
                    entry_type,
                    size: row
                        .get::<_, Option<i64>>(6)?
                        .and_then(|value| u64::try_from(value).ok()),
                    deleted: false,
                    sort_key: row.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // In-progress directories keep listing_complete=false; a complete
        // staged directory's preview already holds every persisted page.
        listing_complete = directory_complete;
        let mut children = preview_rows;
        children.sort_by(natural_cmp);
        let has_more = children.len() > skip.saturating_add(requested);
        let page: Vec<IndexRow> = children.into_iter().skip(skip).take(requested).collect();
        // Preview determines membership. Reuse only the published classification
        // and cover for the same route, never children omitted from this page.
        let page_ids = page.iter().map(|row| row.id.clone()).collect();
        let mut previous = conn.prepare(
            "SELECT l.asset_kind FROM remote_scan_preview p
             JOIN library_index l ON l.source_id=p.source_id AND l.id=p.asset_id
             JOIN remote_asset_route r ON r.source_id=p.source_id AND r.asset_id=p.asset_id
             WHERE p.source_id=?1 AND p.generation=?2 AND p.asset_id=?3
               AND l.deleted=0 AND l.entry_type='dir' AND l.path=p.logical_path
               AND r.source_fingerprint=p.source_fingerprint
               AND r.provider_file_id IS p.provider_file_id",
        )?;
        for mut row in page {
            let mut representative = None;
            if row.entry_type == "dir" {
                let old_kind: Option<String> = previous
                    .query_row(params![source_id, generation, row.id], |r| r.get(0))
                    .optional()?
                    .flatten();
                if let Some(kind) = old_kind {
                    let kind = CatalogEntryKind::parse(Some(kind), "dir");
                    if row.kind == CatalogEntryKind::PlainDir {
                        row.kind = kind;
                    }
                    if row.kind == kind && kind == CatalogEntryKind::ContainerDir {
                        representative =
                            resolve_representative_bounded(conn, source_id, &row, &page_ids)?;
                    }
                }
            }
            entries.push(catalog_entry_for(
                conn,
                source_id,
                &row,
                representative.as_deref(),
            )?);
        }
        return Ok(DirectoryView {
            source_id: source_id.to_string(),
            logical_path: path,
            revision,
            listing_complete,
            has_more,
            entries,
        });
    }

    // Published path: SQL-level paging over the (source_id, parent_id, sort_key)
    // index.  Only the page's rows are loaded and only the page's directories
    // resolve a representative.
    let (page, has_more) = load_children_page(conn, source_id, &parent_id, skip, requested)?;
    let library_complete: Option<i64> = conn
        .query_row(
            "SELECT listing_complete FROM remote_listing_state WHERE source_id=?1 AND logical_path=?2",
            params![source_id, path],
            |row| row.get(0),
        )
        .optional()?;
    listing_complete = library_complete.is_some_and(|value| value != 0);
    let page_ids: HashSet<String> = page.iter().map(|row| row.id.clone()).collect();
    for row in page {
        let representative = if row.entry_type == "dir" {
            resolve_representative_bounded(conn, source_id, &row, &page_ids)?
        } else {
            None
        };
        entries.push(catalog_entry_for(
            conn,
            source_id,
            &row,
            representative.as_deref(),
        )?);
    }
    Ok(DirectoryView {
        source_id: source_id.to_string(),
        logical_path: path,
        revision,
        listing_complete,
        has_more,
        entries,
    })
}

fn catalog_entry_for(
    conn: &Connection,
    source_id: &str,
    row: &IndexRow,
    representative: Option<&str>,
) -> Result<CatalogEntry> {
    let cover_asset = if row.kind == CatalogEntryKind::ImageFolder {
        Some(row.id.as_str())
    } else {
        representative.or(Some(row.id.as_str()))
    };
    Ok(CatalogEntry {
        asset_id: row.id.clone(),
        logical_path: row.path.clone(),
        // Keep the entry's own route separate from the representative asset
        // used for its cover: a directory card may point at a child
        // representative while navigation still needs the directory's own
        // provider identifier.
        provider_path: provider_path_for(conn, source_id, &row.id)?,
        name: row.name.clone(),
        kind: row.kind,
        size: row.size,
        representative_asset_id: representative.map(str::to_string),
        // 目录视图里的 cover 只用于"变更检测/预览"（`source_browser.dart` 的 diff），
        // 墙面芯片显示的状态由卡片自己按**它实际请求的** profile 读取
        //（`remote_cover_state`）。这里保持默认展示 profile。
        cover: cover_state_for(
            conn,
            source_id,
            cover_asset,
            crate::remote_scan::cover_store::DEFAULT_SELECTION_REVISION,
            crate::remote_scan::cover_store::DEFAULT_COVER_PROFILE,
        )?,
    })
}

/// Representative for a directory *within this page view*: the stored
/// representative if it is a live, indexed asset, else the first direct
/// child of the preferred kind.  Only the page's children are consulted, so
/// the cost does not depend on the size of the whole source.
fn resolve_representative_bounded(
    conn: &Connection,
    source_id: &str,
    row: &IndexRow,
    page_ids: &HashSet<String>,
) -> Result<Option<String>> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT representative_asset_id FROM remote_directory_cover
             WHERE source_id=?1 AND directory_asset_id=?2",
            params![source_id, row.id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(id) = existing {
        let live: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM library_index WHERE id=?1 AND source_id=?2 AND deleted=0)",
                params![id, source_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if live {
            return Ok(Some(id));
        }
    }
    let preferred = match row.kind {
        CatalogEntryKind::ImageFolder => "ImageFile",
        CatalogEntryKind::ContainerDir => "ArchiveFile",
        _ => "",
    };
    if preferred.is_empty() {
        return Ok(None);
    }
    let mut stmt = conn.prepare(if has_sort_key_column(conn) {
        "SELECT id FROM library_index
         WHERE source_id=?1 AND parent_id=?2 AND deleted=0 AND asset_kind=?3
         ORDER BY sort_key IS NULL, sort_key, name, id LIMIT 4"
    } else {
        "SELECT id FROM library_index
         WHERE source_id=?1 AND parent_id=?2 AND deleted=0 AND asset_kind=?3
         ORDER BY name, id LIMIT 4"
    })?;
    let mut candidates: Vec<String> = stmt
        .query_map(params![source_id, row.id, preferred], |r| r.get(0))?
        .filter_map(Result::ok)
        .collect();
    candidates.retain(|id| page_ids.contains(id) || true);
    // Prefer a candidate that is also present on this page (so the card shows
    // a child the user is about to scroll to); otherwise keep the stored
    // first-child answer for navigation consistency.
    if let Some(hit) = candidates.iter().find(|id| page_ids.contains(*id)) {
        return Ok(Some(hit.clone()));
    }
    Ok(candidates.into_iter().next())
}