//! SQLite 数据库：应用全量数据持久化（ADR-013/018）。
//!
//! ## 表结构（10张）
//!
//! | 表 | 用途 |
//! |---|---|
//! | `book_sources` | 书源（本地/WebDAV） |
//! | `read_records` | 阅读记录（最近/最多/进度） |
//! | `book_metas` | 漫画元数据（封面/标签/简介/感想） |
//! | `tags` | 标签实体（独立于漫画，补全列表来源） |
//! | `book_tags` | 漫画-标签关联（多对多） |
//! | `app_settings` | 应用设置（key-value） |
//! | `schema_version` | 迁移版本标记 |
//! | `devices` | 同步：设备注册表（含本机） |
//! | `sync_state` | 同步：device_id / 游标 / 传输配置 |
//! | `source_alias` | 同步：书源 fingerprint ↔ 本地 source_id 映射 |
//!
//! ## 迁移策略
//!
//! Dart 启动时检查 `is_migrated()`，若未迁移则调用 `migrate_from_library_json()`，
//! 将 library.json 全量导入 SQLite。迁移完成后存量数据走 SQLite，library.json 保留为备份。
//!
//! ## 线程安全
//!
//! 全局单例 `Mutex<Connection>`。所有 pub 函数持有锁期间完成整个操作（读或写事务），
//! 调用方无需关心锁。

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

static DB: std::sync::OnceLock<std::sync::Mutex<Connection>> = std::sync::OnceLock::new();

#[cfg(any(target_os = "android", test))]
pub(crate) mod android;

fn db_path() -> PathBuf {
    crate::cache::cache_root().join("database.db")
}

pub fn get() -> &'static std::sync::Mutex<Connection> {
    // Neither Flutter engine may implicitly create an Android DB in cacheDir.
    #[cfg(all(target_os = "android", not(test)))]
    return DB.get().expect("Android database not admitted");
    #[cfg(any(not(target_os = "android"), test))]
    DB.get_or_init(|| {
        let conn = Connection::open(db_path()).expect("无法打开 SQLite 数据库");
        init_tables(&conn).expect("无法初始化 SQLite 表");
        std::sync::Mutex::new(conn)
    })
}

/// 重开数据库连接（应用根目录切换后调用）。
///
/// 连接惰性打开且绑定旧根目录的文件，切换根后必须重开，
/// 否则后续写入仍落在旧文件，且旧文件被占用无法删除。
/// 打开/初始化新库失败时保持旧连接不变，返回错误。
pub fn reopen_data_db() -> Result<()> {
    // Changing the cache root never moves the database on Android.
    if cfg!(target_os = "android") {
        anyhow::ensure!(DB.get().is_some(), "Android database not admitted");
        return Ok(());
    }
    let new_conn = Connection::open(db_path()).context("无法打开 SQLite 数据库")?;
    init_tables(&new_conn)?;
    let mut guard = get().lock().unwrap();
    *guard = new_conn;
    Ok(())
}

/// 以指定路径打开数据库并替换全局连接（导出/导入工具用）。
pub fn open_at(path: &str) -> Result<()> {
    let new_conn = Connection::open(path).context("无法打开 SQLite 数据库")?;
    init_tables(&new_conn)?;
    let mut guard = get().lock().unwrap();
    *guard = new_conn;
    Ok(())
}

/// 书源凭据行（仅含敏感字段，用于加密导出/导入）。
#[derive(Debug, Clone)]
pub struct SourceCredentialRow {
    pub id: String,
    pub fingerprint: String,
    pub r#type: String,
    pub name: String,
    pub root_id: Option<String>,
    pub password: Option<String>,
    pub refresh_token: Option<String>,
    pub client_secret: Option<String>,
    pub cookie: Option<String>,
}

/// 读取所有含 fingerprint、有凭据且未删除书源的凭据（加密导出用）。
pub fn load_source_credentials(conn: &Connection) -> Result<Vec<SourceCredentialRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, fingerprint, type, name, root_id, password, refresh_token, client_secret, cookie
         FROM book_sources
         WHERE deleted = 0
           AND fingerprint IS NOT NULL AND fingerprint != ''
           AND (password IS NOT NULL AND password != ''
                OR (refresh_token IS NOT NULL AND refresh_token != '')
                OR (client_secret IS NOT NULL AND client_secret != '')
                OR (cookie IS NOT NULL AND cookie != ''))",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(SourceCredentialRow {
            id: row.get(0)?,
            fingerprint: row.get(1)?,
            r#type: row.get(2)?,
            name: row.get(3)?,
            root_id: row.get(4)?,
            password: row.get(5)?,
            refresh_token: row.get(6)?,
            client_secret: row.get(7)?,
            cookie: row.get(8)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// 按 fingerprint 更新书源凭据（加密导入用），返回更新的行数。
pub fn update_source_credentials_by_fingerprint(
    conn: &Connection,
    fingerprint: &str,
    password: Option<&str>,
    refresh_token: Option<&str>,
    client_secret: Option<&str>,
    cookie: Option<&str>,
) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE book_sources SET password = ?1, refresh_token = ?2, client_secret = ?3, cookie = ?4
         WHERE fingerprint = ?5",
        params![password, refresh_token, client_secret, cookie, fingerprint],
    )?)
}

/// 初始化所有表（幂等 CREATE TABLE IF NOT EXISTS）。
pub(crate) fn init_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        -- 缓存索引（已有，保留）
        CREATE TABLE IF NOT EXISTS cache_index (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_type TEXT NOT NULL,
            source_id TEXT NOT NULL,
            remote_path TEXT NOT NULL,
            local_path TEXT NOT NULL,
            file_hash TEXT,
            file_size INTEGER,
            etag TEXT,
            downloaded_at INTEGER,
            UNIQUE(source_type, source_id, remote_path)
        );

        -- 书源能力（已有，保留）
        CREATE TABLE IF NOT EXISTS source_capability (
            source_id TEXT PRIMARY KEY,
            range_supported INTEGER DEFAULT 1,
            avg_rtt_ms REAL DEFAULT 0.0,
            max_concurrency INTEGER DEFAULT 2,
            updated_at INTEGER
        );

        -- 书源
        CREATE TABLE IF NOT EXISTS book_sources (
            id TEXT PRIMARY KEY,
            type TEXT NOT NULL,
            name TEXT NOT NULL,
            path TEXT NOT NULL DEFAULT '',
            url TEXT,
            username TEXT,
            password TEXT,
            credential_ref TEXT,
            port INTEGER,
            host_key_fingerprint TEXT,
            host_key_endpoint TEXT,
            sftp_auth_method TEXT,
            note TEXT NOT NULL DEFAULT '',
            capability_label TEXT NOT NULL DEFAULT '',
            fingerprint TEXT,
            remote_only INTEGER NOT NULL DEFAULT 0,
            origin_device_id TEXT,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0
        );

        -- 阅读记录
        CREATE TABLE IF NOT EXISTS read_records (
            key TEXT PRIMARY KEY,
            source_id TEXT NOT NULL,
            source_type TEXT NOT NULL,
            path TEXT NOT NULL,
            title TEXT NOT NULL,
            last_page INTEGER NOT NULL DEFAULT 0,
            read_count INTEGER NOT NULL DEFAULT 0,
            last_read_at INTEGER NOT NULL DEFAULT 0,
            stable_id TEXT,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0
        );

        -- 漫画元数据
        CREATE TABLE IF NOT EXISTS book_metas (
            key TEXT PRIMARY KEY,
            cover_page INTEGER NOT NULL DEFAULT 0,
            crop_x REAL,
            crop_y REAL,
            crop_w REAL,
            crop_h REAL,
            author TEXT NOT NULL DEFAULT '',
            genre TEXT NOT NULL DEFAULT '',
            series TEXT NOT NULL DEFAULT '',
            title TEXT NOT NULL DEFAULT '',
            chinese_title TEXT NOT NULL DEFAULT '',
            summary TEXT NOT NULL DEFAULT '',
            comment TEXT NOT NULL DEFAULT '',
            rotations TEXT NOT NULL DEFAULT '{}',
            -- 卷/话（M8 解析器已产出，此前只在解析期存在、物化时被丢弃）
            volume TEXT NOT NULL DEFAULT '',
            chapter TEXT NOT NULL DEFAULT '',
            stable_id TEXT,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0
        );

        -- 标签实体
        -- Device-local reader corrections are deliberately not sync entities.
        CREATE TABLE IF NOT EXISTS reader_page_split_overrides (
            book_key TEXT NOT NULL,
            page_index INTEGER NOT NULL CHECK (page_index >= 0),
            split INTEGER NOT NULL CHECK (split IN (0, 1)),
            PRIMARY KEY (book_key, page_index)
        );

        CREATE TABLE IF NOT EXISTS tags (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0
        );

        -- 漫画-标签关联
        CREATE TABLE IF NOT EXISTS book_tags (
            book_key TEXT NOT NULL,
            tag_id TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (book_key, tag_id),
            FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE
        );

        -- 应用设置
        CREATE TABLE IF NOT EXISTS app_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0,
            deleted INTEGER NOT NULL DEFAULT 0
        );

        -- 同步：设备注册表
        CREATE TABLE IF NOT EXISTS devices (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            last_seen_at INTEGER NOT NULL
        );

        -- 同步：设备本地状态（device_id / 游标 / 传输配置）
        CREATE TABLE IF NOT EXISTS sync_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        -- 同步：书源 fingerprint ↔ 本地 source_id 映射
        CREATE TABLE IF NOT EXISTS source_alias (
            source_id TEXT PRIMARY KEY,
            fingerprint TEXT NOT NULL,
            device_id TEXT NOT NULL DEFAULT '',
            updated_at INTEGER NOT NULL,
            FOREIGN KEY (source_id) REFERENCES book_sources(id) ON DELETE CASCADE
        );

        -- 同步：墓碑（本地删除传播用，P3）
        CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity TEXT NOT NULL,
            key TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (entity, key)
        );

        -- Library Index（ADR-020/021）：书源物理资产发现层（path/size/mtime/cover_ref）。
        -- 与 book_metas（用户认知层）严格分离，二者不互相生成。
        CREATE TABLE IF NOT EXISTS library_index (
            id TEXT PRIMARY KEY,
            source_id TEXT NOT NULL,
            parent_id TEXT,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            entry_type TEXT NOT NULL,
            asset_kind TEXT,
            size INTEGER,
            modified_at INTEGER,
            cover_path TEXT,
            hash TEXT,
            deleted INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL,
            sort_key TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_library_index_source ON library_index(source_id, path);
        CREATE INDEX IF NOT EXISTS idx_library_index_parent
            ON library_index(source_id, parent_id);

        -- 书源目录快照（last_scan_time / root_hash 判断目录是否变化，避免重复全量扫描）
        CREATE TABLE IF NOT EXISTS source_snapshot (
            source_id TEXT PRIMARY KEY,
            last_scan_time INTEGER NOT NULL,
            entry_count INTEGER NOT NULL,
            root_hash TEXT
        );

        -- 同步：三方合并基线（ADR-024：上次成功时远端状态；成功才推进）
        CREATE TABLE IF NOT EXISTS sync_base (
            entity_type TEXT NOT NULL,
            entity_key TEXT NOT NULL,
            state_hash TEXT NOT NULL,
            state_json TEXT,
            revision INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (entity_type, entity_key)
        );

        -- 同步：全局元数据（library_id / last_revision / last_sync_at / last_error）
        CREATE TABLE IF NOT EXISTS sync_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        -- 同步：参与者身份注册表（ADR-026；与旧 devices 表分离）
        CREATE TABLE IF NOT EXISTS sync_devices (
            device_id TEXT PRIMARY KEY,
            device_name TEXT NOT NULL,
            platform TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL,
            last_seen_at INTEGER NOT NULL,
            last_revision INTEGER NOT NULL DEFAULT 0
        );

        -- 同步：历史可观测性（P1-9；每次同步一条）
        CREATE TABLE IF NOT EXISTS sync_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            start_time INTEGER NOT NULL,
            end_time INTEGER NOT NULL,
            revision_before INTEGER NOT NULL DEFAULT 0,
            revision_after INTEGER NOT NULL DEFAULT 0,
            pull_count INTEGER NOT NULL DEFAULT 0,
            push_count INTEGER NOT NULL DEFAULT 0,
            merge_count INTEGER NOT NULL DEFAULT 0,
            conflict_count INTEGER NOT NULL DEFAULT 0,
            error TEXT NOT NULL DEFAULT '',
            summary TEXT NOT NULL DEFAULT ''
        );

        -- 同步：无法解析身份的待绑定条目（ADR-028 §12.3；禁止 apply 静默跳过）
        -- resolve 失败时落此表并参与本地快照，使三方合并不产生伪墓碑；
        -- 新源加入后可解析时 reapply 落真实业务表并清除。
        CREATE TABLE IF NOT EXISTS sync_pending_apply (
            entity_type TEXT NOT NULL,
            entity_key TEXT NOT NULL,
            reason TEXT NOT NULL DEFAULT '',
            payload TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (entity_type, entity_key)
        );

        -- AI 超分后台任务队列（可跨重启续跑）
        CREATE TABLE IF NOT EXISTS ai_tasks (
            id TEXT PRIMARY KEY,
            book_key TEXT NOT NULL,
            source_type TEXT NOT NULL,
            source_id TEXT NOT NULL,
            path TEXT NOT NULL,
            title TEXT NOT NULL,
            scale INTEGER NOT NULL DEFAULT 2,
            total INTEGER NOT NULL DEFAULT 0,
            done INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'queued',
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        -- Catalog-only scraping jobs and durable proposals. These rows contain
        -- catalog text and parser evidence only; they never contain file bytes.
        CREATE TABLE IF NOT EXISTS scrape_jobs (
            id TEXT PRIMARY KEY,
            trigger TEXT NOT NULL,
            status TEXT NOT NULL,
            rule_version TEXT NOT NULL,
            total INTEGER NOT NULL DEFAULT 0,
            processed INTEGER NOT NULL DEFAULT 0,
            ready INTEGER NOT NULL DEFAULT 0,
            ambiguous INTEGER NOT NULL DEFAULT 0,
            partial INTEGER NOT NULL DEFAULT 0,
            unmatched INTEGER NOT NULL DEFAULT 0,
            input_assets INTEGER NOT NULL DEFAULT 0,
            unique_assets INTEGER NOT NULL DEFAULT 0,
            proposals_written INTEGER NOT NULL DEFAULT 0,
            asset_collision_count INTEGER NOT NULL DEFAULT 0,
            book_group_collision_count INTEGER NOT NULL DEFAULT 0,
            accounting_status TEXT NOT NULL DEFAULT 'pending',
            error TEXT NOT NULL DEFAULT '',
            requested_at INTEGER NOT NULL,
            started_at INTEGER,
            finished_at INTEGER,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS scrape_proposals (
            asset_key TEXT PRIMARY KEY,
            book_key TEXT NOT NULL,
            source_id TEXT NOT NULL,
            path TEXT NOT NULL,
            filename TEXT NOT NULL,
            title TEXT,
            authors_json TEXT NOT NULL DEFAULT '[]',
            provider TEXT,
            volume TEXT,
            chapter TEXT,
            state TEXT NOT NULL,
            evidence_json TEXT NOT NULL DEFAULT '[]',
            conflicts_json TEXT NOT NULL DEFAULT '[]',
            semantic_json TEXT NOT NULL DEFAULT '{}',
            rule_version TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_scrape_proposals_state ON scrape_proposals(state, updated_at);

        -- M8 automation working state. These rows contain catalog revisions,
        -- per-book scheduling and local materialization provenance only; they
        -- never contain comic bytes and are not sync entities.
        CREATE TABLE IF NOT EXISTS catalog_revisions (
            scope TEXT PRIMARY KEY,
            revision TEXT NOT NULL,
            changed_book_keys_json TEXT NOT NULL DEFAULT '[]',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS scrape_queue (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            asset_key TEXT NOT NULL,
            book_key TEXT NOT NULL,
            source_id TEXT NOT NULL,
            path TEXT NOT NULL,
            input_revision TEXT NOT NULL,
            rule_version TEXT NOT NULL,
            trigger TEXT NOT NULL,
            status TEXT NOT NULL,
            attempt INTEGER NOT NULL DEFAULT 0,
            next_run_at INTEGER NOT NULL,
            last_error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            UNIQUE(asset_key, input_revision, rule_version)
        );
        CREATE INDEX IF NOT EXISTS idx_scrape_queue_due
            ON scrape_queue(status, next_run_at, updated_at);
        CREATE TABLE IF NOT EXISTS scrape_materializations (
            asset_key TEXT NOT NULL,
            book_key TEXT NOT NULL,
            proposal_revision TEXT NOT NULL,
            rule_version TEXT NOT NULL,
            status TEXT NOT NULL,
            applied_fields_json TEXT NOT NULL DEFAULT '[]',
            added_tags_json TEXT NOT NULL DEFAULT '[]',
            skipped_fields_json TEXT NOT NULL DEFAULT '[]',
            error TEXT NOT NULL DEFAULT '',
            applied_at INTEGER,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (asset_key, proposal_revision)
        );
        CREATE INDEX IF NOT EXISTS idx_scrape_materializations_status
            ON scrape_materializations(status, updated_at);

        -- schema 版本
        CREATE TABLE IF NOT EXISTS schema_version (
            version INTEGER PRIMARY KEY,
            migrated_at INTEGER NOT NULL
        );

        -- 索引
        CREATE INDEX IF NOT EXISTS idx_cache_source ON cache_index(source_type, source_id);
        CREATE INDEX IF NOT EXISTS idx_book_tags_tag ON book_tags(tag_id);
        CREATE INDEX IF NOT EXISTS idx_book_tags_book ON book_tags(book_key);
        ",
    )?;
    // Operational, non-library projection for RCH-attributed Cloud115 BT
    // status checks. These tables are deliberately independent from the
    // library import marker and never authorize upload/submit writes.
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS cloud115_bt_monitor_run (
            id TEXT PRIMARY KEY,
            batch_id TEXT NOT NULL DEFAULT '',
            account_id TEXT NOT NULL,
            source_id TEXT NOT NULL,
            target_folder_id TEXT NOT NULL,
            trigger TEXT NOT NULL,
            status TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            lease_owner TEXT,
            lease_expires_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_run_account
            ON cloud115_bt_monitor_run(account_id, started_at DESC);
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_run_lease
            ON cloud115_bt_monitor_run(account_id, lease_expires_at);

        CREATE TABLE IF NOT EXISTS cloud115_bt_task_monitor (
            account_id TEXT NOT NULL,
            info_hash TEXT NOT NULL,
            target_folder_id TEXT NOT NULL,
            source_id TEXT NOT NULL,
            relative_file TEXT NOT NULL,
            ledger_state TEXT NOT NULL,
            batch_id TEXT NOT NULL DEFAULT '',
            remote_state TEXT NOT NULL DEFAULT 'unknown',
            found_in_snapshot INTEGER,
            remote_status_code INTEGER,
            percent_done REAL,
            target_folder_evidence TEXT NOT NULL DEFAULT 'unknown',
            last_checked_at INTEGER,
            next_check_at INTEGER NOT NULL,
            attempt_count INTEGER NOT NULL DEFAULT 0,
            last_error_class TEXT,
            ledger_updated_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY(account_id, info_hash, target_folder_id)
        );
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_due
            ON cloud115_bt_task_monitor(account_id, source_id, next_check_at);
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_hash
            ON cloud115_bt_task_monitor(account_id, info_hash);
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_batch
            ON cloud115_bt_task_monitor(batch_id);

        CREATE TABLE IF NOT EXISTS cloud115_bt_task_event (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            account_id TEXT NOT NULL,
            info_hash TEXT NOT NULL,
            target_folder_id TEXT NOT NULL,
            from_state TEXT,
            to_state TEXT NOT NULL,
            error_class TEXT,
            observed_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_cloud115_monitor_event_task
            ON cloud115_bt_task_event(account_id, info_hash, target_folder_id, observed_at);
        ",
    )?;
    crate::remote_scan::persistence::migrate(conn)?;
    // 旧库升级：补 rotations 列（每页旋转，JSON 文本，如 {"0":90}）。
    let meta_cols: Vec<String> = conn
        .prepare("PRAGMA table_info(book_metas)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|c| c.ok())
        .collect();
    if !meta_cols.iter().any(|c| c == "rotations") {
        conn.execute(
            "ALTER TABLE book_metas ADD COLUMN rotations TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }
    // 旧库升级：book_metas 补 volume/chapter 列。
    // 这两列来自 M8 解析器（semantic.volume / chapter），此前只存在于解析期、
    // 物化时被丢弃，导致导入时无法用卷号做"同系列不同卷"保护。
    if !meta_cols.iter().any(|c| c == "volume") {
        conn.execute(
            "ALTER TABLE book_metas ADD COLUMN volume TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    if !meta_cols.iter().any(|c| c == "chapter") {
        conn.execute(
            "ALTER TABLE book_metas ADD COLUMN chapter TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    // 旧库升级：ai_tasks 补 sort_order 列（排队任务拖拽排序，重启后保持）。
    let task_cols: Vec<String> = conn
        .prepare("PRAGMA table_info(ai_tasks)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|c| c.ok())
        .collect();
    if !task_cols.iter().any(|c| c == "sort_order") {
        conn.execute(
            "ALTER TABLE ai_tasks ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    // 旧库升级：book_sources 补 port 列（SFTP 书源端口，默认 22）。
    let src_cols: Vec<String> = conn
        .prepare("PRAGMA table_info(book_sources)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|c| c.ok())
        .collect();
    if !src_cols.iter().any(|c| c == "port") {
        conn.execute("ALTER TABLE book_sources ADD COLUMN port INTEGER", [])?;
    }
    // 旧库升级：book_sources 补网盘书源列（refresh_token / client_id / client_secret / root_id）。
    for (col, ddl) in [
        (
            "refresh_token",
            "ALTER TABLE book_sources ADD COLUMN refresh_token TEXT",
        ),
        (
            "client_id",
            "ALTER TABLE book_sources ADD COLUMN client_id TEXT",
        ),
        (
            "client_secret",
            "ALTER TABLE book_sources ADD COLUMN client_secret TEXT",
        ),
        (
            "root_id",
            "ALTER TABLE book_sources ADD COLUMN root_id TEXT",
        ),
        ("cookie", "ALTER TABLE book_sources ADD COLUMN cookie TEXT"),
        (
            "credential_ref",
            "ALTER TABLE book_sources ADD COLUMN credential_ref TEXT",
        ),
        (
            "host_key_fingerprint",
            "ALTER TABLE book_sources ADD COLUMN host_key_fingerprint TEXT",
        ),
        (
            "host_key_endpoint",
            "ALTER TABLE book_sources ADD COLUMN host_key_endpoint TEXT",
        ),
        (
            "sftp_auth_method",
            "ALTER TABLE book_sources ADD COLUMN sftp_auth_method TEXT",
        ),
    ] {
        if !src_cols.iter().any(|c| c == col) {
            conn.execute(ddl, [])?;
        }
    }
    // 同步就绪：同步实体表补同步元数据列（幂等，老库自动升级）。
    ensure_columns(
        conn,
        "book_sources",
        &[
            ("fingerprint", "fingerprint TEXT"),
            ("remote_only", "remote_only INTEGER NOT NULL DEFAULT 0"),
            ("origin_device_id", "origin_device_id TEXT"),
            ("host_key_fingerprint", "host_key_fingerprint TEXT"),
            ("host_key_endpoint", "host_key_endpoint TEXT"),
            ("sftp_auth_method", "sftp_auth_method TEXT"),
            ("updated_at", "updated_at INTEGER NOT NULL DEFAULT 0"),
            ("deleted", "deleted INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;
    ensure_columns(
        conn,
        "read_records",
        &[
            ("stable_id", "stable_id TEXT"),
            ("updated_at", "updated_at INTEGER NOT NULL DEFAULT 0"),
            ("deleted", "deleted INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;
    ensure_columns(
        conn,
        "book_metas",
        &[
            ("stable_id", "stable_id TEXT"),
            ("updated_at", "updated_at INTEGER NOT NULL DEFAULT 0"),
            ("deleted", "deleted INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;
    for t in ["tags", "book_tags", "app_settings"] {
        ensure_columns(
            conn,
            t,
            &[
                ("updated_at", "updated_at INTEGER NOT NULL DEFAULT 0"),
                ("deleted", "deleted INTEGER NOT NULL DEFAULT 0"),
            ],
        )?;
    }
    // Phase 5.0：library_index 增加 hash 列（条目元数据哈希，增量检测/同 path 判定用）。
    ensure_columns(
        conn,
        "library_index",
        &[("hash", "hash TEXT"), ("asset_kind", "asset_kind TEXT")],
    )?;
    ensure_columns(
        conn,
        "scrape_proposals",
        &[
            ("asset_key", "asset_key TEXT NOT NULL DEFAULT ''"),
            ("semantic_json", "semantic_json TEXT NOT NULL DEFAULT '{}'"),
            ("input_revision", "input_revision TEXT NOT NULL DEFAULT ''"),
            (
                "materialization_status",
                "materialization_status TEXT NOT NULL DEFAULT 'pending'",
            ),
            (
                "materialization_error",
                "materialization_error TEXT NOT NULL DEFAULT ''",
            ),
            ("materialized_at", "materialized_at INTEGER"),
        ],
    )?;
    ensure_columns(
        conn,
        "scrape_jobs",
        &[
            ("input_assets", "input_assets INTEGER NOT NULL DEFAULT 0"),
            ("unique_assets", "unique_assets INTEGER NOT NULL DEFAULT 0"),
            (
                "proposals_written",
                "proposals_written INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "asset_collision_count",
                "asset_collision_count INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "book_group_collision_count",
                "book_group_collision_count INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "accounting_status",
                "accounting_status TEXT NOT NULL DEFAULT 'pending'",
            ),
        ],
    )?;
    ensure_columns(
        conn,
        "scrape_queue",
        &[("asset_key", "asset_key TEXT NOT NULL DEFAULT ''")],
    )?;
    ensure_columns(
        conn,
        "scrape_materializations",
        &[("asset_key", "asset_key TEXT NOT NULL DEFAULT ''")],
    )?;
    migrate_scrape_identity_tables(conn)?;
    // 同步索引依赖新列，必须在补列之后创建（老库先补列再建索引）。
    conn.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_scrape_proposals_state ON scrape_proposals(state, updated_at);
        CREATE INDEX IF NOT EXISTS idx_scrape_queue_due
            ON scrape_queue(status, next_run_at, updated_at);
        CREATE INDEX IF NOT EXISTS idx_scrape_materializations_status
            ON scrape_materializations(status, updated_at);
        CREATE INDEX IF NOT EXISTS idx_sources_fingerprint ON book_sources(fingerprint);
        CREATE INDEX IF NOT EXISTS idx_metas_stable_id ON book_metas(stable_id);
        CREATE INDEX IF NOT EXISTS idx_records_stable_id ON read_records(stable_id);
        CREATE INDEX IF NOT EXISTS idx_source_alias_fp ON source_alias(fingerprint);
        ",
    )?;
    // 自愈：旧版 hash ID 标签 → 名字 ID（幂等，每次打开都执行）。
    normalize_legacy_tag_ids(conn)?;
    // ADR-020：存量书源 fingerprint 回填（幂等；新库无 NULL 行，零成本）。
    backfill_source_fingerprints(conn)?;
    // 自愈：清理旧版“浏览即索引”写入 opaque 源 library_index 的 provider ID 影子行。
    cleanup_opaque_provider_shadow_index_on(conn)?;
    Ok(())
}

/// 将旧的 book_key 主键工作表迁移为物理 asset_key 主键工作表。
///
/// 旧版本把去扩展名的逻辑 book_key 当作 proposal/queue 唯一键，导致同一
/// 目录下的 `.cbz` 与 `.zip` 覆盖彼此。迁移保留旧 book_key 作为逻辑键，
/// 并用旧键回填 asset_key；新运行会用 library_index.id 生成真正的一文件一键。
fn migrate_scrape_identity_tables(conn: &Connection) -> Result<()> {
    let table_info = |table: &str| -> Result<Vec<(String, i64)>> {
        Ok(conn
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| Ok((row.get(1)?, row.get(5)?)))
            .and_then(|rows| rows.collect::<std::result::Result<Vec<_>, _>>())?)
    };
    let needs_primary_key_rebuild = |table: &str, pk: &str| -> Result<bool> {
        let info = table_info(table)?;
        Ok(!info
            .iter()
            .any(|(name, key)| name == "asset_key" && *key == 1)
            || info.iter().any(|(name, key)| name == pk && *key == 1))
    };
    let has_unique_index = |table: &str, expected: &[&str]| -> Result<bool> {
        let indexes = conn
            .prepare(&format!("PRAGMA index_list({table})"))?
            .query_map([], |row| {
                Ok((row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
            })
            .and_then(|rows| rows.collect::<std::result::Result<Vec<_>, _>>())?;
        for (name, unique) in indexes {
            if unique == 0 {
                continue;
            }
            let mut columns = conn
                .prepare(&format!("PRAGMA index_info({name})"))?
                .query_map([], |row| row.get::<_, String>(2))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if columns.len() == expected.len()
                && expected
                    .iter()
                    .all(|column| columns.contains(&column.to_string()))
            {
                columns.sort();
                let mut expected_sorted = expected
                    .iter()
                    .map(|c| (*c).to_string())
                    .collect::<Vec<_>>();
                expected_sorted.sort();
                if columns == expected_sorted {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };

    let rebuild_proposals = needs_primary_key_rebuild("scrape_proposals", "book_key")?;
    let rebuild_queue = !has_unique_index(
        "scrape_queue",
        &["asset_key", "input_revision", "rule_version"],
    )?;
    let rebuild_materializations =
        needs_primary_key_rebuild("scrape_materializations", "book_key")?;
    if !rebuild_proposals && !rebuild_queue && !rebuild_materializations {
        return Ok(());
    }

    let result = (|| -> Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        if rebuild_proposals {
            conn.execute_batch(
                "
                DROP TABLE IF EXISTS scrape_proposals_v2;
                CREATE TABLE scrape_proposals_v2 (
                    asset_key TEXT PRIMARY KEY,
                    book_key TEXT NOT NULL,
                    source_id TEXT NOT NULL,
                    path TEXT NOT NULL,
                    filename TEXT NOT NULL,
                    title TEXT,
                    authors_json TEXT NOT NULL DEFAULT '[]',
                    provider TEXT,
                    volume TEXT,
                    chapter TEXT,
                    state TEXT NOT NULL,
                    evidence_json TEXT NOT NULL DEFAULT '[]',
                    conflicts_json TEXT NOT NULL DEFAULT '[]',
                    semantic_json TEXT NOT NULL DEFAULT '{}',
                    rule_version TEXT NOT NULL,
                    input_revision TEXT NOT NULL DEFAULT '',
                    materialization_status TEXT NOT NULL DEFAULT 'pending',
                    materialization_error TEXT NOT NULL DEFAULT '',
                    materialized_at INTEGER,
                    updated_at INTEGER NOT NULL
                );
                INSERT INTO scrape_proposals_v2
                    (asset_key, book_key, source_id, path, filename, title, authors_json,
                     provider, volume, chapter, state, evidence_json, conflicts_json,
                     semantic_json, rule_version, input_revision, materialization_status,
                     materialization_error, materialized_at, updated_at)
                SELECT CASE WHEN trim(asset_key) = '' THEN book_key ELSE asset_key END,
                    book_key, source_id, path, filename, title, authors_json, provider,
                    volume, chapter, state, evidence_json, conflicts_json, semantic_json,
                    rule_version, input_revision, materialization_status,
                    materialization_error, materialized_at, updated_at
                FROM scrape_proposals;
                DROP TABLE scrape_proposals;
                ALTER TABLE scrape_proposals_v2 RENAME TO scrape_proposals;
                ",
            )?;
        }
        if rebuild_queue {
            conn.execute_batch(
                "
                DROP TABLE IF EXISTS scrape_queue_v2;
                CREATE TABLE scrape_queue_v2 (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    asset_key TEXT NOT NULL,
                    book_key TEXT NOT NULL,
                    source_id TEXT NOT NULL,
                    path TEXT NOT NULL,
                    input_revision TEXT NOT NULL,
                    rule_version TEXT NOT NULL,
                    trigger TEXT NOT NULL,
                    status TEXT NOT NULL,
                    attempt INTEGER NOT NULL DEFAULT 0,
                    next_run_at INTEGER NOT NULL,
                    last_error TEXT,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    UNIQUE(asset_key, input_revision, rule_version)
                );
                INSERT INTO scrape_queue_v2
                    (id, asset_key, book_key, source_id, path, input_revision, rule_version,
                     trigger, status, attempt, next_run_at, last_error, created_at, updated_at)
                SELECT id, CASE WHEN trim(asset_key) = '' THEN book_key ELSE asset_key END,
                    book_key, source_id, path, input_revision, rule_version, trigger, status,
                    attempt, next_run_at, last_error, created_at, updated_at
                FROM scrape_queue;
                DROP TABLE scrape_queue;
                ALTER TABLE scrape_queue_v2 RENAME TO scrape_queue;
                ",
            )?;
        }
        if rebuild_materializations {
            conn.execute_batch(
                "
                DROP TABLE IF EXISTS scrape_materializations_v2;
                CREATE TABLE scrape_materializations_v2 (
                    asset_key TEXT NOT NULL,
                    book_key TEXT NOT NULL,
                    proposal_revision TEXT NOT NULL,
                    rule_version TEXT NOT NULL,
                    status TEXT NOT NULL,
                    applied_fields_json TEXT NOT NULL DEFAULT '[]',
                    added_tags_json TEXT NOT NULL DEFAULT '[]',
                    skipped_fields_json TEXT NOT NULL DEFAULT '[]',
                    error TEXT NOT NULL DEFAULT '',
                    applied_at INTEGER,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (asset_key, proposal_revision)
                );
                INSERT INTO scrape_materializations_v2
                    (asset_key, book_key, proposal_revision, rule_version, status,
                     applied_fields_json, added_tags_json, skipped_fields_json, error,
                     applied_at, updated_at)
                SELECT CASE WHEN trim(asset_key) = '' THEN book_key ELSE asset_key END,
                    book_key, proposal_revision, rule_version, status, applied_fields_json,
                    added_tags_json, skipped_fields_json, error, applied_at, updated_at
                FROM scrape_materializations;
                DROP TABLE scrape_materializations;
                ALTER TABLE scrape_materializations_v2 RENAME TO scrape_materializations;
                ",
            )?;
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    result
}

/// 幂等补列：查询现有列名，缺失列执行 `ALTER TABLE ADD COLUMN`。
///
/// 表名与 DDL 均为硬编码常量，无注入面。沿用既有 rotations/port 升级模式，
/// 使老库在打开时自动补齐同步元数据列。
fn ensure_columns(conn: &Connection, table: &str, cols: &[(&str, &str)]) -> Result<()> {
    let existing: Vec<String> = conn
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|c| c.ok())
        .collect();
    for (col, ddl) in cols {
        if !existing.iter().any(|c| c == *col) {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
        }
    }
    Ok(())
}

/// 归一化旧版 hash ID 标签。
///
/// 历史数据中 tags 行可能是 `id = 旧hash, name = 日漫`（id 与 tag_id(name) 不一致）。
/// 新代码按名字计算 ID（`name.trim().to_lowercase()`），按新 ID 查不到时会 INSERT，
/// 撞上 `tags.name UNIQUE` 导致 `UNIQUE constraint failed: tags.name`。
///
/// 这里把旧行迁移到名字 ID：确保新 ID 行存在 → 迁移 book_tags 关联 → 删除旧行。
/// 幂等，可重复执行。
fn normalize_legacy_tag_ids(conn: &Connection) -> Result<()> {
    let legacy: Vec<(String, String, i64)> = conn
        .prepare("SELECT id, name, created_at FROM tags")?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .filter(|(id, name, _)| {
            let t = name.trim();
            !t.is_empty() && *id != tag_id(t)
        })
        .collect();

    for (old_id, name, created_at) in legacy {
        let new_id = tag_id(&name);
        // 原地改 id（name 唯一约束下不可能存在同 name 的新 id 行，不会冲突）
        conn.execute(
            "UPDATE tags SET id = ?1, name = ?2, created_at = ?3 WHERE id = ?4",
            params![new_id, name, created_at, old_id],
        )?;
        conn.execute(
            "UPDATE OR IGNORE book_tags SET tag_id = ?1 WHERE tag_id = ?2",
            params![new_id, old_id],
        )?;
    }
    Ok(())
}

// ============================================================
// 迁移
// ============================================================

/// 当前 schema 版本号。
const CURRENT_SCHEMA_VERSION: i64 = 2;

/// 检查数据是否已从 library.json 迁移到 SQLite。
pub fn is_migrated() -> bool {
    let conn = get().lock().unwrap();
    conn.query_row(
        "SELECT version FROM schema_version WHERE version = ?1",
        params![CURRENT_SCHEMA_VERSION],
        |row| row.get::<_, i64>(0),
    )
    .is_ok()
}

/// 从 library.json 全量导入 SQLite。
///
/// `json_path` 由 Dart 侧通过 path_provider 获取并传入。
/// 迁移完成后写入 schema_version 标记。
/// 此函数幂等：已经迁移过的数据不会重复插入。
pub fn migrate_from_library_json(json_path: &str) -> Result<()> {
    if is_migrated() {
        return Ok(());
    }

    let content =
        std::fs::read_to_string(json_path).context("无法读取 library.json，可能尚未创建")?;
    let j: serde_json::Value = serde_json::from_str(&content).context("library.json 格式错误")?;

    let conn = get().lock().unwrap();

    import_json(&conn, &j)
}

fn import_json(conn: &Connection, j: &serde_json::Value) -> Result<()> {
    // 使用事务确保原子性
    conn.execute("BEGIN", [])?;

    let migrate_result = (|| -> Result<()> {
        // ---- book_sources ----
        if let Some(sources) = j.get("sources").and_then(|v| v.as_array()) {
            for s in sources {
                let id = s["id"].as_str().unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                conn.execute(
                    "INSERT OR IGNORE INTO book_sources
                     (id, type, name, path, url, username, password, credential_ref, port,
                      refresh_token, client_id, client_secret, root_id, cookie, note, capability_label)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    params![
                        id,
                        s["type"].as_str().unwrap_or("local"),
                        s["name"].as_str().unwrap_or(""),
                        s["path"].as_str().unwrap_or(""),
                        s["url"].as_str(),
                        s["username"].as_str(),
                        s["password"].as_str(),
                        s["credentialRef"].as_str(),
                        s["port"].as_i64(),
                        s["refreshToken"].as_str(),
                        s["clientId"].as_str(),
                        s["clientSecret"].as_str(),
                        s["rootId"].as_str(),
                        s["cookie"].as_str(),
                        s["note"].as_str().unwrap_or(""),
                        s["capabilityLabel"].as_str().unwrap_or(""),
                    ],
                )?;
            }
        }

        // ---- read_records ----
        if let Some(records) = j.get("records").and_then(|v| v.as_object()) {
            for (key, r) in records {
                conn.execute(
                    "INSERT OR IGNORE INTO read_records
                     (key, source_id, source_type, path, title, last_page, read_count, last_read_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        key,
                        r["sourceId"].as_str().unwrap_or(""),
                        r["sourceType"].as_str().unwrap_or(""),
                        r["path"].as_str().unwrap_or(""),
                        r["title"].as_str().unwrap_or(""),
                        r["lastPage"].as_i64().unwrap_or(0),
                        r["readCount"].as_i64().unwrap_or(0),
                        r["lastReadAt"].as_i64().unwrap_or(0),
                    ],
                )?;
            }
        }

        // ---- book_metas ----
        if let Some(metas) = j.get("metas").and_then(|v| v.as_object()) {
            for (key, m) in metas {
                let rotations = m
                    .get("rotations")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "{}".to_string());
                conn.execute(
                    "INSERT OR IGNORE INTO book_metas
                     (key, cover_page, crop_x, crop_y, crop_w, crop_h,
                      author, genre, series, title, chinese_title, summary, comment, rotations)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                    params![
                        key,
                        m["coverPage"].as_i64().unwrap_or(0),
                        m["cropX"].as_f64(),
                        m["cropY"].as_f64(),
                        m["cropW"].as_f64(),
                        m["cropH"].as_f64(),
                        m["author"].as_str().unwrap_or(""),
                        m["genre"].as_str().unwrap_or(""),
                        m["series"].as_str().unwrap_or(""),
                        m["title"].as_str().unwrap_or(""),
                        m["chineseTitle"].as_str().unwrap_or(""),
                        m["summary"].as_str().unwrap_or(""),
                        m["comment"].as_str().unwrap_or(""),
                        rotations,
                    ],
                )?;
            }
        }

        // ---- tags ----
        if let Some(tags) = j.get("tags").and_then(|v| v.as_array()) {
            for t in tags {
                let id = t["id"].as_str().unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                conn.execute(
                    "INSERT OR IGNORE INTO tags (id, name, created_at) VALUES (?1, ?2, ?3)",
                    params![
                        id,
                        t["name"].as_str().unwrap_or(""),
                        t["createdAt"].as_i64().unwrap_or(0),
                    ],
                )?;
            }
        }

        // ---- book_tags ----
        if let Some(book_tags) = j.get("book_tags").and_then(|v| v.as_array()) {
            for bt in book_tags {
                let book_key = bt["bookKey"].as_str().unwrap_or("");
                let tag_id = bt["tagId"].as_str().unwrap_or("");
                if book_key.is_empty() || tag_id.is_empty() {
                    continue;
                }
                conn.execute(
                    "INSERT OR IGNORE INTO book_tags (book_key, tag_id) VALUES (?1, ?2)",
                    params![book_key, tag_id],
                )?;
            }
        }

        // ---- app_settings ----
        if let Some(settings) = j.get("settings").and_then(|v| v.as_object()) {
            for (key, val) in settings {
                let v_str = match val {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                conn.execute(
                    "INSERT OR IGNORE INTO app_settings (key, value) VALUES (?1, ?2)",
                    params![key, v_str],
                )?;
            }
        }

        // ---- 标记迁移完成 ----
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        conn.execute(
            "INSERT OR REPLACE INTO schema_version (version, migrated_at) VALUES (?1, ?2)",
            params![CURRENT_SCHEMA_VERSION, now],
        )?;

        Ok(())
    })();

    match migrate_result {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
            tracing::info!("library.json → SQLite 迁移完成");
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(e)
        }
    }
}

// ============================================================
// book_sources CRUD
// ============================================================

/// 书源 DTO。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BookSourceRow {
    pub id: String,
    pub r#type: String,
    pub name: String,
    pub path: String,
    pub url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub port: Option<i64>,
    pub host_key_fingerprint: Option<String>,
    pub host_key_endpoint: Option<String>,
    pub sftp_auth_method: Option<String>,
    pub refresh_token: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub root_id: Option<String>,
    pub cookie: Option<String>,
    pub credential_ref: Option<String>,
    pub note: String,
    pub capability_label: String,
    pub remote_only: bool,
    pub origin_device_id: Option<String>,
}

pub fn load_all_sources() -> Vec<BookSourceRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, type, name, path, url, username, password, port, refresh_token, client_id, client_secret, root_id, cookie, credential_ref, note, capability_label, remote_only, origin_device_id, host_key_fingerprint, host_key_endpoint, sftp_auth_method FROM book_sources")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(BookSourceRow {
            id: row.get(0)?,
            r#type: row.get(1)?,
            name: row.get(2)?,
            path: row.get(3)?,
            url: row.get(4)?,
            username: row.get(5)?,
            password: row.get(6)?,
            port: row.get(7)?,
            refresh_token: row.get(8)?,
            client_id: row.get(9)?,
            client_secret: row.get(10)?,
            root_id: row.get(11)?,
            cookie: row.get(12)?,
            credential_ref: row.get(13)?,
            note: row.get(14)?,
            capability_label: row.get(15)?,
            remote_only: row.get::<_, i64>(16)? != 0,
            origin_device_id: row.get(17)?,
            host_key_fingerprint: row.get(18)?,
            host_key_endpoint: row.get(19)?,
            sftp_auth_method: row.get(20)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

// ============================================================
// 书源 fingerprint（ADR-020：跨端稳定身份，不含账号）
// ============================================================

fn hex_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 规范化路径：统一 `/` 分隔符、去尾部斜杠；Windows 盘符小写
/// （"D:/Comics" 与 "d:/Comics" 视为同一路径；其余大小写保持，路径依平台敏感）。
fn normalize_path(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    while s.ends_with('/') {
        s.pop();
    }
    if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_uppercase() {
        s.replace_range(0..1, &s[0..1].to_ascii_lowercase());
    }
    s
}

/// Normalize a comic asset path for metadata/tag identity. This mirrors Dart
/// `normalizeComicPath`: archive aliases represent the same book, while EPUB,
/// PDF and other non-archive extensions remain distinct.
pub fn normalize_book_key_path(path: &str) -> String {
    let normalized = normalize_path(path);
    let lower = normalized.to_ascii_lowercase();
    for ext in [
        ".cbz", ".zip", ".cbr", ".rar", ".cb7", ".7z", ".cbt", ".tar",
    ] {
        if lower.ends_with(ext) {
            return normalized[..normalized.len() - ext.len()].to_string();
        }
    }
    if lower.ends_with(".azw3") {
        return format!("{}.mobi", &normalized[..normalized.len() - 5]);
    }
    if lower.ends_with(".azw") {
        return format!("{}.mobi", &normalized[..normalized.len() - 4]);
    }
    normalized
}

pub fn book_key_of(source_type: &str, source_id: &str, path: &str) -> String {
    format!(
        "{source_type}|{source_id}|{}",
        normalize_book_key_path(path)
    )
}

/// Stable physical identity for one persisted catalog asset. Unlike
/// `book_key_of`, this key never removes archive extensions and is based on
/// the catalog row id, so two real files that share a logical stem remain
/// independently addressable.
pub fn asset_key_of(source_type: &str, source_id: &str, library_index_id: &str) -> String {
    format!("asset|{source_type}|{source_id}|{library_index_id}")
}

/// 规范化 URL endpoint：去 scheme、host 小写、路径去尾部斜杠并剥离 query/fragment
/// （query/fragment 与资源身份无关，避免 URL 签名参数导致同源变不同源）。
fn normalize_url_endpoint(url: &str) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    let rest = u.split_once("://").map(|(_, r)| r).unwrap_or(u);
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // 剥离 userinfo（https://user:pass@host/...），host 小写——账号不进身份。
    let authority = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority)
        .to_lowercase();
    let path = path
        .split(['?', '#'])
        .next()
        .map(normalize_path)
        .unwrap_or_default();
    if path.is_empty() {
        authority
    } else {
        format!("{authority}{path}")
    }
}

/// 计算书源 fingerprint：`sha256(type + "://" + endpoint + "/" + root)`。
///
/// 规则（ADR-020，不含用户名/账号——同库不同账号 = 同一个源、不同凭据）：
/// - `local`   → endpoint = 规范化本地路径
/// - `smb`     → endpoint = 规范化 UNC（server/share）
/// - `webdav`/`sftp` → endpoint = 规范化 URL（host + base），root = 规范化初始路径
/// - `baidu`   → root = 规范化根目录路径
/// - `115`/`quark` → root = root_id
pub fn compute_source_fingerprint(
    r#type: &str,
    url: Option<&str>,
    path: &str,
    root_id: Option<&str>,
) -> String {
    compute_source_fingerprint_with_port(r#type, url, path, root_id, None)
}

/// Port-aware source fingerprint. The legacy helper above remains for callers
/// whose identity does not include a separately persisted port.
pub fn compute_source_fingerprint_with_port(
    r#type: &str,
    url: Option<&str>,
    path: &str,
    root_id: Option<&str>,
    port: Option<i64>,
) -> String {
    let (endpoint, root) = match r#type {
        "webdav" | "sftp" => (
            normalize_url_endpoint(url.unwrap_or_default()),
            normalize_path(path),
        ),
        "smb" => {
            let server = url.unwrap_or_default().trim();
            let identity_path = if server.is_empty() {
                // Preserve the original UNC-only fingerprint input. Existing
                // rows may have durable identity references under this hash.
                normalize_path(path).trim_start_matches('/').to_string()
            } else {
                let port = port.unwrap_or(445);
                let host_authority = if server.contains(':') && !server.starts_with('[') {
                    format!("[{server}]")
                } else {
                    server.to_string()
                };
                let authority = if port == 445 {
                    host_authority
                } else {
                    format!("{host_authority}:{port}")
                };
                format!("{authority}/{}", path.trim_start_matches(['/', '\\']))
            };
            (normalize_path(&identity_path), String::new())
        }
        "local" => (normalize_path(path), String::new()),
        "baidu" => (String::new(), normalize_path(path)),
        "115" | "quark" => (
            String::new(),
            root_id.unwrap_or_default().trim().to_string(),
        ),
        "139" => {
            let root = root_id.unwrap_or_default().trim();
            (
                String::new(),
                if root.is_empty() {
                    "/".to_string()
                } else {
                    root.to_string()
                },
            )
        }
        _ => (String::new(), normalize_path(path)),
    };
    let mut h = Sha256::new();
    h.update(r#type.as_bytes());
    h.update(b"://");
    h.update(endpoint.as_bytes());
    h.update(b"/");
    h.update(root.as_bytes());
    hex_encode(&h.finalize())
}

/// 存量回填：为 fingerprint 为空的存量书源计算并写入（幂等，每次打开执行）。
/// ADR-020 约束 1.4：新增书源一律非空，此处只兜底旧数据。
pub(crate) fn backfill_source_fingerprints(conn: &Connection) -> Result<()> {
    let rows: Vec<(
        String,
        String,
        Option<String>,
        String,
        Option<String>,
        Option<i64>,
    )> = conn
        .prepare(
            "SELECT id, type, url, path, root_id, port FROM book_sources
             WHERE fingerprint IS NULL OR fingerprint = ''",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .filter_map(|r| r.ok())
        .collect();
    for (id, r#type, url, path, root_id, port) in rows {
        let fp = compute_source_fingerprint_with_port(
            &r#type,
            url.as_deref(),
            &path,
            root_id.as_deref(),
            port,
        );
        if !fp.is_empty() {
            conn.execute(
                "UPDATE book_sources SET fingerprint = ?1 WHERE id = ?2",
                params![fp, id],
            )?;
        }
    }
    Ok(())
}

/// 唯一性检查：返回重复 fingerprint → 书源 id 列表（同源被重复添加）。
/// 不自动合并（避免破坏性操作）；匹配仍按 updated_at 取最新（`find_source_id_by_fingerprint_on`）。
pub fn find_fingerprint_duplicates(conn: &Connection) -> Vec<(String, Vec<String>)> {
    let mut stmt = match conn.prepare(
        "SELECT fingerprint, GROUP_CONCAT(id, ',') FROM book_sources
         WHERE deleted = 0 AND fingerprint IS NOT NULL AND fingerprint != ''
         GROUP BY fingerprint HAVING COUNT(*) > 1",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let rows = stmt.query_map([], |r| {
        let fp: String = r.get(0)?;
        let ids: String = r.get(1)?;
        Ok((fp, ids.split(',').map(|s| s.to_string()).collect()))
    });
    rows.map(|iter| iter.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

fn smb_identity_coordinates(
    url: Option<&str>,
    path: &str,
    port: Option<i64>,
) -> Option<(String, i64, String)> {
    let port = port.unwrap_or(445);
    let server = url.map(str::trim).filter(|server| !server.is_empty());
    if let Some(server) = server {
        return Some((
            server.to_string(),
            port,
            normalize_path(path.trim_start_matches(['/', '\\'])),
        ));
    }

    let normalized = path.replace('\\', "/");
    let mut segments: Vec<&str> = normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() >= 2 && segments[0] == "?" && segments[1].eq_ignore_ascii_case("UNC") {
        segments.drain(..2);
    }
    if segments.len() < 2 {
        return None;
    }
    let server = segments[0].to_string();
    let share_path = segments[1..].join("/");
    Some((server, port, normalize_path(&share_path)))
}

fn same_smb_identity(
    left: Option<(String, i64, String)>,
    right: Option<(String, i64, String)>,
) -> bool {
    match (left, right) {
        (
            Some((left_server, left_port, left_path)),
            Some((right_server, right_port, right_path)),
        ) => {
            left_server.eq_ignore_ascii_case(&right_server)
                && left_port == right_port
                && left_path == right_path
        }
        _ => false,
    }
}

fn extended_unc_fingerprint_for_smb_source(
    url: Option<&str>,
    path: &str,
    port: Option<i64>,
) -> Option<String> {
    let (server, source_port, share_path) = smb_identity_coordinates(url, path, port)?;
    if source_port != 445 || share_path.is_empty() {
        return None;
    }
    let unc_path = format!(r"\\?\UNC\{}\{}", server, share_path.replace('/', "\\"));
    Some(compute_source_fingerprint("smb", None, &unc_path, None))
}

fn upsert_source_on(conn: &Connection, s: &BookSourceRow) -> Result<()> {
    // ADR-020 约束 1.4：fingerprint 由身份字段派生，任何新增/编辑都不允许为 NULL。
    let tx = conn.unchecked_transaction()?;
    let computed_fingerprint = compute_source_fingerprint_with_port(
        &s.r#type,
        s.url.as_deref(),
        &s.path,
        s.root_id.as_deref(),
        s.port,
    );
    let prior_identity: Option<(String, Option<String>, String, Option<i64>, String)> = tx
        .query_row(
            "SELECT type, url, path, port, fingerprint FROM book_sources WHERE id=?1",
            params![s.id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let fp = match prior_identity {
        Some((prior_type, prior_url, prior_path, prior_port, prior_fingerprint))
            if prior_type == "smb"
                && s.r#type == "smb"
                && same_smb_identity(
                    smb_identity_coordinates(prior_url.as_deref(), &prior_path, prior_port),
                    smb_identity_coordinates(s.url.as_deref(), &s.path, s.port),
                )
                && extended_unc_fingerprint_for_smb_source(s.url.as_deref(), &s.path, s.port)
                    .as_deref()
                    == Some(prior_fingerprint.as_str()) =>
        {
            prior_fingerprint
        }
        _ => computed_fingerprint,
    };
    // 只有来源身份/根路径变化才失效扫描基线；cookie/password/refresh_token
    // 等凭据轮换或回写不应把大库强制降级为 full（凭据由 session epoch 重绑处理）。
    let connection_changed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM book_sources WHERE id=?1 AND (
           type IS NOT ?2 OR path IS NOT ?3 OR url IS NOT ?4 OR username IS NOT ?5 OR
           port IS NOT ?6 OR root_id IS NOT ?7))",
        params![
            s.id,
            s.r#type,
            s.path,
            s.url,
            s.username,
            s.port,
            s.root_id,
        ],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO book_sources
         (id, type, name, path, url, username, password, port, refresh_token, client_id, client_secret, root_id, cookie, credential_ref, host_key_fingerprint, host_key_endpoint, sftp_auth_method, note, capability_label, fingerprint, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
         ON CONFLICT(id) DO UPDATE SET
            type=excluded.type, name=excluded.name, path=excluded.path, url=excluded.url,
            username=excluded.username, password=excluded.password, port=excluded.port,
            refresh_token=excluded.refresh_token, client_id=excluded.client_id,
             client_secret=excluded.client_secret, root_id=excluded.root_id, cookie=excluded.cookie,
            credential_ref=excluded.credential_ref,
            host_key_fingerprint=CASE WHEN excluded.type = 'sftp' THEN COALESCE(excluded.host_key_fingerprint, book_sources.host_key_fingerprint) ELSE NULL END,
            host_key_endpoint=CASE WHEN excluded.type = 'sftp' THEN COALESCE(excluded.host_key_endpoint, book_sources.host_key_endpoint) ELSE NULL END,
            sftp_auth_method=CASE WHEN excluded.type = 'sftp' THEN COALESCE(excluded.sftp_auth_method, book_sources.sftp_auth_method) ELSE NULL END,
            note=excluded.note, capability_label=excluded.capability_label,
            fingerprint=excluded.fingerprint, updated_at=excluded.updated_at",
        params![
            s.id,
            s.r#type,
            s.name,
            s.path,
            s.url,
            s.username,
            s.password,
            s.port,
            s.refresh_token,
            s.client_id,
            s.client_secret,
            s.root_id,
            s.cookie,
            s.credential_ref,
            s.host_key_fingerprint,
            s.host_key_endpoint,
            s.sftp_auth_method,
            s.note,
            s.capability_label,
            fp,
            now_ms(),
        ],
    )?;
    if connection_changed {
        crate::remote_scan::persistence::invalidate_source_proof_on(&tx, &s.id)?;
    }
    Ok(tx.commit()?)
}

pub fn upsert_source(s: &BookSourceRow) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_source_on(&conn, s)
}

/// Remove all user-facing state for one logical book after its last physical
/// catalog asset disappears. This is deliberately local and transactional;
/// it does not inspect a source adapter or touch comic bytes.
fn delete_book_data_on(conn: &Connection, book_key: &str) -> Result<()> {
    let record_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM read_records WHERE key = ?1)",
            params![book_key],
            |r| r.get(0),
        )
        .unwrap_or(false);
    conn.execute("DELETE FROM read_records WHERE key = ?1", params![book_key])?;
    if record_exists {
        upsert_tombstone_on(conn, "records", book_key)?;
    }

    let meta_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM book_metas WHERE key = ?1)",
            params![book_key],
            |r| r.get(0),
        )
        .unwrap_or(false);
    conn.execute("DELETE FROM book_metas WHERE key = ?1", params![book_key])?;
    if meta_exists {
        upsert_tombstone_on(conn, "metas", book_key)?;
    }

    let tag_ids: Vec<String> = conn
        .prepare("SELECT tag_id FROM book_tags WHERE book_key = ?1")?
        .query_map(params![book_key], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    conn.execute(
        "DELETE FROM book_tags WHERE book_key = ?1",
        params![book_key],
    )?;
    for tag_id in tag_ids {
        upsert_tombstone_on(conn, "book_tags", &format!("{book_key}|{tag_id}"))?;
        let still_used: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM book_tags WHERE tag_id = ?1 AND deleted = 0)",
                params![tag_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !still_used {
            conn.execute("DELETE FROM tags WHERE id = ?1", params![tag_id])?;
            upsert_tombstone_on(conn, "tags", &tag_id)?;
        }
    }

    conn.execute(
        "DELETE FROM ai_tasks WHERE book_key = ?1",
        params![book_key],
    )?;
    Ok(())
}

/// Remove physical-asset scoped scrape state and, when no live alias remains,
/// remove the logical metadata/read/tag state as well.
pub(crate) fn cleanup_deleted_asset_on(
    conn: &Connection,
    source_type: &str,
    source_id: &str,
    index_id: &str,
    path: &str,
) -> Result<()> {
    let asset_key = asset_key_of(source_type, source_id, index_id);
    let book_key = book_key_of(source_type, source_id, path);
    conn.execute(
        "DELETE FROM scrape_proposals
         WHERE asset_key = ?1 OR (book_key = ?2 AND source_id = ?3 AND path = ?4)",
        params![asset_key, book_key, source_id, path],
    )?;
    conn.execute(
        "DELETE FROM scrape_queue
         WHERE asset_key = ?1 OR (book_key = ?2 AND source_id = ?3 AND path = ?4)",
        params![asset_key, book_key, source_id, path],
    )?;
    conn.execute(
        "DELETE FROM scrape_materializations
         WHERE asset_key = ?1",
        params![asset_key],
    )?;

    let live_alias: bool = conn
        .prepare(
            "SELECT path FROM library_index
             WHERE source_id = ?1 AND deleted = 0
               AND entry_type IN ('file', 'dir')",
        )?
        .query_map(params![source_id], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .any(|candidate| book_key_of(source_type, source_id, &candidate) == book_key);
    if !live_alias {
        // A logical book may have both .zip and .cbz (or other archive)
        // aliases. Keep materialization history while another alias is live;
        // once the final alias disappears, clear the remaining legacy/history
        // rows together with the canonical metadata and tags.
        conn.execute(
            "DELETE FROM scrape_materializations WHERE book_key = ?1",
            params![book_key],
        )?;
        delete_book_data_on(conn, &book_key)?;
    }
    Ok(())
}

/// Resolve a library-index tombstone to its source type/path and run the
/// asset cleanup. Kept behind the DB layer so sync and local catalog refresh
/// use exactly the same deletion semantics.
pub(crate) fn cleanup_deleted_index_entry_on(conn: &Connection, index_id: &str) -> Result<()> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT li.source_id, s.type, li.path
             FROM library_index li
             JOIN book_sources s ON s.id = li.source_id
             WHERE li.id = ?1",
            params![index_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((source_id, source_type, path)) = row {
        cleanup_deleted_asset_on(conn, &source_type, &source_id, index_id, &path)?;
    }
    Ok(())
}

pub(crate) fn delete_source_on(conn: &Connection, id: &str) -> Result<()> {
    let source_type: Option<String> = conn
        .query_row(
            "SELECT type FROM book_sources WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(source_type) = source_type.as_deref() {
        let prefix = format!("{source_type}|{id}|");
        let mut keys = std::collections::HashSet::new();
        for (table, key_column) in [
            ("read_records", "key"),
            ("book_metas", "key"),
            ("book_tags", "book_key"),
        ] {
            let sql =
                format!("SELECT DISTINCT {key_column} FROM {table} WHERE {key_column} LIKE ?1");
            for key in conn
                .prepare(&sql)?
                .query_map(params![format!("{prefix}%")], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
            {
                keys.insert(key);
            }
        }
        for key in keys {
            delete_book_data_on(conn, &key)?;
        }
        conn.execute(
            "DELETE FROM scrape_proposals WHERE source_id = ?1",
            params![id],
        )?;
        conn.execute("DELETE FROM scrape_queue WHERE source_id = ?1", params![id])?;
        conn.execute(
            "DELETE FROM scrape_materializations WHERE book_key LIKE ?1",
            params![format!("{prefix}%")],
        )?;
        conn.execute(
            "DELETE FROM catalog_revisions WHERE scope = ?1",
            params![format!("source:{id}")],
        )?;
    }

    // Mark every index row deleted before cleanup so archive aliases cannot
    // keep logical metadata alive while the source itself is being removed.
    let index_ids: Vec<String> = conn
        .prepare("SELECT id FROM library_index WHERE source_id = ?1")?
        .query_map(params![id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    conn.execute(
        "UPDATE library_index SET deleted = 1, updated_at = ?2 WHERE source_id = ?1",
        params![id, now_ms()],
    )?;
    for index_id in &index_ids {
        cleanup_deleted_index_entry_on(conn, index_id)?;
    }
    conn.execute("DELETE FROM source_alias WHERE source_id = ?1", params![id])?;
    conn.execute(
        "DELETE FROM library_index WHERE source_id = ?1",
        params![id],
    )?;
    conn.execute(
        "DELETE FROM source_snapshot WHERE source_id = ?1",
        params![id],
    )?;
    // 远程扫描/封面行必须一起删。历史实现不碰 `remote_*`（18 张表），
    // 已删源会留残行并继续出现在扫描类视图里（第 56 轮实测：三个测试源在 10 张表里
    // 留了 40+ 行，其中 `remote_scan_state.status` 还是 `interrupted`）。
    let remote_prefix = format!("{}|{}|", source_type.unwrap_or_default(), id);
    let _ =
        crate::remote_scan::persistence::delete_remote_rows_for_source_on(conn, id, &remote_prefix);
    conn.execute("DELETE FROM book_sources WHERE id = ?1", params![id])?;
    upsert_tombstone_on(&conn, "sources", id)?;
    Ok(())
}

pub fn delete_source(id: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    delete_source_on(&conn, id)
}

// ============================================================
// read_records CRUD
// ============================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReadRecordRow {
    pub key: String,
    pub source_id: String,
    pub source_type: String,
    pub path: String,
    pub title: String,
    pub last_page: i32,
    pub read_count: i32,
    pub last_read_at: i64,
}

pub fn load_all_records() -> Vec<ReadRecordRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT key, source_id, source_type, path, title, last_page, read_count, last_read_at
             FROM read_records",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok(ReadRecordRow {
            key: row.get(0)?,
            source_id: row.get(1)?,
            source_type: row.get(2)?,
            path: row.get(3)?,
            title: row.get(4)?,
            last_page: row.get(5)?,
            read_count: row.get(6)?,
            last_read_at: row.get(7)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

fn upsert_record_on(conn: &Connection, r: &ReadRecordRow) -> Result<()> {
    conn.execute(
        "INSERT INTO read_records
         (key, source_id, source_type, path, title, last_page, read_count, last_read_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(key) DO UPDATE SET
            source_id=excluded.source_id, source_type=excluded.source_type,
            path=excluded.path, title=excluded.title, last_page=excluded.last_page,
            read_count=excluded.read_count, last_read_at=excluded.last_read_at,
            updated_at=excluded.updated_at",
        params![
            r.key,
            r.source_id,
            r.source_type,
            r.path,
            r.title,
            r.last_page,
            r.read_count,
            r.last_read_at,
            now_ms(),
        ],
    )?;
    Ok(())
}

pub fn upsert_record(r: &ReadRecordRow) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_record_on(&conn, r)
}

pub fn delete_record(key: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    delete_record_on(&conn, key)
}

fn atomic_db_change<T>(conn: &Connection, op: impl FnOnce() -> Result<T>) -> Result<T> {
    conn.execute("BEGIN", [])?;
    match op() {
        Ok(value) => {
            conn.execute("COMMIT", [])?;
            Ok(value)
        }
        Err(error) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(error)
        }
    }
}

fn delete_record_on(conn: &Connection, key: &str) -> Result<()> {
    atomic_db_change(conn, || {
        conn.execute("DELETE FROM read_records WHERE key = ?1", params![key])?;
        upsert_tombstone_on(conn, "records", key)?;
        Ok(())
    })
}

/// 清空阅读统计：所有（未删除）记录阅读次数归零，保留记录行（最近阅读列表与
/// 每本书的阅读进度不变）。供「清空全部缓存 → 仅清空阅读统计」使用。
pub(crate) fn reset_all_read_counts_on(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE read_records SET read_count = 0, updated_at = ?1 WHERE deleted = 0",
        params![now_ms()],
    )?;
    Ok(())
}

pub fn reset_all_read_counts() -> Result<()> {
    let conn = get().lock().unwrap();
    reset_all_read_counts_on(&conn)
}

pub fn delete_records_by_source_prefix(prefix: &str) -> Result<u32> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT key FROM read_records WHERE key LIKE ?1")
        .unwrap();
    let keys: Vec<String> = stmt
        .query_map([format!("{prefix}%")], |r| r.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    let n = conn.execute(
        "DELETE FROM read_records WHERE key LIKE ?1",
        params![format!("{prefix}%")],
    )?;
    for k in &keys {
        upsert_tombstone_on(&conn, "records", k)?;
    }
    Ok(n as u32)
}

// ============================================================
// book_metas CRUD
// ============================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BookMetaRow {
    pub key: String,
    pub cover_page: i32,
    pub crop_x: Option<f64>,
    pub crop_y: Option<f64>,
    pub crop_w: Option<f64>,
    pub crop_h: Option<f64>,
    pub author: String,
    pub genre: String,
    pub series: String,
    pub title: String,
    pub chinese_title: String,
    pub summary: String,
    pub comment: String,
    pub rotations: String,
    /// 卷（M8 `semantic.volume`，物化落库）。
    pub volume: String,
    /// 话/章（M8 `semantic.chapter`，物化落库）。
    pub chapter: String,
}

pub(crate) fn load_meta_on(conn: &Connection, key: &str) -> Option<BookMetaRow> {
    conn.query_row(
        "SELECT key, cover_page, crop_x, crop_y, crop_w, crop_h,
                author, genre, series, title, chinese_title, summary, comment, rotations,
                volume, chapter
         FROM book_metas WHERE key = ?1 AND deleted = 0",
        params![key],
        |row| {
            Ok(BookMetaRow {
                key: row.get(0)?,
                cover_page: row.get(1)?,
                crop_x: row.get(2)?,
                crop_y: row.get(3)?,
                crop_w: row.get(4)?,
                crop_h: row.get(5)?,
                author: row.get(6)?,
                genre: row.get(7)?,
                series: row.get(8)?,
                title: row.get(9)?,
                chinese_title: row.get(10)?,
                summary: row.get(11)?,
                comment: row.get(12)?,
                rotations: row.get(13)?,
                volume: row.get(14)?,
                chapter: row.get(15)?,
            })
        },
    )
    .ok()
}

pub fn load_all_metas() -> Vec<BookMetaRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT key, cover_page, crop_x, crop_y, crop_w, crop_h,
                    author, genre, series, title, chinese_title, summary, comment,
                    rotations, volume, chapter
             FROM book_metas",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok(BookMetaRow {
            key: row.get(0)?,
            cover_page: row.get(1)?,
            crop_x: row.get(2)?,
            crop_y: row.get(3)?,
            crop_w: row.get(4)?,
            crop_h: row.get(5)?,
            author: row.get(6)?,
            genre: row.get(7)?,
            series: row.get(8)?,
            title: row.get(9)?,
            chinese_title: row.get(10)?,
            summary: row.get(11)?,
            comment: row.get(12)?,
            rotations: row.get(13)?,
            volume: row.get(14)?,
            chapter: row.get(15)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub(crate) fn upsert_meta_on(conn: &Connection, m: &BookMetaRow) -> Result<()> {
    conn.execute(
        "INSERT INTO book_metas
         (key, cover_page, crop_x, crop_y, crop_w, crop_h,
          author, genre, series, title, chinese_title, summary, comment, rotations, updated_at,
          volume, chapter)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(key) DO UPDATE SET
            cover_page=excluded.cover_page, crop_x=excluded.crop_x, crop_y=excluded.crop_y,
            crop_w=excluded.crop_w, crop_h=excluded.crop_h, author=excluded.author,
            genre=excluded.genre, series=excluded.series, title=excluded.title,
            chinese_title=excluded.chinese_title, summary=excluded.summary,
            comment=excluded.comment, rotations=excluded.rotations,
            -- 空值不覆盖：Dart 侧模型若尚未携带 volume/chapter，保存元数据时不能把已落库的卷/话清空
            volume=CASE WHEN excluded.volume = '' THEN book_metas.volume ELSE excluded.volume END,
            chapter=CASE WHEN excluded.chapter = '' THEN book_metas.chapter ELSE excluded.chapter END,
            deleted=0,
            updated_at=excluded.updated_at",
        params![
            m.key,
            m.cover_page,
            m.crop_x,
            m.crop_y,
            m.crop_w,
            m.crop_h,
            m.author,
            m.genre,
            m.series,
            m.title,
            m.chinese_title,
            m.summary,
            m.comment,
            m.rotations,
            now_ms(),
            m.volume,
            m.chapter,
        ],
    )?;
    // 本地复活（物化重建元数据行、Dart 保存元数据）同样让旧墓碑失效。
    clear_tombstone_if_not_newer_on(conn, "metas", &m.key, now_ms())?;
    Ok(())
}

pub fn upsert_meta(m: &BookMetaRow) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_meta_on(&conn, m)
}

pub fn delete_meta(key: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    delete_meta_on(&conn, key)
}

fn delete_meta_on(conn: &Connection, key: &str) -> Result<()> {
    atomic_db_change(conn, || {
        conn.execute("DELETE FROM book_metas WHERE key = ?1", params![key])?;
        upsert_tombstone_on(conn, "metas", key)?;
        Ok(())
    })
}

pub fn delete_metas_by_source_prefix(prefix: &str) -> Result<u32> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT key FROM book_metas WHERE key LIKE ?1")
        .unwrap();
    let keys: Vec<String> = stmt
        .query_map([format!("{prefix}%")], |r| r.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    let n = conn.execute(
        "DELETE FROM book_metas WHERE key LIKE ?1",
        params![format!("{prefix}%")],
    )?;
    for k in &keys {
        upsert_tombstone_on(&conn, "metas", k)?;
    }
    Ok(n as u32)
}

// ============================================================
// tags CRUD（ADR-017：独立标签实体）
// ============================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TagRow {
    pub id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BookTagRow {
    pub book_key: String,
    pub tag_id: String,
}

pub fn load_all_tags() -> Vec<TagRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, name, created_at FROM tags ORDER BY name")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(TagRow {
            id: row.get(0)?,
            name: row.get(1)?,
            created_at: row.get(2)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

fn load_all_book_tags_on(conn: &Connection) -> Vec<BookTagRow> {
    let mut stmt = conn
        .prepare("SELECT book_key, tag_id FROM book_tags WHERE deleted = 0")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(BookTagRow {
            book_key: row.get(0)?,
            tag_id: row.get(1)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

/// 确保标签存在（幂等），返回标签行。
/// 若标签已存在则直接返回；否则创建并返回。
pub fn ensure_tag(name: &str) -> Result<TagRow> {
    let conn = get().lock().unwrap();
    ensure_tag_on(&conn, name)
}

fn ensure_tag_on(conn: &Connection, name: &str) -> Result<TagRow> {
    let id = tag_id(name);

    // 先查是否存在
    let existing: Option<TagRow> = conn
        .query_row(
            "SELECT id, name, created_at FROM tags WHERE id = ?1",
            params![id],
            |row| {
                Ok(TagRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                })
            },
        )
        .ok();

    if let Some(tag) = existing {
        return Ok(tag);
    }

    // 兼容旧数据：同 name 的旧 hash ID 行存在时，原地迁移到新 ID 再返回。
    let by_name: Option<TagRow> = conn
        .query_row(
            "SELECT id, name, created_at FROM tags WHERE name = ?1",
            params![name],
            |row| {
                Ok(TagRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                })
            },
        )
        .ok();
    if let Some(tag) = by_name {
        if tag.id != id {
            conn.execute(
                "UPDATE tags SET id = ?1, name = ?2, created_at = ?3 WHERE id = ?4",
                params![id, name, tag.created_at, tag.id],
            )?;
            conn.execute(
                "UPDATE OR IGNORE book_tags SET tag_id = ?1 WHERE tag_id = ?2",
                params![id, tag.id],
            )?;
            return Ok(TagRow {
                id,
                name: name.to_string(),
                created_at: tag.created_at,
            });
        }
        return Ok(tag);
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    conn.execute(
        "INSERT INTO tags (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, name, now, now],
    )?;
    Ok(TagRow {
        id,
        name: name.to_string(),
        created_at: now,
    })
}

/// 重命名标签（同时更新所有关联 — 通过 UPDATE tag_id 实现）。
/// 旧名不存在时静默返回。
pub fn rename_tag(old_name: &str, new_name: &str) -> Result<()> {
    if old_name == new_name || new_name.is_empty() {
        return Ok(());
    }
    let conn = get().lock().unwrap();
    let old_id = tag_id(old_name);
    let new_id = tag_id(new_name);

    // 检查旧标签是否存在
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM tags WHERE id = ?1",
            params![old_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false);

    if !exists {
        return Ok(());
    }

    // 事务内完成：创建新标签 → 迁移关联 → 删除旧标签
    conn.execute("BEGIN", [])?;
    let result = (|| -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        // 创建新标签（或忽略已存在）
        conn.execute(
            "INSERT OR IGNORE INTO tags (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![new_id, new_name, now, now],
        )?;
        // 墓碑：旧标签与其关联（先于迁移捕获，传播删除）
        let mut stmt = conn
            .prepare("SELECT book_key FROM book_tags WHERE tag_id = ?1")
            .unwrap();
        let old_links: Vec<String> = stmt
            .query_map([&old_id], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        for bk in &old_links {
            upsert_tombstone_on(&conn, "book_tags", &format!("{bk}|{old_id}"))?;
        }
        // 迁移所有 book_tags 关联到新 id
        conn.execute(
            "UPDATE OR IGNORE book_tags SET tag_id = ?1 WHERE tag_id = ?2",
            params![new_id, old_id],
        )?;
        // 清理可能残留的旧关联
        conn.execute("DELETE FROM book_tags WHERE tag_id = ?1", params![old_id])?;
        // 删除旧标签
        conn.execute("DELETE FROM tags WHERE id = ?1", params![old_id])?;
        upsert_tombstone_on(&conn, "tags", &old_id)?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK", []);
            return Err(e);
        }
    }
    Ok(())
}

/// 删除标签及其所有关联。
pub fn delete_tag(name: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    delete_tag_on(&conn, name)
}

fn delete_tag_on(conn: &Connection, name: &str) -> Result<()> {
    atomic_db_change(conn, || {
        let id = tag_id(name);
        let mut stmt = conn.prepare("SELECT book_key FROM book_tags WHERE tag_id = ?1")?;
        let links: Vec<String> = stmt
            .query_map([&id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        conn.execute("DELETE FROM book_tags WHERE tag_id = ?1", params![id])?;
        conn.execute("DELETE FROM tags WHERE id = ?1", params![id])?;
        for bk in &links {
            upsert_tombstone_on(conn, "book_tags", &format!("{bk}|{id}"))?;
        }
        upsert_tombstone_on(conn, "tags", &id)?;
        Ok(())
    })
}

/// 将标签关联到一本书（幂等）。
fn link_tag_on(conn: &Connection, book_key: &str, tag_id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO book_tags (book_key, tag_id, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(book_key, tag_id) DO UPDATE SET deleted=0, updated_at=excluded.updated_at",
        params![book_key, tag_id, now_ms()],
    )?;
    Ok(())
}

pub fn link_tag(book_key: &str, tag_name: &str) -> Result<()> {
    if tag_name.is_empty() {
        return Ok(());
    }
    let tag_id = ensure_tag(tag_name)?.id;
    let conn = get().lock().unwrap();
    link_tag_on(&conn, book_key, &tag_id)
}

/// 将标签从一本书移除。
pub fn unlink_tag(book_key: &str, tag_name: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    unlink_tag_on(&conn, book_key, tag_name)
}

fn unlink_tag_on(conn: &Connection, book_key: &str, tag_name: &str) -> Result<()> {
    atomic_db_change(conn, || {
        let id = tag_id(tag_name);
        conn.execute(
            "DELETE FROM book_tags WHERE book_key = ?1 AND tag_id = ?2",
            params![book_key, id],
        )?;
        upsert_tombstone_on(conn, "book_tags", &format!("{book_key}|{id}"))?;
        Ok(())
    })
}

/// 设置一本书的标签集（全量替换：先删后插）。
fn set_book_tags_on(conn: &Connection, book_key: &str, tag_names: &[String]) -> Result<()> {
    conn.execute("BEGIN", [])?;
    let result = (|| -> Result<()> {
        // 记录将被移除的关联（墓碑传播）
        let mut stmt = conn
            .prepare("SELECT tag_id FROM book_tags WHERE book_key = ?1")
            .unwrap();
        let removed: Vec<String> = stmt
            .query_map([book_key], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .filter(|tid| !tag_names.iter().any(|n| tag_id(n) == *tid))
            .collect();
        conn.execute(
            "DELETE FROM book_tags WHERE book_key = ?1",
            params![book_key],
        )?;
        for tid in &removed {
            upsert_tombstone_on(conn, "book_tags", &format!("{book_key}|{tid}"))?;
        }
        for name in tag_names {
            if name.is_empty() {
                continue;
            }
            // 确保标签存在
            let id = tag_id(name);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            conn.execute(
                "INSERT OR IGNORE INTO tags (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, name, now, now],
            )?;
            link_tag_on(conn, book_key, &id)?;
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK", []);
            return Err(e);
        }
    }
    Ok(())
}

pub fn set_book_tags(book_key: &str, tag_names: &[String]) -> Result<()> {
    let conn = get().lock().unwrap();
    set_book_tags_on(&conn, book_key, tag_names)
}

pub struct BatchTagWriteRow {
    pub book_key: String,
    pub tag_name: String,
    pub meta: Option<BookMetaRow>,
}

/// Persist one bounded batch of metadata edits and tag links atomically.
pub fn apply_batch_tag_writes(writes: &[BatchTagWriteRow]) -> Result<()> {
    let mut conn = get().lock().unwrap();
    let tx = conn.transaction()?;
    for write in writes {
        if let Some(meta) = &write.meta {
            upsert_meta_on(&tx, meta)?;
        }
        let tag = ensure_tag_on(&tx, &write.tag_name)?;
        link_tag_on(&tx, &write.book_key, &tag.id)?;
    }
    tx.commit()?;
    Ok(())
}

// ============================================================
// app_settings CRUD
// ============================================================

/// 设置条目 DTO。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SettingEntry {
    pub key: String,
    pub value: String,
}

pub fn load_all_settings() -> Vec<SettingEntry> {
    let conn = get().lock().unwrap();
    let mut stmt = conn.prepare("SELECT key, value FROM app_settings").unwrap();
    stmt.query_map([], |row| {
        Ok(SettingEntry {
            key: row.get(0)?,
            value: row.get(1)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

fn save_setting_on(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![key, value, now_ms()],
    )?;
    Ok(())
}

pub fn save_setting(key: &str, value: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    save_setting_on(&conn, key, value)
}

pub fn delete_setting(key: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    delete_setting_on(&conn, key)
}

fn delete_setting_on(conn: &Connection, key: &str) -> Result<()> {
    atomic_db_change(conn, || {
        conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
        upsert_tombstone_on(conn, "settings", key)?;
        Ok(())
    })
}

// ============================================================
// 同步支撑（P0：devices / sync_state / source_alias / stable_id）
// ============================================================

#[derive(Debug, Clone)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone)]
pub struct SourceAliasRow {
    pub source_id: String,
    pub fingerprint: String,
    pub device_id: String,
    pub updated_at: i64,
}

pub(crate) fn get_or_create_device_id_on(conn: &Connection) -> Result<String> {
    if let Some(id) = get_sync_state_on(conn, "device_id") {
        return Ok(id);
    }
    let id = uuid_v4();
    set_sync_state_on(conn, "device_id", &id)?;
    Ok(id)
}

/// 生成 UUID v4（ADR-026：设备身份永久稳定，禁止用主机名/MAC）。
fn uuid_v4() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut b = [0u8; 16];
    rng.fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant
    format!(
        "{}-{}-{}-{}-{}",
        hex_encode(&b[0..4]),
        hex_encode(&b[4..6]),
        hex_encode(&b[6..8]),
        hex_encode(&b[8..10]),
        hex_encode(&b[10..16])
    )
}

/// 获取（或生成并持久化）本机设备 ID，幂等。
pub fn get_or_create_device_id() -> Result<String> {
    let conn = get().lock().unwrap();
    get_or_create_device_id_on(&conn)
}

/// 注册/刷新一台设备（含本机）。
pub fn register_device(id: &str, name: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    register_device_on(&conn, id, name)
}

pub(crate) fn register_device_on(conn: &Connection, id: &str, name: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO devices (id, name, created_at, last_seen_at) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, last_seen_at=excluded.last_seen_at",
        params![id, name, now_ms()],
    )?;
    Ok(())
}

pub fn list_devices() -> Vec<DeviceRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, name, created_at, last_seen_at FROM devices ORDER BY created_at")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(DeviceRow {
            id: row.get(0)?,
            name: row.get(1)?,
            created_at: row.get(2)?,
            last_seen_at: row.get(3)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub(crate) fn get_sync_state_on(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM sync_state WHERE key = ?1",
        params![key],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

pub(crate) fn set_sync_state_on(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![key, value, now_ms()],
    )?;
    Ok(())
}

pub fn get_sync_state(key: &str) -> Option<String> {
    let conn = get().lock().unwrap();
    get_sync_state_on(&conn, key)
}

pub fn set_sync_state(key: &str, value: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    set_sync_state_on(&conn, key, value)
}

fn set_source_alias_on(
    conn: &Connection,
    source_id: &str,
    fingerprint: &str,
    device_id: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO source_alias (source_id, fingerprint, device_id, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(source_id) DO UPDATE SET fingerprint=excluded.fingerprint, device_id=excluded.device_id, updated_at=excluded.updated_at",
        params![source_id, fingerprint, device_id, now_ms()],
    )?;
    Ok(())
}

pub fn set_source_alias(source_id: &str, fingerprint: &str, device_id: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    set_source_alias_on(&conn, source_id, fingerprint, device_id)
}

fn get_source_alias_on(conn: &Connection, source_id: &str) -> Option<SourceAliasRow> {
    conn.query_row(
        "SELECT source_id, fingerprint, device_id, updated_at FROM source_alias WHERE source_id = ?1",
        params![source_id],
        |row| {
            Ok(SourceAliasRow {
                source_id: row.get(0)?,
                fingerprint: row.get(1)?,
                device_id: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .ok()
}

pub fn get_source_alias(source_id: &str) -> Option<SourceAliasRow> {
    let conn = get().lock().unwrap();
    get_source_alias_on(&conn, source_id)
}

pub fn load_source_aliases() -> Vec<SourceAliasRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT source_id, fingerprint, device_id, updated_at FROM source_alias")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(SourceAliasRow {
            source_id: row.get(0)?,
            fingerprint: row.get(1)?,
            device_id: row.get(2)?,
            updated_at: row.get(3)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

/// 写书源 fingerprint（跨端稳定标识，由 P1 计算后调用）。
pub fn set_source_fingerprint(id: &str, fingerprint: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute(
        "UPDATE book_sources SET fingerprint = ?1, updated_at = ?2 WHERE id = ?3",
        params![fingerprint, now_ms(), id],
    )?;
    Ok(())
}

/// 读取书源 fingerprint（无则 None）。
pub fn get_source_fingerprint(id: &str) -> Option<String> {
    let conn = get().lock().unwrap();
    conn.query_row(
        "SELECT fingerprint FROM book_sources WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .ok()
}

/// 写漫画元数据的稳定书 ID。
pub fn set_meta_stable_id(key: &str, stable_id: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute(
        "UPDATE book_metas SET stable_id = ?1, updated_at = ?2 WHERE key = ?3",
        params![stable_id, now_ms(), key],
    )?;
    Ok(())
}

/// 写阅读记录的稳定书 ID。
pub fn set_record_stable_id(key: &str, stable_id: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute(
        "UPDATE read_records SET stable_id = ?1, updated_at = ?2 WHERE key = ?3",
        params![stable_id, now_ms(), key],
    )?;
    Ok(())
}

// ============================================================
// P3：墓碑 / fingerprint 匹配
// ============================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TombstoneSyncRow {
    pub entity: String,
    pub key: String,
    pub updated_at: i64,
}

pub(crate) fn upsert_tombstone_on(conn: &Connection, entity: &str, key: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_tombstones (entity, key, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(entity, key) DO UPDATE SET updated_at=excluded.updated_at",
        params![entity, key, now_ms()],
    )?;
    Ok(())
}

/// 某实体里该 key 的**活行**时间戳（不存在或已软删则 `None`）。
///
/// 「活行」按全仓口径 = `deleted = 0` 的行（软删行不构成复活，不能拿它的时间去作废墓碑，
/// 否则 library_index 这类以软删为主的实体会把墓碑误判为过期）。
/// 表名/列名均为硬编码常量，无注入面（与 `merge_row_on` 同一约定）。
fn entity_live_timestamp(conn: &Connection, entity: &str, key: &str) -> Option<i64> {
    let lookup = |table: &str, key_col: &str| -> Option<i64> {
        conn.query_row(
            &format!("SELECT updated_at FROM {table} WHERE {key_col} = ?1 AND deleted = 0"),
            params![key],
            |r| r.get::<_, i64>(0),
        )
        .ok()
    };
    match entity {
        "sources" => lookup("book_sources", "id"),
        "records" => lookup("read_records", "key"),
        "metas" => lookup("book_metas", "key"),
        "tags" => lookup("tags", "id"),
        "settings" => lookup("app_settings", "key"),
        "library_index" => lookup("library_index", "id"),
        "book_tags" => key.rsplit_once('|').and_then(|(book_key, tag_id)| {
            conn.query_row(
                "SELECT updated_at FROM book_tags
                 WHERE book_key = ?1 AND tag_id = ?2 AND deleted = 0",
                params![book_key, tag_id],
                |r| r.get::<_, i64>(0),
            )
            .ok()
        }),
        _ => None,
    }
}

/// 墓碑失效判定：活行存在且不比墓碑旧 ⇒ 墓碑作废。
///
/// **墓碑随行复活而失效**（用户 2026-09-23 决策）。原来的实现让墓碑永久有效，
/// 于是"删过又回来"的书在下一次同步/整包恢复时会被旧墓碑再删一次
/// （实测：真实库恢复到全新库 1154 行 → 1055 行、章节 177 → 111）。
pub(crate) fn tombstone_is_stale(
    conn: &Connection,
    entity: &str,
    key: &str,
    tombstone_at: i64,
) -> bool {
    entity_live_timestamp(conn, entity, key).is_some_and(|live| live >= tombstone_at)
}

/// 删除某 key 的墓碑（复活后清理，避免它被继续导出/应用）。
pub(crate) fn delete_tombstone_on(conn: &Connection, entity: &str, key: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM sync_tombstones WHERE entity = ?1 AND key = ?2",
        params![entity, key],
    )?;
    Ok(())
}

/// 活行（重新）写入后调用：比它旧的墓碑立即失效。
pub(crate) fn clear_tombstone_if_not_newer_on(
    conn: &Connection,
    entity: &str,
    key: &str,
    live_updated_at: i64,
) -> Result<()> {
    conn.execute(
        "DELETE FROM sync_tombstones WHERE entity = ?1 AND key = ?2 AND updated_at <= ?3",
        params![entity, key, live_updated_at],
    )?;
    Ok(())
}

pub fn upsert_tombstone(entity: &str, key: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_tombstone_on(&conn, entity, key)
}

pub(crate) fn load_tombstones_for_sync_on(conn: &Connection, since: i64) -> Vec<TombstoneSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT entity, key, updated_at FROM sync_tombstones
             WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(TombstoneSyncRow {
            entity: row.get(0)?,
            key: row.get(1)?,
            updated_at: row.get(2)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    // 墓碑随行复活而失效：不但旧墓碑不得再删新行，也不该再被导出/应用。
    // 这里做**读时过滤**，因此历史库里遗留的过期墓碑（本轮改动之前写入、不会经过
    // `clear_tombstone_if_not_newer_on`）同样不会再危害对端与整包恢复。
    .filter(|row| !tombstone_is_stale(conn, &row.entity, &row.key, row.updated_at))
    .collect()
}

pub fn load_tombstones_for_sync(since: i64) -> Vec<TombstoneSyncRow> {
    let conn = get().lock().unwrap();
    load_tombstones_for_sync_on(&conn, since)
}

pub(crate) fn find_source_id_by_fingerprint_on(
    conn: &Connection,
    fingerprint: &str,
) -> Option<String> {
    conn.query_row(
        "SELECT id FROM book_sources WHERE fingerprint = ?1 AND deleted = 0 ORDER BY updated_at LIMIT 1",
        params![fingerprint],
        |r| r.get(0),
    )
    .ok()
}

/// 按 fingerprint 查找本机书源（id + type），同步层稳定身份 → 本地 key 映射用。
pub(crate) fn find_source_with_type_by_fingerprint_on(
    conn: &Connection,
    fingerprint: &str,
) -> Option<(String, String)> {
    conn.query_row(
        "SELECT id, type FROM book_sources
         WHERE fingerprint = ?1 AND deleted = 0 ORDER BY updated_at LIMIT 1",
        params![fingerprint],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

pub(crate) fn source_exists_on(conn: &Connection, id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM book_sources WHERE id = ?1",
        params![id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

// ============================================================
// 同步导出/导入（P1：标准包格式数据存取层）
// ============================================================

/// 书源同步行（不含 password / refresh_token / client_secret / cookie 敏感字段）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSyncRow {
    pub id: String,
    pub r#type: String,
    pub name: String,
    pub path: String,
    pub url: Option<String>,
    pub username: Option<String>,
    pub port: Option<i64>,
    pub note: String,
    pub capability_label: String,
    pub fingerprint: Option<String>,
    pub remote_only: bool,
    pub origin_device_id: Option<String>,
    pub root_id: Option<String>,
    pub client_id: Option<String>,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSyncRow {
    pub key: String,
    pub stable_id: Option<String>,
    pub source_id: String,
    pub source_type: String,
    pub path: String,
    pub title: String,
    pub last_page: i32,
    pub read_count: i32,
    pub last_read_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaSyncRow {
    pub key: String,
    pub stable_id: Option<String>,
    pub cover_page: i32,
    pub crop_x: Option<f64>,
    pub crop_y: Option<f64>,
    pub crop_w: Option<f64>,
    pub crop_h: Option<f64>,
    pub author: String,
    pub genre: String,
    pub series: String,
    pub title: String,
    pub chinese_title: String,
    pub summary: String,
    pub comment: String,
    pub rotations: String,
    /// 卷/话（M8 `semantic.volume` / `chapter`，物化落库）。
    ///
    /// `serde(default)` 是**向后兼容契约**：旧节点发来的同步载荷、以及本改动之前导出的
    /// `.rchpkg` 都不含这两个键，缺键必须仍能反序列化成空串（否则旧包直接导入失败）。
    #[serde(default)]
    pub volume: String,
    #[serde(default)]
    pub chapter: String,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagSyncRow {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookTagSyncRow {
    pub book_key: String,
    pub tag_id: String,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingSyncRow {
    pub key: String,
    pub value: String,
    pub updated_at: i64,
    pub deleted: bool,
}

pub(crate) fn load_sources_for_sync_on(conn: &Connection, since: i64) -> Vec<SourceSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT id, type, name, path, url, username, port, note, capability_label,
                    fingerprint, remote_only, origin_device_id, root_id, client_id,
                    updated_at, deleted
             FROM book_sources WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(SourceSyncRow {
            id: row.get(0)?,
            r#type: row.get(1)?,
            name: row.get(2)?,
            path: row.get(3)?,
            url: row.get(4)?,
            username: row.get(5)?,
            port: row.get(6)?,
            note: row.get(7)?,
            capability_label: row.get(8)?,
            fingerprint: row.get(9)?,
            remote_only: row.get::<_, i64>(10)? != 0,
            origin_device_id: row.get(11)?,
            root_id: row.get(12)?,
            client_id: row.get(13)?,
            updated_at: row.get(14)?,
            deleted: row.get::<_, i64>(15)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_sources_for_sync(since: i64) -> Vec<SourceSyncRow> {
    let conn = get().lock().unwrap();
    load_sources_for_sync_on(&conn, since)
}

// ============================================================
// Library Index / Source Snapshot（ADR-020/021：物理资产发现层）
// ============================================================

/// library_index 同步行（物理发现层：只含 path/size/mtime/cover_ref，无用户认知字段）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryIndexRow {
    pub id: String,
    pub source_id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub path: String,
    pub entry_type: String,
    /// Unified classification shared with remote scan; absent on legacy rows.
    #[serde(default)]
    pub asset_kind: Option<String>,
    pub size: Option<i64>,
    pub modified_at: Option<i64>,
    pub cover_path: Option<String>,
    /// 条目元数据哈希（sha256(path|name|type|size|mtime)），增量检测/同 path 判定用；
    /// 不是漫画内容哈希（ADR-020：不存内容 hash）。
    pub hash: Option<String>,
    pub updated_at: i64,
    pub deleted: bool,
}

/// 索引路径规范化（ADR-028 §12.4）：`\`→`/`、Windows 盘符小写、去尾斜杠（根 `/` 保留）。
/// 必须与 Dart `LibraryIndexService.libraryIndexId` 一致，保证两端 book_id/parent_id 相同。
pub fn normalize_index_path(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    while s.ends_with('/') && s.len() > 1 {
        s.pop();
    }
    if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_uppercase() {
        s.replace_range(0..1, &s[0..1].to_ascii_lowercase());
    }
    s
}

/// Sort key that reproduces `util::natural_cmp` for ASCII names as a SQL
/// BINARY comparison: digit/non-digit alternating segments, digits zero-padded
/// to 30 places inside a 0x01-prefixed chunk (so a digit run sorts before a
/// letter run, exactly like natural_cmp compares digits numerically against
/// digits only), text lowercased inside a 0x02-prefixed chunk.  Non-ASCII
/// text is lowercased and compared byte-wise (better than nothing; the
/// in-memory comparator remains the source of truth for legacy rows).
pub fn natural_sort_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut cur = String::new();
    let mut digit = false;
    fn flush(out: &mut String, cur: &mut String, digit: bool) {
        if cur.is_empty() {
            return;
        }
        if digit {
            let n = cur.parse::<u128>().unwrap_or(u128::MAX);
            out.push('\u{1}');
            out.push_str(&format!("#{n:030}"));
        } else {
            out.push('\u{2}');
            out.push_str(&cur.to_lowercase());
        }
        cur.clear();
    }
    for c in name.chars() {
        let d = c.is_ascii_digit();
        if d != digit && !cur.is_empty() {
            flush(&mut out, &mut cur, digit);
        }
        digit = d;
        cur.push(c);
    }
    flush(&mut out, &mut cur, digit);
    out
}

/// 稳定条目 id：`sha256(fingerprint + "|" + normalize_index_path(path))`，跨设备一致。
pub fn library_index_id(fingerprint: &str, path: &str) -> String {
    let mut h = Sha256::new();
    h.update(fingerprint.as_bytes());
    h.update(b"|");
    h.update(normalize_index_path(path).as_bytes());
    hex_encode(&h.finalize())
}

pub(crate) fn upsert_library_index_on(conn: &Connection, r: &LibraryIndexRow) -> Result<()> {
    conn.execute(
        "INSERT INTO library_index
         (id, source_id, parent_id, name, path, entry_type, asset_kind, size, modified_at, cover_path, hash, deleted, updated_at, sort_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(id) DO UPDATE SET
            source_id=excluded.source_id, parent_id=excluded.parent_id, name=excluded.name,
            path=excluded.path, entry_type=excluded.entry_type,
            asset_kind=COALESCE(excluded.asset_kind, library_index.asset_kind), size=excluded.size,
            modified_at=excluded.modified_at, cover_path=excluded.cover_path, hash=excluded.hash,
            deleted=excluded.deleted, updated_at=excluded.updated_at,
            sort_key=COALESCE(excluded.sort_key, library_index.sort_key)",
        params![
            r.id,
            r.source_id,
            r.parent_id,
            r.name,
            r.path,
            r.entry_type,
            r.asset_kind,
            r.size,
            r.modified_at,
            r.cover_path,
            r.hash,
            r.deleted,
            r.updated_at,
            natural_sort_key(&r.name),
        ],
    )?;
    Ok(())
}

/// 规范化路径的父目录："a/b/c"→"a/b"，"a"→""，"/a/b"→"/a"，"/a"→"/"，"/"→""。
fn parent_index_path(p: &str) -> String {
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => t[..i].to_string(),
        None => String::new(),
    }
}

/// 规范化路径的最后一段："a/b/c"→"c"，"/a"→"a"。
fn basename_index_path(p: &str) -> String {
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(i) => t[i + 1..].to_string(),
        None => t.to_string(),
    }
}

/// 补写父目录条目（含 target 本身），**只创建缺失条目**：
/// - 已存在条目完全不动（保留浏览写入的正确 parent 层级与中文名）；
/// - 扁平路径源（夸克/115）的父链推导不出真实上级，若允许覆盖会把
///   "浏览 B 时写入的 B.parent=A" 错误重置为根，多级目录被逐层拍平（实测 bug）。
/// - 软删条目复活（deleted=0）并更新时间。
fn upsert_parent_dir_on(
    conn: &Connection,
    id: &str,
    source_id: &str,
    parent_id: &str,
    name: &str,
    path: &str,
    updated_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO library_index
            (id, source_id, parent_id, name, path, entry_type, size, modified_at, cover_path, hash, deleted, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'dir', NULL, NULL, NULL, NULL, 0, ?6)
         ON CONFLICT(id) DO UPDATE SET
            deleted=0, updated_at=excluded.updated_at",
        params![id, source_id, parent_id, name, path, updated_at],
    )?;
    Ok(())
}

/// 补 target 的父目录链（含 target 本身；根目录不入库，与扫描行为一致）。
/// 父链条目只修正 parent_id/复活，不覆盖已有 name/path（保留浏览写入的中文目录名）。
fn ensure_parent_chain_on(
    conn: &Connection,
    fp: &str,
    root_norm: &str,
    root_id: &str,
    target: &str,
    source_id: &str,
    updated_at: i64,
) -> Result<()> {
    let mut dir = target.to_string();
    while !dir.is_empty() && dir != "/" && dir != root_norm {
        let grand = parent_index_path(&dir);
        let pid = if grand.is_empty() || grand == "/" {
            root_id.to_string()
        } else {
            library_index_id(fp, &grand)
        };
        upsert_parent_dir_on(
            conn,
            &library_index_id(fp, &dir),
            source_id,
            &pid,
            &basename_index_path(&dir),
            &dir,
            updated_at,
        )?;
        dir = grand;
    }
    Ok(())
}

/// 为指定书源补写一条索引条目，并自动补全父目录链（幂等 upsert）。
///
/// ADR-029：缓存/已读/标签触及的漫画自动入离线索引；浏览即索引。
/// 纯本地操作（零网络）；id/parent_id 走 book_id 规范化规则（与扫描器/同步一致）；
/// 父链补到书源根路径为止（根目录本身不入库，与扫描行为一致）。
///
/// `parent_path`：Some = 显式父目录（**扁平路径源如夸克/115 必须传**，其 path 是
/// fid 无层级前缀，从条目 path 推导父目录会错误地把子目录文件挂到根下）；
/// None = 从条目 path 推导（本地/WebDAV 等层级路径源）。
/// 远端 opaque provider（115/quark/百度/移动云盘）的浏览/下载标识是素材 ID，
/// 不是 library_index 的规范逻辑路径。规范索引只由 remote_scan 发布。
fn is_opaque_provider_source_type(source_type: &str) -> bool {
    matches!(source_type, "115" | "quark" | "baidu" | "139")
}

/// opaque 源只允许源根（如 /3481445593719506553）及其子路径的规范逻辑路径。
fn is_canonical_opaque_logical_path(root_norm: &str, path: &str) -> bool {
    if root_norm.is_empty() || root_norm == "/" || !path.starts_with('/') {
        return false;
    }
    let root = root_norm.trim_end_matches('/');
    if root.is_empty() || root == "/" {
        return false;
    }
    let root_prefix = if root.starts_with('/') {
        root.to_string()
    } else {
        format!("/{root}")
    };
    path == root_prefix || path.starts_with(&format!("{root_prefix}/"))
}

/// 清理旧版“浏览即索引”遗留的 opaque provider ID 影子行（幂等自愈）。
///
/// 仅删除同时满足以下条件的行，避免影响未扫描/旧版本用户的合法离线索引：
/// - 书源类型是 opaque provider；
/// - 行本身没有 asset_kind / scan_generation（旧浏览快照或 legacy 爬取写入）；
/// - path 不是以 '/' 开头的规范逻辑路径；
/// - 该书源已经存在扫描发布的规范行（asset_kind/scan_generation 非空且存活）。
fn cleanup_opaque_provider_shadow_index_on(conn: &Connection) -> Result<usize> {
    let removed = conn.execute(
        "DELETE FROM library_index
         WHERE asset_kind IS NULL
           AND scan_generation IS NULL
           AND path NOT LIKE '/%'
           AND source_id IN (
               SELECT s.id FROM book_sources s
               WHERE s.type IN ('115', 'quark', 'baidu', '139')
                 AND EXISTS (
                     SELECT 1 FROM library_index canonical
                     WHERE canonical.source_id = s.id
                       AND canonical.deleted = 0
                       AND canonical.asset_kind IS NOT NULL
                       AND canonical.scan_generation IS NOT NULL
                 )
           )",
        [],
    )?;
    Ok(removed)
}

pub(crate) fn ensure_index_entry_on(
    conn: &Connection,
    source_id: &str,
    path: &str,
    entry_type: &str,
    name: &str,
    size: Option<i64>,
    modified_at: Option<i64>,
    parent_path: Option<&str>,
) -> Result<()> {
    let Some((fp, root, source_type)) = conn
        .query_row(
            "SELECT fingerprint, path, type FROM book_sources WHERE id = ?1 AND deleted = 0",
            params![source_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    if fp.is_empty() {
        return Ok(());
    }
    let root_norm = normalize_index_path(&root);
    let root_id = library_index_id(
        &fp,
        if root_norm.is_empty() {
            "/"
        } else {
            &root_norm
        },
    );
    let norm = normalize_index_path(path);
    if norm.is_empty() {
        return Ok(());
    }
    let opaque_provider = is_opaque_provider_source_type(&source_type);
    if opaque_provider && !is_canonical_opaque_logical_path(&root_norm, &norm) {
        // 115/quark 等浏览快照与 legacy 爬取输入的是 provider 素材 ID；
        // 它们绝不能被当作 library_index 路径落库，否则会生成第二棵影子树。
        return Ok(());
    }
    // opaque 源的显式 parent_path 也必须位于规范命名空间；原始 ID 父目录
    // 直接忽略并回退为按规范 path 推导父链。
    let parent_path = if opaque_provider {
        parent_path.and_then(|tp| {
            let tp_norm = normalize_index_path(tp);
            if is_canonical_opaque_logical_path(&root_norm, &tp_norm) {
                Some(tp)
            } else {
                None
            }
        })
    } else {
        parent_path
    };
    let now = now_ms();

    // 目标父目录：显式 parent_path 优先；否则从条目 path 推导。
    let target_parent = match parent_path.map(normalize_index_path) {
        Some(p) if !p.is_empty() => Some(p),
        _ => {
            let pp = parent_index_path(&norm);
            if pp.is_empty() || pp == "/" {
                None
            } else {
                Some(pp)
            }
        }
    };
    if let Some(tp) = &target_parent {
        ensure_parent_chain_on(conn, &fp, &root_norm, &root_id, tp, source_id, now)?;
    }

    // 条目本身
    let pid = match &target_parent {
        Some(tp) => library_index_id(&fp, tp),
        None => root_id,
    };
    upsert_library_index_on(
        conn,
        &LibraryIndexRow {
            id: library_index_id(&fp, &norm),
            source_id: source_id.to_string(),
            parent_id: Some(pid),
            name: if name.is_empty() {
                basename_index_path(&norm)
            } else {
                name.to_string()
            },
            path: norm,
            entry_type: entry_type.to_string(),
            asset_kind: None,
            size,
            modified_at,
            cover_path: None,
            hash: None,
            updated_at: now,
            deleted: false,
        },
    )?;
    Ok(())
}

pub(crate) fn merge_library_index_sync_on(
    conn: &Connection,
    r: &LibraryIndexRow,
    force: bool,
) -> Result<bool> {
    merge_row_on(
        conn,
        "library_index",
        "id",
        "library_index",
        &r.id,
        r.updated_at,
        r.deleted,
        force,
        |c| upsert_library_index_on(c, r),
    )
}

pub(crate) fn load_library_index_for_sync_on(
    conn: &Connection,
    since: i64,
) -> Vec<LibraryIndexRow> {
    let mut stmt = conn
        .prepare(
            "SELECT id, source_id, parent_id, name, path, entry_type, asset_kind, size, modified_at, cover_path, hash, updated_at, deleted
             FROM library_index WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(LibraryIndexRow {
            id: row.get(0)?,
            source_id: row.get(1)?,
            parent_id: row.get(2)?,
            name: row.get(3)?,
            path: row.get(4)?,
            entry_type: row.get(5)?,
            asset_kind: row.get(6)?,
            size: row.get(7)?,
            modified_at: row.get(8)?,
            cover_path: row.get(9)?,
            hash: row.get(10)?,
            updated_at: row.get(11)?,
            deleted: row.get::<_, i64>(12)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_library_index_for_sync(since: i64) -> Vec<LibraryIndexRow> {
    let conn = get().lock().unwrap();
    load_library_index_for_sync_on(&conn, since)
}

/// 某书源当前（未删除）索引条目，按 path 排序；离线浏览查询入口。
pub(crate) fn load_library_index_for_source_on(
    conn: &Connection,
    source_id: &str,
) -> Vec<LibraryIndexRow> {
    let mut stmt = conn
        .prepare(
            "SELECT id, source_id, parent_id, name, path, entry_type, asset_kind, size, modified_at, cover_path, hash, updated_at, deleted
             FROM library_index WHERE source_id = ?1 AND deleted = 0 ORDER BY path",
        )
        .unwrap();
    stmt.query_map([source_id], |row| {
        Ok(LibraryIndexRow {
            id: row.get(0)?,
            source_id: row.get(1)?,
            parent_id: row.get(2)?,
            name: row.get(3)?,
            path: row.get(4)?,
            entry_type: row.get(5)?,
            asset_kind: row.get(6)?,
            size: row.get(7)?,
            modified_at: row.get(8)?,
            cover_path: row.get(9)?,
            hash: row.get(10)?,
            updated_at: row.get(11)?,
            deleted: row.get::<_, i64>(12)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_library_index_for_source(source_id: &str) -> Vec<LibraryIndexRow> {
    let conn = get().lock().unwrap();
    load_library_index_for_source_on(&conn, source_id)
}

/// Load the complete offline catalog for catalog-only scraping. This function
/// reads SQLite rows only; it never opens a source adapter or a file handle.
pub fn load_all_library_index() -> Vec<LibraryIndexRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT id, source_id, parent_id, name, path, entry_type, asset_kind, size, modified_at, cover_path, hash, updated_at, deleted
             FROM library_index WHERE deleted = 0 ORDER BY source_id, path",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok(LibraryIndexRow {
            id: row.get(0)?,
            source_id: row.get(1)?,
            parent_id: row.get(2)?,
            name: row.get(3)?,
            path: row.get(4)?,
            entry_type: row.get(5)?,
            asset_kind: row.get(6)?,
            size: row.get(7)?,
            modified_at: row.get(8)?,
            cover_path: row.get(9)?,
            hash: row.get(10)?,
            updated_at: row.get(11)?,
            deleted: row.get::<_, i64>(12)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

/// Map source ids to their persisted source types for stable book keys.
pub fn load_source_type_map() -> std::collections::HashMap<String, String> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, type FROM book_sources WHERE deleted = 0")
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
}

#[derive(Debug, Clone)]
pub struct ScrapeJobRow {
    pub id: String,
    pub trigger: String,
    pub status: String,
    pub rule_version: String,
    pub total: i64,
    pub processed: i64,
    pub ready: i64,
    pub ambiguous: i64,
    pub partial: i64,
    pub unmatched: i64,
    pub input_assets: i64,
    pub unique_assets: i64,
    pub proposals_written: i64,
    pub asset_collision_count: i64,
    pub book_group_collision_count: i64,
    pub accounting_status: String,
    pub error: String,
    pub requested_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct ScrapeProposalRow {
    pub asset_key: String,
    pub book_key: String,
    pub source_id: String,
    pub path: String,
    pub filename: String,
    pub title: Option<String>,
    pub authors_json: String,
    pub provider: Option<String>,
    pub volume: Option<String>,
    pub chapter: Option<String>,
    pub state: String,
    pub evidence_json: String,
    pub conflicts_json: String,
    pub semantic_json: String,
    pub rule_version: String,
    pub input_revision: String,
    pub materialization_status: String,
    pub materialization_error: String,
    pub materialized_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRevisionRow {
    pub scope: String,
    pub revision: String,
    pub changed_book_keys_json: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrapeQueueRow {
    pub id: i64,
    pub asset_key: String,
    pub book_key: String,
    pub source_id: String,
    pub path: String,
    pub input_revision: String,
    pub rule_version: String,
    pub trigger: String,
    pub status: String,
    pub attempt: i64,
    pub next_run_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrapeMaterializationRow {
    pub asset_key: String,
    pub book_key: String,
    pub proposal_revision: String,
    pub rule_version: String,
    pub status: String,
    pub applied_fields_json: String,
    pub added_tags_json: String,
    pub skipped_fields_json: String,
    pub error: String,
    pub applied_at: Option<i64>,
    pub updated_at: i64,
}

pub fn upsert_scrape_job(job: &ScrapeJobRow) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO scrape_jobs
         (id, trigger, status, rule_version, total, processed, ready, ambiguous, partial, unmatched,
          input_assets, unique_assets, proposals_written, asset_collision_count,
          book_group_collision_count, accounting_status, error, requested_at, started_at,
          finished_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19, ?20, ?21)",
        params![
            job.id,
            job.trigger,
            job.status,
            job.rule_version,
            job.total,
            job.processed,
            job.ready,
            job.ambiguous,
            job.partial,
            job.unmatched,
            job.input_assets,
            job.unique_assets,
            job.proposals_written,
            job.asset_collision_count,
            job.book_group_collision_count,
            job.accounting_status,
            job.error,
            job.requested_at,
            job.started_at,
            job.finished_at,
            job.updated_at,
        ],
    )?;
    Ok(())
}

pub fn upsert_scrape_proposals(rows: &[ScrapeProposalRow]) -> Result<()> {
    let mut conn = get().lock().unwrap();
    let tx = conn.transaction()?;
    for row in rows {
        tx.execute(
            "INSERT INTO scrape_proposals
             (asset_key, book_key, source_id, path, filename, title, authors_json, provider, volume, chapter, state,
              evidence_json, conflicts_json, semantic_json, rule_version, input_revision,
              materialization_status, materialization_error, materialized_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
             ON CONFLICT(asset_key) DO UPDATE SET
                book_key = excluded.book_key,
                source_id = excluded.source_id,
                path = excluded.path,
                filename = excluded.filename,
                title = excluded.title,
                authors_json = excluded.authors_json,
                provider = excluded.provider,
                volume = excluded.volume,
                chapter = excluded.chapter,
                state = excluded.state,
                evidence_json = excluded.evidence_json,
                conflicts_json = excluded.conflicts_json,
                semantic_json = excluded.semantic_json,
                rule_version = excluded.rule_version,
                input_revision = excluded.input_revision,
                materialization_status = CASE
                    WHEN scrape_proposals.input_revision = excluded.input_revision
                    THEN scrape_proposals.materialization_status
                    ELSE 'pending'
                END,
                materialization_error = CASE
                    WHEN scrape_proposals.input_revision = excluded.input_revision
                    THEN scrape_proposals.materialization_error
                    ELSE ''
                END,
                materialized_at = CASE
                    WHEN scrape_proposals.input_revision = excluded.input_revision
                    THEN scrape_proposals.materialized_at
                    ELSE NULL
                END,
                updated_at = excluded.updated_at",
            params![
                row.asset_key,
                row.book_key,
                row.source_id,
                row.path,
                row.filename,
                row.title,
                row.authors_json,
                row.provider,
                row.volume,
                row.chapter,
                row.state,
                row.evidence_json,
                row.conflicts_json,
                row.semantic_json,
                row.rule_version,
                row.input_revision,
                row.materialization_status,
                row.materialization_error,
                row.materialized_at,
                row.updated_at,
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Count persisted proposals for one physical-asset batch.  The caller uses
/// this as the run accounting invariant; logical `book_key` grouping is not
/// involved, so two archive formats cannot overwrite one another.
pub fn count_scrape_proposals_for_assets(asset_keys: &[String]) -> Result<i64> {
    if asset_keys.is_empty() {
        return Ok(0);
    }
    let conn = get().lock().unwrap();
    let placeholders = std::iter::repeat_n("?", asset_keys.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("SELECT COUNT(*) FROM scrape_proposals WHERE asset_key IN ({placeholders})");
    let refs: Vec<&dyn rusqlite::ToSql> = asset_keys
        .iter()
        .map(|value| value as &dyn rusqlite::ToSql)
        .collect();
    conn.query_row(&sql, refs.as_slice(), |row| row.get(0))
        .map_err(Into::into)
}

pub fn load_scrape_jobs(limit: i64) -> Vec<ScrapeJobRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT id, trigger, status, rule_version, total, processed, ready, ambiguous, partial,
                    unmatched, input_assets, unique_assets, proposals_written, asset_collision_count,
                    book_group_collision_count, accounting_status, error, requested_at, started_at,
                    finished_at, updated_at
             FROM scrape_jobs ORDER BY requested_at DESC LIMIT ?1",
        )
        .unwrap();
    stmt.query_map(params![limit.max(1)], |row| {
        Ok(ScrapeJobRow {
            id: row.get(0)?,
            trigger: row.get(1)?,
            status: row.get(2)?,
            rule_version: row.get(3)?,
            total: row.get(4)?,
            processed: row.get(5)?,
            ready: row.get(6)?,
            ambiguous: row.get(7)?,
            partial: row.get(8)?,
            unmatched: row.get(9)?,
            input_assets: row.get(10)?,
            unique_assets: row.get(11)?,
            proposals_written: row.get(12)?,
            asset_collision_count: row.get(13)?,
            book_group_collision_count: row.get(14)?,
            accounting_status: row.get(15)?,
            error: row.get(16)?,
            requested_at: row.get(17)?,
            started_at: row.get(18)?,
            finished_at: row.get(19)?,
            updated_at: row.get(20)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_scrape_proposals(limit: i64, state: Option<&str>) -> Vec<ScrapeProposalRow> {
    let conn = get().lock().unwrap();
    let (sql, params): (&str, Vec<Box<dyn rusqlite::ToSql>>) = match state {
        Some(state) if !state.trim().is_empty() => (
            "SELECT asset_key, book_key, source_id, path, filename, title, authors_json, provider, volume, chapter, state,
                    evidence_json, conflicts_json, semantic_json, rule_version, input_revision,
                    materialization_status, materialization_error, materialized_at, updated_at
             FROM scrape_proposals WHERE state = ?1 ORDER BY updated_at DESC LIMIT ?2",
            vec![Box::new(state.to_string()), Box::new(limit.max(1))],
        ),
        _ => (
            "SELECT asset_key, book_key, source_id, path, filename, title, authors_json, provider, volume, chapter, state,
                    evidence_json, conflicts_json, semantic_json, rule_version, input_revision,
                    materialization_status, materialization_error, materialized_at, updated_at
             FROM scrape_proposals ORDER BY updated_at DESC LIMIT ?1",
            vec![Box::new(limit.max(1))],
        ),
    };
    let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = conn
        .prepare(sql)
        .unwrap()
        .query_map(refs.as_slice(), |row| {
            Ok(ScrapeProposalRow {
                asset_key: row.get(0)?,
                book_key: row.get(1)?,
                source_id: row.get(2)?,
                path: row.get(3)?,
                filename: row.get(4)?,
                title: row.get(5)?,
                authors_json: row.get(6)?,
                provider: row.get(7)?,
                volume: row.get(8)?,
                chapter: row.get(9)?,
                state: row.get(10)?,
                evidence_json: row.get(11)?,
                conflicts_json: row.get(12)?,
                semantic_json: row.get(13)?,
                rule_version: row.get(14)?,
                input_revision: row.get(15)?,
                materialization_status: row.get(16)?,
                materialization_error: row.get(17)?,
                materialized_at: row.get(18)?,
                updated_at: row.get(19)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    rows
}

pub(crate) fn load_scrape_proposal_on(
    conn: &Connection,
    asset_key: &str,
) -> Option<ScrapeProposalRow> {
    conn.query_row(
        "SELECT asset_key, book_key, source_id, path, filename, title, authors_json, provider, volume,
                chapter, state, evidence_json, conflicts_json, semantic_json, rule_version,
                input_revision, materialization_status, materialization_error, materialized_at,
                updated_at
         FROM scrape_proposals WHERE asset_key = ?1",
        params![asset_key],
        |row| {
            Ok(ScrapeProposalRow {
                asset_key: row.get(0)?,
                book_key: row.get(1)?,
                source_id: row.get(2)?,
                path: row.get(3)?,
                filename: row.get(4)?,
                title: row.get(5)?,
                authors_json: row.get(6)?,
                provider: row.get(7)?,
                volume: row.get(8)?,
                chapter: row.get(9)?,
                state: row.get(10)?,
                evidence_json: row.get(11)?,
                conflicts_json: row.get(12)?,
                semantic_json: row.get(13)?,
                rule_version: row.get(14)?,
                input_revision: row.get(15)?,
                materialization_status: row.get(16)?,
                materialization_error: row.get(17)?,
                materialized_at: row.get(18)?,
                updated_at: row.get(19)?,
            })
        },
    )
    .ok()
}

pub(crate) fn upsert_catalog_revision_on(
    conn: &Connection,
    row: &CatalogRevisionRow,
) -> Result<()> {
    conn.execute(
        "INSERT INTO catalog_revisions (scope, revision, changed_book_keys_json, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(scope) DO UPDATE SET
            revision = excluded.revision,
            changed_book_keys_json = excluded.changed_book_keys_json,
            updated_at = excluded.updated_at",
        params![
            row.scope,
            row.revision,
            row.changed_book_keys_json,
            row.updated_at
        ],
    )?;
    Ok(())
}

pub fn upsert_catalog_revision(row: &CatalogRevisionRow) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_catalog_revision_on(&conn, row)
}

pub(crate) fn load_catalog_revision_on(
    conn: &Connection,
    scope: &str,
) -> Option<CatalogRevisionRow> {
    conn.query_row(
        "SELECT scope, revision, changed_book_keys_json, updated_at
         FROM catalog_revisions WHERE scope = ?1",
        params![scope],
        |row| {
            Ok(CatalogRevisionRow {
                scope: row.get(0)?,
                revision: row.get(1)?,
                changed_book_keys_json: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .ok()
}

pub fn load_catalog_revision(scope: &str) -> Option<CatalogRevisionRow> {
    let conn = get().lock().unwrap();
    load_catalog_revision_on(&conn, scope)
}

pub(crate) fn enqueue_scrape_queue_on(conn: &Connection, row: &ScrapeQueueRow) -> Result<()> {
    conn.execute(
        "UPDATE scrape_queue
         SET status = 'superseded', updated_at = ?3
         WHERE asset_key = ?1 AND rule_version = ?2
           AND input_revision <> ?4
           AND status IN ('queued', 'retry_wait')",
        params![
            row.asset_key,
            row.rule_version,
            row.updated_at,
            row.input_revision
        ],
    )?;
    conn.execute(
        "INSERT INTO scrape_queue
         (asset_key, book_key, source_id, path, input_revision, rule_version, trigger, status,
          attempt, next_run_at, last_error, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(asset_key, input_revision, rule_version) DO UPDATE SET
            book_key = excluded.book_key,
            source_id = excluded.source_id,
            path = excluded.path,
            trigger = excluded.trigger,
            status = CASE
                WHEN scrape_queue.status IN ('succeeded', 'running')
                THEN scrape_queue.status
                ELSE excluded.status
            END,
            next_run_at = MIN(scrape_queue.next_run_at, excluded.next_run_at),
            last_error = excluded.last_error,
            updated_at = excluded.updated_at",
        params![
            row.asset_key,
            row.book_key,
            row.source_id,
            row.path,
            row.input_revision,
            row.rule_version,
            row.trigger,
            row.status,
            row.attempt,
            row.next_run_at,
            row.last_error,
            row.created_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub fn enqueue_scrape_queue(row: &ScrapeQueueRow) -> Result<()> {
    let conn = get().lock().unwrap();
    enqueue_scrape_queue_on(&conn, row)
}

pub(crate) fn claim_scrape_queue_for_on(
    conn: &Connection,
    asset_key: &str,
    input_revision: &str,
    rule_version: &str,
    now: i64,
) -> Result<Option<ScrapeQueueRow>> {
    let row = conn
        .query_row(
            "SELECT id, asset_key, book_key, source_id, path, input_revision, rule_version, trigger,
                    status, attempt, next_run_at, last_error, created_at, updated_at
             FROM scrape_queue
             WHERE asset_key = ?1 AND input_revision = ?2 AND rule_version = ?3
               AND status IN ('queued', 'retry_wait') AND next_run_at <= ?4
             LIMIT 1",
            params![asset_key, input_revision, rule_version, now],
            |row| {
                Ok(ScrapeQueueRow {
                    id: row.get(0)?,
                    asset_key: row.get(1)?,
                    book_key: row.get(2)?,
                    source_id: row.get(3)?,
                    path: row.get(4)?,
                    input_revision: row.get(5)?,
                    rule_version: row.get(6)?,
                    trigger: row.get(7)?,
                    status: row.get(8)?,
                    attempt: row.get(9)?,
                    next_run_at: row.get(10)?,
                    last_error: row.get(11)?,
                    created_at: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            },
        )
        .optional()?;
    let Some(mut row) = row else { return Ok(None) };
    let updated_at = now_ms();
    let changed = conn.execute(
        "UPDATE scrape_queue
         SET status = 'running', attempt = attempt + 1, updated_at = ?2
         WHERE id = ?1 AND status IN ('queued', 'retry_wait')",
        params![row.id, updated_at],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    row.status = "running".into();
    row.attempt += 1;
    row.updated_at = updated_at;
    Ok(Some(row))
}

pub fn claim_scrape_queue_for(
    asset_key: &str,
    input_revision: &str,
    rule_version: &str,
    now: i64,
) -> Result<Option<ScrapeQueueRow>> {
    let conn = get().lock().unwrap();
    claim_scrape_queue_for_on(&conn, asset_key, input_revision, rule_version, now)
}

pub(crate) fn claim_due_scrape_queue_on(
    conn: &Connection,
    now: i64,
) -> Result<Option<ScrapeQueueRow>> {
    let row = conn
        .query_row(
            "SELECT id, asset_key, book_key, source_id, path, input_revision, rule_version, trigger,
                    status, attempt, next_run_at, last_error, created_at, updated_at
             FROM scrape_queue
             WHERE status IN ('queued', 'retry_wait') AND next_run_at <= ?1
             ORDER BY next_run_at, id LIMIT 1",
            params![now],
            |row| {
                Ok(ScrapeQueueRow {
                    id: row.get(0)?,
                    asset_key: row.get(1)?,
                    book_key: row.get(2)?,
                    source_id: row.get(3)?,
                    path: row.get(4)?,
                    input_revision: row.get(5)?,
                    rule_version: row.get(6)?,
                    trigger: row.get(7)?,
                    status: row.get(8)?,
                    attempt: row.get(9)?,
                    next_run_at: row.get(10)?,
                    last_error: row.get(11)?,
                    created_at: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            },
        )
        .optional()?;
    let Some(mut row) = row else { return Ok(None) };
    let updated_at = now_ms();
    let changed = conn.execute(
        "UPDATE scrape_queue
         SET status = 'running', attempt = attempt + 1, updated_at = ?2
         WHERE id = ?1 AND status IN ('queued', 'retry_wait')",
        params![row.id, updated_at],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    row.status = "running".into();
    row.attempt += 1;
    row.updated_at = updated_at;
    Ok(Some(row))
}

pub fn claim_due_scrape_queue(now: i64) -> Result<Option<ScrapeQueueRow>> {
    let conn = get().lock().unwrap();
    claim_due_scrape_queue_on(&conn, now)
}

pub(crate) fn finish_scrape_queue_on(
    conn: &Connection,
    id: i64,
    status: &str,
    last_error: Option<&str>,
    next_run_at: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE scrape_queue
         SET status = ?2, last_error = ?3, next_run_at = ?4, updated_at = ?5
         WHERE id = ?1",
        params![id, status, last_error, next_run_at, now_ms()],
    )?;
    Ok(())
}

pub fn finish_scrape_queue(
    id: i64,
    status: &str,
    last_error: Option<&str>,
    next_run_at: i64,
) -> Result<()> {
    let conn = get().lock().unwrap();
    finish_scrape_queue_on(&conn, id, status, last_error, next_run_at)
}

pub(crate) fn mark_scrape_queue_succeeded_on(
    conn: &Connection,
    asset_key: &str,
    input_revision: &str,
    rule_version: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE scrape_queue
         SET status = 'succeeded', last_error = NULL, updated_at = ?4
         WHERE asset_key = ?1 AND input_revision = ?2 AND rule_version = ?3
           AND status IN ('queued', 'running', 'retry_wait')",
        params![asset_key, input_revision, rule_version, now_ms()],
    )?;
    Ok(())
}

pub fn mark_scrape_queue_succeeded(
    asset_key: &str,
    input_revision: &str,
    rule_version: &str,
) -> Result<()> {
    let conn = get().lock().unwrap();
    mark_scrape_queue_succeeded_on(&conn, asset_key, input_revision, rule_version)
}

pub(crate) fn latest_scrape_queue_revision_on(
    conn: &Connection,
    asset_key: &str,
    rule_version: &str,
) -> Option<String> {
    conn.query_row(
        "SELECT input_revision
         FROM scrape_queue
         WHERE asset_key = ?1 AND rule_version = ?2
           AND status <> 'superseded'
         ORDER BY updated_at DESC, id DESC LIMIT 1",
        params![asset_key, rule_version],
        |row| row.get(0),
    )
    .ok()
}

pub(crate) fn upsert_scrape_materialization_on(
    conn: &Connection,
    row: &ScrapeMaterializationRow,
) -> Result<()> {
    conn.execute(
        "INSERT INTO scrape_materializations
         (asset_key, book_key, proposal_revision, rule_version, status, applied_fields_json,
          added_tags_json, skipped_fields_json, error, applied_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(asset_key, proposal_revision) DO UPDATE SET
            book_key = excluded.book_key,
            rule_version = excluded.rule_version,
            status = excluded.status,
            applied_fields_json = excluded.applied_fields_json,
            added_tags_json = excluded.added_tags_json,
            skipped_fields_json = excluded.skipped_fields_json,
            error = excluded.error,
            applied_at = excluded.applied_at,
            updated_at = excluded.updated_at",
        params![
            row.asset_key,
            row.book_key,
            row.proposal_revision,
            row.rule_version,
            row.status,
            row.applied_fields_json,
            row.added_tags_json,
            row.skipped_fields_json,
            row.error,
            row.applied_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub fn upsert_scrape_materialization(row: &ScrapeMaterializationRow) -> Result<()> {
    let conn = get().lock().unwrap();
    upsert_scrape_materialization_on(&conn, row)
}

pub(crate) fn load_scrape_materialization_on(
    conn: &Connection,
    asset_key: &str,
    proposal_revision: &str,
) -> Option<ScrapeMaterializationRow> {
    conn.query_row(
        "SELECT asset_key, book_key, proposal_revision, rule_version, status, applied_fields_json,
                added_tags_json, skipped_fields_json, error, applied_at, updated_at
         FROM scrape_materializations WHERE asset_key = ?1 AND proposal_revision = ?2",
        params![asset_key, proposal_revision],
        |row| {
            Ok(ScrapeMaterializationRow {
                asset_key: row.get(0)?,
                book_key: row.get(1)?,
                proposal_revision: row.get(2)?,
                rule_version: row.get(3)?,
                status: row.get(4)?,
                applied_fields_json: row.get(5)?,
                added_tags_json: row.get(6)?,
                skipped_fields_json: row.get(7)?,
                error: row.get(8)?,
                applied_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        },
    )
    .ok()
}

pub fn load_scrape_materialization(
    asset_key: &str,
    proposal_revision: &str,
) -> Option<ScrapeMaterializationRow> {
    let conn = get().lock().unwrap();
    load_scrape_materialization_on(&conn, asset_key, proposal_revision)
}

/// 某书源的**软删墓碑**路径列表（`deleted=1` 条目）。仅返回 path 字符串，
/// 供"失效清理"判定远程文件已消失（ADR-021：整源重建时消失条目软删墓碑）。
pub(crate) fn load_library_index_tombstones_for_source_on(
    conn: &Connection,
    source_id: &str,
) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT path FROM library_index WHERE source_id = ?1 AND deleted = 1 ORDER BY path",
        )
        .unwrap();
    stmt.query_map([source_id], |row| row.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
}

pub fn load_library_index_tombstones_for_source(source_id: &str) -> Vec<String> {
    let conn = get().lock().unwrap();
    load_library_index_tombstones_for_source_on(&conn, source_id)
}

/// Legacy source replacement: only a known local source may infer deletion
/// from absence. Remote sources accept live rows only; unknown/missing sources
/// and cross-source identities are rejected atomically.
pub(crate) fn replace_library_index_for_source_on(
    conn: &Connection,
    source_id: &str,
    rows: &[LibraryIndexRow],
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let source_type: String = tx.query_row(
        "SELECT type FROM book_sources WHERE id=?1 AND deleted=0", [source_id], |row| row.get(0),
    )?;
    let local = match source_type.as_str() {
        "local" => true,
        "webdav" | "smb" | "sftp" | "ftp" | "s3" | "baidu" | "115" | "quark" | "139" => false,
        _ => return Err(rusqlite::Error::InvalidQuery.into()),
    };
    for row in rows {
        if row.source_id != source_id || (!local && row.deleted) {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
        let owner: Option<String> = tx.query_row(
            "SELECT source_id FROM library_index WHERE id=?1", [&row.id], |r| r.get(0),
        ).optional()?;
        if owner.as_deref().is_some_and(|owner| owner != source_id) {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
    }
    let incoming: std::collections::HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    for row in rows {
        upsert_library_index_on(&tx, row)?;
    }
    if local {
        let old = {
            let mut stmt = tx.prepare("SELECT id FROM library_index WHERE source_id=?1 AND deleted=0")?;
            let result = stmt.query_map([source_id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            result
        };
        let now = now_ms();
        for id in old {
            if !incoming.contains(id.as_str()) {
                tx.execute("UPDATE library_index SET deleted=1,updated_at=?2 WHERE id=?1", params![id, now])?;
                cleanup_deleted_index_entry_on(&tx, &id)?;
            }
        }
    }
    Ok(tx.commit()?)
}

/// 墓碑 GC：清理软删超过阈值的 library_index 行（删除传播期足够后回收；Phase 5.5）。
pub fn gc_library_index_tombstones(conn: &Connection, older_than_ms: i64) -> usize {
    conn.execute(
        "DELETE FROM library_index WHERE deleted = 1 AND updated_at < ?1",
        params![older_than_ms],
    )
    .map(|n| n as usize)
    .unwrap_or(0)
}

// ---- source_snapshot ----

/// 书源目录快照同步行（source_snapshot 全量导出，数据量小）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSnapshotSyncRow {
    pub source_id: String,
    pub last_scan_time: i64,
    pub entry_count: i64,
    pub root_hash: Option<String>,
}

pub(crate) fn load_source_snapshots_for_sync_on(conn: &Connection) -> Vec<SourceSnapshotSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT source_id, last_scan_time, entry_count, root_hash
             FROM source_snapshot ORDER BY source_id",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok(SourceSnapshotSyncRow {
            source_id: row.get(0)?,
            last_scan_time: row.get(1)?,
            entry_count: row.get(2)?,
            root_hash: row.get(3)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

/// 读取某书源目录快照：(last_scan_time, entry_count, root_hash)。
pub(crate) fn get_source_snapshot_on(
    conn: &Connection,
    source_id: &str,
) -> Option<(i64, i64, Option<String>)> {
    conn.query_row(
        "SELECT last_scan_time, entry_count, root_hash FROM source_snapshot WHERE source_id = ?1",
        params![source_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .ok()
}

pub fn get_source_snapshot(source_id: &str) -> Option<(i64, i64, Option<String>)> {
    let conn = get().lock().unwrap();
    get_source_snapshot_on(&conn, source_id)
}

/// 写入/更新书源目录快照（root_hash 用于判断目录是否变化，避免重复全量扫描）。
pub(crate) fn set_source_snapshot_on(
    conn: &Connection,
    source_id: &str,
    last_scan_time: i64,
    entry_count: i64,
    root_hash: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO source_snapshot (source_id, last_scan_time, entry_count, root_hash)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(source_id) DO UPDATE SET
            last_scan_time=excluded.last_scan_time, entry_count=excluded.entry_count, root_hash=excluded.root_hash",
        params![source_id, last_scan_time, entry_count, root_hash],
    )?;
    Ok(())
}

pub fn set_source_snapshot(
    source_id: &str,
    last_scan_time: i64,
    entry_count: i64,
    root_hash: Option<&str>,
) -> Result<()> {
    let conn = get().lock().unwrap();
    set_source_snapshot_on(&conn, source_id, last_scan_time, entry_count, root_hash)
}

pub(crate) fn load_records_for_sync_on(conn: &Connection, since: i64) -> Vec<RecordSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT key, stable_id, source_id, source_type, path, title,
                    last_page, read_count, last_read_at, updated_at, deleted
             FROM read_records WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(RecordSyncRow {
            key: row.get(0)?,
            stable_id: row.get(1)?,
            source_id: row.get(2)?,
            source_type: row.get(3)?,
            path: row.get(4)?,
            title: row.get(5)?,
            last_page: row.get(6)?,
            read_count: row.get(7)?,
            last_read_at: row.get(8)?,
            updated_at: row.get(9)?,
            deleted: row.get::<_, i64>(10)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_records_for_sync(since: i64) -> Vec<RecordSyncRow> {
    let conn = get().lock().unwrap();
    load_records_for_sync_on(&conn, since)
}

pub(crate) fn load_metas_for_sync_on(conn: &Connection, since: i64) -> Vec<MetaSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT key, stable_id, cover_page, crop_x, crop_y, crop_w, crop_h,
                    author, genre, series, title, chinese_title, summary, comment,
                    rotations, volume, chapter, updated_at, deleted
             FROM book_metas WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(MetaSyncRow {
            key: row.get(0)?,
            stable_id: row.get(1)?,
            cover_page: row.get(2)?,
            crop_x: row.get(3)?,
            crop_y: row.get(4)?,
            crop_w: row.get(5)?,
            crop_h: row.get(6)?,
            author: row.get(7)?,
            genre: row.get(8)?,
            series: row.get(9)?,
            title: row.get(10)?,
            chinese_title: row.get(11)?,
            summary: row.get(12)?,
            comment: row.get(13)?,
            rotations: row.get(14)?,
            volume: row.get(15)?,
            chapter: row.get(16)?,
            updated_at: row.get(17)?,
            deleted: row.get::<_, i64>(18)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_metas_for_sync(since: i64) -> Vec<MetaSyncRow> {
    let conn = get().lock().unwrap();
    load_metas_for_sync_on(&conn, since)
}

pub(crate) fn load_tags_for_sync_on(conn: &Connection, since: i64) -> Vec<TagSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name, created_at, updated_at, deleted
             FROM tags WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(TagSyncRow {
            id: row.get(0)?,
            name: row.get(1)?,
            created_at: row.get(2)?,
            updated_at: row.get(3)?,
            deleted: row.get::<_, i64>(4)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_tags_for_sync(since: i64) -> Vec<TagSyncRow> {
    let conn = get().lock().unwrap();
    load_tags_for_sync_on(&conn, since)
}

pub(crate) fn load_book_tags_for_sync_on(conn: &Connection, since: i64) -> Vec<BookTagSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT book_key, tag_id, updated_at, deleted
             FROM book_tags WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    stmt.query_map([since], |row| {
        Ok(BookTagSyncRow {
            book_key: row.get(0)?,
            tag_id: row.get(1)?,
            updated_at: row.get(2)?,
            deleted: row.get::<_, i64>(3)? != 0,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_book_tags_for_sync(since: i64) -> Vec<BookTagSyncRow> {
    let conn = get().lock().unwrap();
    load_book_tags_for_sync_on(&conn, since)
}

pub(crate) fn load_settings_for_sync_on(conn: &Connection, since: i64) -> Vec<SettingSyncRow> {
    let mut stmt = conn
        .prepare(
            "SELECT key, value, updated_at, deleted
             FROM app_settings WHERE updated_at > ?1 ORDER BY updated_at",
        )
        .unwrap();
    let rows: Vec<SettingSyncRow> = stmt
        .query_map([since], |row| {
            Ok(SettingSyncRow {
                key: row.get(0)?,
                value: row.get(1)?,
                updated_at: row.get(2)?,
                deleted: row.get::<_, i64>(3)? != 0,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    // ADR-020：settings 白名单，剔除 sync_* 明文密钥与本地临时数据。
    rows.into_iter()
        .filter(|r| is_syncable_setting(&r.key))
        .collect()
}

pub fn load_settings_for_sync(since: i64) -> Vec<SettingSyncRow> {
    let conn = get().lock().unwrap();
    load_settings_for_sync_on(&conn, since)
}

/// 同步白名单：仅非敏感、跨设备有意义的用户设置进包（ADR-020）。
/// 与 Dart `AppSettings.toJson()`（app/lib/store/models.dart）的 key 保持一致；
/// 本地路径（cacheDir）、远端临时数据（updateMirrorList/FetchedAt）、
/// sync_* 传输配置/凭据、内部标记一律不进入同步包。
pub fn is_syncable_setting(key: &str) -> bool {
    matches!(
        key,
        "coverQuality"
            | "themeMode"
            | "readMode"
            | "invertTap"
            | "dualPageMode"
            | "dualPageGap"
            | "skipFrontCover"
            | "keys"
            | "autoConvertCbz"
            | "bookOpenStrategy"
            | "tabletLayout"
            | "updateMirror"
            | "sync_device_name"
    )
}

pub(crate) fn get_reader_page_split_override_on(
    conn: &Connection,
    book_key: &str,
    page_index: u32,
) -> Result<Option<bool>> {
    let split = conn
        .query_row(
            "SELECT split FROM reader_page_split_overrides
             WHERE book_key = ?1 AND page_index = ?2",
            params![book_key, page_index],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    Ok(split.map(|value| value != 0))
}

pub(crate) fn set_reader_page_split_override_on(
    conn: &Connection,
    book_key: &str,
    page_index: u32,
    split: Option<bool>,
) -> Result<()> {
    if let Some(split) = split {
        conn.execute(
            "INSERT INTO reader_page_split_overrides (book_key, page_index, split)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(book_key, page_index) DO UPDATE SET split = excluded.split",
            params![book_key, page_index, split],
        )?;
    } else {
        conn.execute(
            "DELETE FROM reader_page_split_overrides
             WHERE book_key = ?1 AND page_index = ?2",
            params![book_key, page_index],
        )?;
    }
    Ok(())
}

pub fn get_reader_page_split_override(book_key: &str, page_index: u32) -> Result<Option<bool>> {
    let conn = get().lock().unwrap();
    get_reader_page_split_override_on(&conn, book_key, page_index)
}

pub fn set_reader_page_split_override(
    book_key: &str,
    page_index: u32,
    split: Option<bool>,
) -> Result<()> {
    let conn = get().lock().unwrap();
    set_reader_page_split_override_on(&conn, book_key, page_index, split)
}

pub(crate) fn load_setting_on(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM app_settings WHERE key = ?1 AND deleted = 0",
        params![key],
        |r| r.get(0),
    )
    .ok()
}

/// 应用同步行（保留行内 updated_at/deleted；凭据字段 COALESCE 保留本地值）。
pub(crate) fn apply_source_sync_on(conn: &Connection, r: &SourceSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO book_sources
         (id, type, name, path, url, username, port, note, capability_label,
          fingerprint, remote_only, origin_device_id, root_id, client_id, updated_at, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT(id) DO UPDATE SET
            type=excluded.type, name=excluded.name, path=excluded.path, url=excluded.url,
            username=excluded.username, port=excluded.port, note=excluded.note,
            capability_label=excluded.capability_label, fingerprint=excluded.fingerprint,
            remote_only=excluded.remote_only, origin_device_id=excluded.origin_device_id,
            root_id=excluded.root_id, client_id=excluded.client_id,
            password=COALESCE(book_sources.password, excluded.password),
            refresh_token=COALESCE(book_sources.refresh_token, excluded.refresh_token),
            client_secret=COALESCE(book_sources.client_secret, excluded.client_secret),
            cookie=COALESCE(book_sources.cookie, excluded.cookie),
            updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![
            r.id,
            r.r#type,
            r.name,
            r.path,
            r.url,
            r.username,
            r.port,
            r.note,
            r.capability_label,
            r.fingerprint,
            r.remote_only,
            r.origin_device_id,
            r.root_id,
            r.client_id,
            r.updated_at,
            r.deleted,
        ],
    )?;
    Ok(())
}

pub fn apply_source_sync(r: &SourceSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_source_sync_on(&conn, r)
}

pub(crate) fn apply_record_sync_on(conn: &Connection, r: &RecordSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO read_records
         (key, stable_id, source_id, source_type, path, title, last_page, read_count, last_read_at, updated_at, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(key) DO UPDATE SET
            stable_id=excluded.stable_id, source_id=excluded.source_id,
            source_type=excluded.source_type, path=excluded.path, title=excluded.title,
            last_page=excluded.last_page, read_count=excluded.read_count,
            last_read_at=excluded.last_read_at,
            updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![
            r.key,
            r.stable_id,
            r.source_id,
            r.source_type,
            r.path,
            r.title,
            r.last_page,
            r.read_count,
            r.last_read_at,
            r.updated_at,
            r.deleted,
        ],
    )?;
    Ok(())
}

pub fn apply_record_sync(r: &RecordSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_record_sync_on(&conn, r)
}

pub(crate) fn apply_meta_sync_on(conn: &Connection, r: &MetaSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO book_metas
         (key, stable_id, cover_page, crop_x, crop_y, crop_w, crop_h,
          author, genre, series, title, chinese_title, summary, comment,
          rotations, volume, chapter, updated_at, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 ?15, ?16, ?17, ?18, ?19)
         ON CONFLICT(key) DO UPDATE SET
            stable_id=excluded.stable_id, cover_page=excluded.cover_page,
            crop_x=excluded.crop_x, crop_y=excluded.crop_y,
            crop_w=excluded.crop_w, crop_h=excluded.crop_h,
            author=excluded.author, genre=excluded.genre, series=excluded.series,
            title=excluded.title, chinese_title=excluded.chinese_title,
            summary=excluded.summary, comment=excluded.comment, rotations=excluded.rotations,
            -- 卷/话同样遵守全仓既有不变量「空值不覆盖」：旧节点/旧包的载荷没有这两列
            -- （反序列化成空串），绝不能因此把本机已物化的号码抹掉。
            volume=CASE WHEN excluded.volume = '' THEN book_metas.volume ELSE excluded.volume END,
            chapter=CASE WHEN excluded.chapter = '' THEN book_metas.chapter ELSE excluded.chapter END,
            updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![
            r.key,
            r.stable_id,
            r.cover_page,
            r.crop_x,
            r.crop_y,
            r.crop_w,
            r.crop_h,
            r.author,
            r.genre,
            r.series,
            r.title,
            r.chinese_title,
            r.summary,
            r.comment,
            r.rotations,
            r.volume,
            r.chapter,
            r.updated_at,
            r.deleted,
        ],
    )?;
    Ok(())
}

pub fn apply_meta_sync(r: &MetaSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_meta_sync_on(&conn, r)
}

pub(crate) fn apply_tag_sync_on(conn: &Connection, r: &TagSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO tags (id, name, created_at, updated_at, deleted) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            name=excluded.name, created_at=excluded.created_at,
            updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![r.id, r.name, r.created_at, r.updated_at, r.deleted],
    )?;
    Ok(())
}

pub fn apply_tag_sync(r: &TagSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_tag_sync_on(&conn, r)
}

pub(crate) fn apply_book_tag_sync_on(conn: &Connection, r: &BookTagSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO book_tags (book_key, tag_id, updated_at, deleted) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(book_key, tag_id) DO UPDATE SET
            updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![r.book_key, r.tag_id, r.updated_at, r.deleted],
    )?;
    Ok(())
}

pub fn apply_book_tag_sync(r: &BookTagSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_book_tag_sync_on(&conn, r)
}

pub(crate) fn apply_setting_sync_on(conn: &Connection, r: &SettingSyncRow) -> Result<()> {
    conn.execute(
        "INSERT INTO app_settings (key, value, updated_at, deleted) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET
            value=excluded.value, updated_at=excluded.updated_at, deleted=excluded.deleted",
        params![r.key, r.value, r.updated_at, r.deleted],
    )?;
    Ok(())
}

pub fn apply_setting_sync(r: &SettingSyncRow) -> Result<()> {
    let conn = get().lock().unwrap();
    apply_setting_sync_on(&conn, r)
}

// ============================================================
// P3：LWW 合并（拉取=merge，恢复=force）
// ============================================================

fn existing_updated_at(conn: &Connection, table: &str, key_col: &str, key: &str) -> Option<i64> {
    conn.query_row(
        &format!("SELECT updated_at FROM {table} WHERE {key_col} = ?1"),
        params![key],
        |r| r.get::<_, i64>(0),
    )
    .ok()
}

fn merge_row_on(
    conn: &Connection,
    table: &str,
    key_col: &str,
    entity: &str,
    key: &str,
    incoming_updated_at: i64,
    deleted: bool,
    force: bool,
    apply: impl FnOnce(&Connection) -> Result<()>,
) -> Result<bool> {
    if deleted {
        // 删除同样"随行复活而失效"：**连 `force` 也不越过这条**——包/同步里的删除行
        // 不能吃掉比它新的活行（否则整包恢复会把恢复后又被创建的书记删掉）。
        // 活行不旧于该删除 ⇒ 视为过期删除：不动活行，也不让它留下"可传播的删除"。
        if tombstone_is_stale(conn, entity, key, incoming_updated_at) {
            clear_tombstone_if_not_newer_on(conn, entity, key, incoming_updated_at)?;
            return Ok(false);
        }
        let should = force
            || existing_updated_at(conn, table, key_col, key)
                .map_or(false, |t| incoming_updated_at > t);
        if should {
            conn.execute(
                &format!("DELETE FROM {table} WHERE {key_col} = ?1"),
                params![key],
            )?;
            upsert_tombstone_on(conn, entity, key)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let should = force
        || existing_updated_at(conn, table, key_col, key).map_or(true, |t| incoming_updated_at > t);
    if should {
        apply(conn)?;
        // 行被（重新）写入 = 复活 ⇒ 比它旧的墓碑立即失效，
        // 否则下一次同步/整包恢复会拿旧墓碑把它再删一遍。
        clear_tombstone_if_not_newer_on(conn, entity, key, incoming_updated_at)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn existing_book_tag_updated_at(conn: &Connection, book_key: &str, tag_id: &str) -> Option<i64> {
    conn.query_row(
        "SELECT updated_at FROM book_tags WHERE book_key = ?1 AND tag_id = ?2",
        params![book_key, tag_id],
        |r| r.get::<_, i64>(0),
    )
    .ok()
}

pub(crate) fn merge_source_sync_on(
    conn: &Connection,
    r: &SourceSyncRow,
    force: bool,
) -> Result<bool> {
    if r.deleted {
        let should = force
            || existing_updated_at(conn, "book_sources", "id", &r.id)
                .map_or(false, |t| r.updated_at > t);
        if should {
            conn.execute(
                "DELETE FROM source_alias WHERE source_id = ?1",
                params![r.id],
            )?;
            conn.execute("DELETE FROM book_sources WHERE id = ?1", params![r.id])?;
            upsert_tombstone_on(conn, "sources", &r.id)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let should = force
        || existing_updated_at(conn, "book_sources", "id", &r.id)
            .map_or(true, |t| r.updated_at > t);
    if should {
        apply_source_sync_on(conn, r)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn merge_source_sync(r: &SourceSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_source_sync_on(&conn, r, force)
}

pub(crate) fn merge_record_sync_on(
    conn: &Connection,
    r: &RecordSyncRow,
    force: bool,
) -> Result<bool> {
    merge_row_on(
        conn,
        "read_records",
        "key",
        "records",
        &r.key,
        r.updated_at,
        r.deleted,
        force,
        |c| apply_record_sync_on(c, r),
    )
}

pub fn merge_record_sync(r: &RecordSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_record_sync_on(&conn, r, force)
}

pub(crate) fn merge_meta_sync_on(conn: &Connection, r: &MetaSyncRow, force: bool) -> Result<bool> {
    merge_row_on(
        conn,
        "book_metas",
        "key",
        "metas",
        &r.key,
        r.updated_at,
        r.deleted,
        force,
        |c| apply_meta_sync_on(c, r),
    )
}

pub fn merge_meta_sync(r: &MetaSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_meta_sync_on(&conn, r, force)
}

pub(crate) fn merge_tag_sync_on(conn: &Connection, r: &TagSyncRow, force: bool) -> Result<bool> {
    if r.deleted {
        let should = force
            || existing_updated_at(conn, "tags", "id", &r.id).map_or(false, |t| r.updated_at > t);
        if should {
            conn.execute("DELETE FROM book_tags WHERE tag_id = ?1", params![r.id])?;
            conn.execute("DELETE FROM tags WHERE id = ?1", params![r.id])?;
            upsert_tombstone_on(conn, "tags", &r.id)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let should =
        force || existing_updated_at(conn, "tags", "id", &r.id).map_or(true, |t| r.updated_at > t);
    if should {
        apply_tag_sync_on(conn, r)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn merge_tag_sync(r: &TagSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_tag_sync_on(&conn, r, force)
}

pub(crate) fn merge_book_tag_sync_on(
    conn: &Connection,
    r: &BookTagSyncRow,
    force: bool,
) -> Result<bool> {
    let key = format!("{}|{}", r.book_key, r.tag_id);
    if r.deleted {
        let should = force
            || existing_book_tag_updated_at(conn, &r.book_key, &r.tag_id)
                .map_or(false, |t| r.updated_at > t);
        if should {
            conn.execute(
                "DELETE FROM book_tags WHERE book_key = ?1 AND tag_id = ?2",
                params![r.book_key, r.tag_id],
            )?;
            upsert_tombstone_on(conn, "book_tags", &key)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let should = force
        || existing_book_tag_updated_at(conn, &r.book_key, &r.tag_id)
            .map_or(true, |t| r.updated_at > t);
    if should {
        apply_book_tag_sync_on(conn, r)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn merge_book_tag_sync(r: &BookTagSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_book_tag_sync_on(&conn, r, force)
}

pub(crate) fn merge_setting_sync_on(
    conn: &Connection,
    r: &SettingSyncRow,
    force: bool,
) -> Result<bool> {
    merge_row_on(
        conn,
        "app_settings",
        "key",
        "settings",
        &r.key,
        r.updated_at,
        r.deleted,
        force,
        |c| apply_setting_sync_on(c, r),
    )
}

pub fn merge_setting_sync(r: &SettingSyncRow, force: bool) -> Result<bool> {
    let conn = get().lock().unwrap();
    merge_setting_sync_on(&conn, r, force)
}

// ============================================================
// cache_index（已有 API，保留）
// ============================================================

#[derive(Debug, Clone)]
pub struct CacheEntry {
    pub remote_path: String,
    pub local_path: String,
    pub file_hash: Option<String>,
    pub file_size: Option<i64>,
}

pub fn find_cache(source_type: &str, source_id: &str, remote_path: &str) -> Option<CacheEntry> {
    let conn = get().lock().unwrap();
    conn.query_row(
        "SELECT remote_path, local_path, file_hash, file_size FROM cache_index
         WHERE source_type = ?1 AND source_id = ?2 AND remote_path = ?3",
        params![source_type, source_id, remote_path],
        |row| {
            Ok(CacheEntry {
                remote_path: row.get(0)?,
                local_path: row.get(1)?,
                file_hash: row.get(2)?,
                file_size: row.get(3)?,
            })
        },
    )
    .ok()
}

pub fn register_cache(
    source_type: &str,
    source_id: &str,
    remote_path: &str,
    local_path: &str,
    file_size: i64,
) -> Result<()> {
    let conn = get().lock().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    conn.execute(
        "INSERT OR REPLACE INTO cache_index
         (source_type, source_id, remote_path, local_path, file_size, downloaded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            source_type,
            source_id,
            remote_path,
            local_path,
            file_size,
            now
        ],
    )?;
    Ok(())
}

pub fn remove_source_caches(source_type: &str, source_id: &str) -> Result<usize> {
    let conn = get().lock().unwrap();
    let n = conn.execute(
        "DELETE FROM cache_index WHERE source_type = ?1 AND source_id = ?2",
        params![source_type, source_id],
    )?;
    Ok(n)
}

pub fn total_cached_size() -> i64 {
    let conn = get().lock().unwrap();
    conn.query_row(
        "SELECT COALESCE(SUM(file_size), 0) FROM cache_index",
        [],
        |row| row.get(0),
    )
    .unwrap_or(0)
}

// ============================================================
// 内部工具函数
// ============================================================

/// 标签名即 ID — 用标签名的小写 trim 作为主键。
///
/// 简单可靠，消除跨语言 Hash 不一致问题。
/// 标签名区分大小写显示，但 ID 统一用小写（方便去重）。
pub(crate) fn tag_id(name: &str) -> String {
    name.trim().to_lowercase()
}

/// 当前毫秒时间戳（同步 LWW 与墓碑统一使用）。
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Non-authoritative batch-ledger projection used only for read-only 115 task
/// monitoring. It never grants permission to issue a write request.
#[derive(Debug, Clone)]
pub struct Cloud115BtMonitorLedgerEntry {
    pub batch_id: String,
    pub account_id: String,
    pub source_id: String,
    pub target_folder_id: String,
    pub info_hash: String,
    pub relative_file: String,
    pub ledger_state: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct Cloud115BtMonitorTaskRow {
    pub account_id: String,
    pub source_id: String,
    pub target_folder_id: String,
    pub info_hash: String,
    pub relative_file: String,
    pub ledger_state: String,
    pub batch_id: String,
    pub attempt_count: i64,
}

#[derive(Debug, Clone)]
pub struct Cloud115BtMonitorClaim {
    pub run_id: String,
    pub tasks: Vec<Cloud115BtMonitorTaskRow>,
}

#[derive(Debug, Clone)]
pub struct Cloud115BtMonitorObservation {
    pub account_id: String,
    pub info_hash: String,
    pub target_folder_id: String,
    /// `Some(false)` means absent from one complete page snapshot, not proven
    /// absent remotely. `None` preserves the last positive observation.
    pub found_in_snapshot: Option<bool>,
    /// Retained as evidence only; no undocumented code is normalized to a
    /// terminal state.
    pub status_code: Option<i64>,
    pub percent_done: Option<f64>,
    pub error_class: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Cloud115BtMonitorSummary {
    pub tracked_count: u32,
    pub found_count: u32,
    pub unknown_count: u32,
    pub due_count: u32,
    pub last_checked_at: Option<i64>,
    pub next_check_at: Option<i64>,
    pub last_error_class: Option<String>,
}

fn monitorable_ledger_state(state: &str) -> bool {
    matches!(
        state,
        "submit_started"
            | "submitted"
            | "duplicate_found_delete_failed"
            | "unknown_remote_state"
            | "duplicate_lookup_unknown"
    )
}

const MONITORABLE_LEDGER_SQL: &str =
    "('submit_started','submitted','duplicate_found_delete_failed','unknown_remote_state','duplicate_lookup_unknown')";

fn valid_info_hash(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn reconcile_cloud115_bt_monitor_entries(
    conn: &Connection,
    entries: &[Cloud115BtMonitorLedgerEntry],
    now: i64,
) -> Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let mut inserted = 0usize;
    let active_keys: Vec<(String, String, String)> = entries
        .iter()
        .filter(|entry| {
            monitorable_ledger_state(&entry.ledger_state)
                && !entry.account_id.trim().is_empty()
                && !entry.source_id.trim().is_empty()
                && !entry.target_folder_id.trim().is_empty()
                && valid_info_hash(&entry.info_hash)
                && !entry.relative_file.trim().is_empty()
        })
        .map(|entry| {
            (
                entry.account_id.clone(),
                entry.info_hash.to_ascii_lowercase(),
                entry.target_folder_id.clone(),
            )
        })
        .collect();
    for entry in entries {
        if entry.account_id.trim().is_empty()
            || entry.target_folder_id.trim().is_empty()
            || !valid_info_hash(&entry.info_hash)
        {
            continue;
        }
        let hash = entry.info_hash.to_ascii_lowercase();
        if !monitorable_ledger_state(&entry.ledger_state) {
            let key = (
                entry.account_id.clone(),
                hash.clone(),
                entry.target_folder_id.clone(),
            );
            if !active_keys.iter().any(|active| active == &key) {
                tx.execute(
                    "DELETE FROM cloud115_bt_task_monitor
                     WHERE account_id=?1 AND info_hash=?2 AND target_folder_id=?3",
                    params![entry.account_id, hash, entry.target_folder_id],
                )?;
            }
            continue;
        }
        if entry.source_id.trim().is_empty() || entry.relative_file.trim().is_empty() {
            continue;
        }
        let existed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM cloud115_bt_task_monitor
             WHERE account_id=?1 AND info_hash=?2 AND target_folder_id=?3)",
            params![entry.account_id, hash, entry.target_folder_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO cloud115_bt_task_monitor
                (account_id, info_hash, target_folder_id, source_id, relative_file,
                 ledger_state, batch_id, remote_state, next_check_at, ledger_updated_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'unknown', ?8, ?9, ?8)
             ON CONFLICT(account_id, info_hash, target_folder_id) DO UPDATE SET
                source_id=excluded.source_id,
                relative_file=excluded.relative_file,
                ledger_state=excluded.ledger_state,
                batch_id=excluded.batch_id,
                ledger_updated_at=MAX(cloud115_bt_task_monitor.ledger_updated_at, excluded.ledger_updated_at),
                updated_at=excluded.updated_at",
            params![
                entry.account_id,
                hash,
                entry.target_folder_id,
                entry.source_id,
                entry.relative_file,
                entry.ledger_state,
                entry.batch_id,
                now,
                entry.updated_at,
            ],
        )?;
        if !existed {
            tx.execute(
                "INSERT INTO cloud115_bt_task_event
                    (account_id, info_hash, target_folder_id, from_state, to_state, observed_at)
                 VALUES (?1, ?2, ?3, NULL, 'unknown', ?4)",
                params![entry.account_id, hash, entry.target_folder_id, now],
            )?;
            inserted += 1;
        }
    }
    tx.commit()?;
    Ok(inserted)
}

pub fn claim_cloud115_bt_monitor_due(
    conn: &Connection,
    account_id: &str,
    source_id: &str,
    owner: &str,
    now: i64,
    lease_expires_at: i64,
    limit: u32,
) -> Result<Option<Cloud115BtMonitorClaim>> {
    if account_id.trim().is_empty() || source_id.trim().is_empty() || owner.trim().is_empty() {
        anyhow::bail!("Cloud115 monitor claim identity is empty");
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE cloud115_bt_monitor_run
         SET status='interrupted_unknown', ended_at=?1, lease_owner=NULL, lease_expires_at=NULL
         WHERE account_id=?2 AND status='running' AND lease_expires_at<=?1",
        params![now, account_id],
    )?;
    let due_sql = format!(
        "SELECT EXISTS(SELECT 1 FROM cloud115_bt_task_monitor
         WHERE account_id=?1 AND (source_id=?2 OR ?2='*') AND next_check_at<=?3
           AND ledger_state IN {MONITORABLE_LEDGER_SQL})"
    );
    let due: bool = tx.query_row(&due_sql, params![account_id, source_id, now], |row| {
        row.get(0)
    })?;
    if !due {
        tx.commit()?;
        return Ok(None);
    }
    let leased: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM cloud115_bt_monitor_run
         WHERE account_id=?1 AND status='running' AND lease_expires_at>?2)",
        params![account_id, now],
        |row| row.get(0),
    )?;
    if leased {
        tx.commit()?;
        return Ok(None);
    }
    let sequence: i64 = tx.query_row(
        "SELECT COUNT(*) FROM cloud115_bt_monitor_run WHERE account_id=?1",
        [account_id],
        |row| row.get(0),
    )?;
    let run_id = format!("monitor:{account_id}:{now}:{sequence}");
    let target_sql = format!(
        "SELECT target_folder_id FROM cloud115_bt_task_monitor
         WHERE account_id=?1 AND (source_id=?2 OR ?2='*') AND next_check_at<=?3
           AND ledger_state IN {MONITORABLE_LEDGER_SQL}
         ORDER BY next_check_at, info_hash LIMIT 1"
    );
    let target_folder_id: String = tx.query_row(
        &target_sql,
        params![account_id, source_id, now],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO cloud115_bt_monitor_run
            (id, batch_id, account_id, source_id, target_folder_id, trigger, status,
             started_at, lease_owner, lease_expires_at)
         VALUES (?1, '', ?2, ?3, ?4, 'monitor', 'running', ?5, ?6, ?7)",
        params![
            run_id,
            account_id,
            source_id,
            target_folder_id,
            now,
            owner,
            lease_expires_at
        ],
    )?;
    let tasks = {
        let tasks_sql = format!(
            "SELECT account_id, source_id, target_folder_id, info_hash, relative_file,
                    ledger_state, batch_id, attempt_count
             FROM cloud115_bt_task_monitor
             WHERE account_id=?1 AND (source_id=?2 OR ?2='*') AND next_check_at<=?3
               AND ledger_state IN {MONITORABLE_LEDGER_SQL}
             ORDER BY next_check_at, info_hash LIMIT ?4"
        );
        let mut statement = tx.prepare(&tasks_sql)?;
        let rows = statement.query_map(
            params![account_id, source_id, now, i64::from(limit.min(300))],
            |row| {
                Ok(Cloud115BtMonitorTaskRow {
                    account_id: row.get(0)?,
                    source_id: row.get(1)?,
                    target_folder_id: row.get(2)?,
                    info_hash: row.get(3)?,
                    relative_file: row.get(4)?,
                    ledger_state: row.get(5)?,
                    batch_id: row.get(6)?,
                    attempt_count: row.get(7)?,
                })
            },
        )?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    tx.commit()?;
    Ok(Some(Cloud115BtMonitorClaim { run_id, tasks }))
}

pub fn finish_cloud115_bt_monitor_poll(
    conn: &Connection,
    run_id: &str,
    account_id: &str,
    owner: &str,
    observations: &[Cloud115BtMonitorObservation],
    poll_error_class: Option<&str>,
    next_check_at: i64,
    now: i64,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let run_owner: Option<String> = tx
        .query_row(
            "SELECT lease_owner FROM cloud115_bt_monitor_run WHERE id=?1 AND account_id=?2 AND status='running'",
            params![run_id, account_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if run_owner.as_deref() != Some(owner) {
        anyhow::bail!("Cloud115 monitor lease is not owned by this process");
    }
    for observation in observations {
        if observation.account_id != account_id || !valid_info_hash(&observation.info_hash) {
            anyhow::bail!("Cloud115 monitor observation identity is invalid");
        }
        let hash = observation.info_hash.to_ascii_lowercase();
        let previous: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT remote_state, last_error_class FROM cloud115_bt_task_monitor
                 WHERE account_id=?1 AND info_hash=?2 AND target_folder_id=?3",
                params![account_id, hash, observation.target_folder_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((previous_state, previous_error)) = previous else {
            continue;
        };
        let error_class = observation.error_class.as_deref().or(poll_error_class);
        let destination_unverified =
            observation.error_class.as_deref() == Some("destination_unverified");
        let clear_evidence = destination_unverified || observation.found_in_snapshot == Some(false);
        let next_state = match observation.found_in_snapshot {
            _ if destination_unverified => "unknown",
            Some(true) => "found",
            Some(false) => "unknown",
            None => previous_state.as_str(),
        };
        let percent = observation
            .percent_done
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value));
        tx.execute(
            "UPDATE cloud115_bt_task_monitor SET
                remote_state=?1,
                found_in_snapshot=CASE WHEN ?11 THEN NULL ELSE COALESCE(?2, found_in_snapshot) END,
                remote_status_code=CASE WHEN ?11 THEN NULL WHEN ?2=1 THEN ?3 ELSE remote_status_code END,
                percent_done=CASE WHEN ?11 THEN NULL WHEN ?2=1 THEN ?4 ELSE percent_done END,
                target_folder_evidence=CASE WHEN ?11 THEN 'unknown' WHEN ?2=1 THEN 'matched' ELSE target_folder_evidence END,
                last_checked_at=?5,
                next_check_at=?6,
                attempt_count=attempt_count+1,
                last_error_class=?7,
                updated_at=?5
             WHERE account_id=?8 AND info_hash=?9 AND target_folder_id=?10",
            params![
                next_state,
                observation.found_in_snapshot.map(i64::from),
                observation.status_code,
                percent,
                now,
                next_check_at,
                error_class,
                account_id,
                hash,
                observation.target_folder_id,
                clear_evidence,
            ],
        )?;
        if previous_state != next_state || previous_error.as_deref() != error_class {
            tx.execute(
                "INSERT INTO cloud115_bt_task_event
                    (account_id, info_hash, target_folder_id, from_state, to_state,
                     error_class, observed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    account_id,
                    hash,
                    observation.target_folder_id,
                    previous_state,
                    next_state,
                    error_class,
                    now,
                ],
            )?;
        }
    }
    tx.execute(
        "UPDATE cloud115_bt_monitor_run SET status=?1, ended_at=?2,
            lease_owner=NULL, lease_expires_at=NULL WHERE id=?3 AND account_id=?4",
        params![
            if poll_error_class.is_some() {
                "waiting"
            } else {
                "completed"
            },
            now,
            run_id,
            account_id
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn cloud115_bt_monitor_summary(
    conn: &Connection,
    source_id: Option<&str>,
    now: i64,
) -> Result<Cloud115BtMonitorSummary> {
    let summary_sql = format!(
        "SELECT COUNT(*),
            SUM(CASE WHEN remote_state='found' THEN 1 ELSE 0 END),
            SUM(CASE WHEN remote_state!='found' THEN 1 ELSE 0 END),
            SUM(CASE WHEN next_check_at<=?1 THEN 1 ELSE 0 END),
            MAX(last_checked_at), MIN(next_check_at)
         FROM cloud115_bt_task_monitor
         WHERE (?2 IS NULL OR source_id=?2)
           AND ledger_state IN {MONITORABLE_LEDGER_SQL}"
    );
    let mut statement = conn.prepare(&summary_sql)?;
    let (tracked, found, unknown, due, last_checked, next_check): (
        i64,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    ) = statement.query_row(params![now, source_id], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ))
    })?;
    let error_sql = format!(
        "SELECT last_error_class FROM cloud115_bt_task_monitor
         WHERE (?1 IS NULL OR source_id=?1) AND last_error_class IS NOT NULL
           AND ledger_state IN {MONITORABLE_LEDGER_SQL}
         ORDER BY updated_at DESC LIMIT 1"
    );
    let last_error_class = conn
        .query_row(&error_sql, [source_id], |row| row.get(0))
        .optional()?;
    Ok(Cloud115BtMonitorSummary {
        tracked_count: tracked.max(0) as u32,
        found_count: found.unwrap_or(0).max(0) as u32,
        unknown_count: unknown.unwrap_or(0).max(0) as u32,
        due_count: due.unwrap_or(0).max(0) as u32,
        last_checked_at: last_checked,
        next_check_at: next_check,
        last_error_class,
    })
}

#[derive(Debug, Clone)]
pub struct AiTaskRow {
    pub id: String,
    pub book_key: String,
    pub source_type: String,
    pub source_id: String,
    pub path: String,
    pub title: String,
    pub scale: i64,
    pub total: i64,
    pub done: i64,
    pub status: String,
    pub sort_order: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 写入/更新一条 AI 超分任务（INSERT OR REPLACE）。
pub fn upsert_ai_task(t: &AiTaskRow) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO ai_tasks
         (id, book_key, source_type, source_id, path, title, scale, total, done, status, sort_order, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            t.id, t.book_key, t.source_type, t.source_id, t.path, t.title,
            t.scale, t.total, t.done, t.status, t.sort_order, t.created_at, t.updated_at
        ],
    )?;
    Ok(())
}

/// 加载全部 AI 超分任务（进行中在前，排队按 sort_order、创建时间排序）。
pub fn load_all_ai_tasks() -> Vec<AiTaskRow> {
    let conn = get().lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, book_key, source_type, source_id, path, title, scale, total, done, status, sort_order, created_at, updated_at FROM ai_tasks ORDER BY (status = 'running') DESC, sort_order, created_at")
        .unwrap();
    stmt.query_map([], |row| {
        Ok(AiTaskRow {
            id: row.get(0)?,
            book_key: row.get(1)?,
            source_type: row.get(2)?,
            source_id: row.get(3)?,
            path: row.get(4)?,
            title: row.get(5)?,
            scale: row.get(6)?,
            total: row.get(7)?,
            done: row.get(8)?,
            status: row.get(9)?,
            sort_order: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        })
    })
    .unwrap()
    .filter_map(|r| r.ok())
    .collect()
}

pub fn load_all_book_tags() -> Vec<BookTagRow> {
    let conn = get().lock().unwrap();
    load_all_book_tags_on(&conn)
}

/// 按给定顺序重排排队任务的 sort_order（1..N）。调用方应只传排队中任务的 id，
/// 进行中任务不受影响（保持在顶部）。
pub fn reorder_ai_tasks(ids: &[String]) -> Result<()> {
    let mut conn = get().lock().unwrap();
    reorder_ai_tasks_on(&mut conn, ids)
}

fn reorder_ai_tasks_on(conn: &mut Connection, ids: &[String]) -> Result<()> {
    let tx = conn.transaction()?;
    for (i, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE ai_tasks SET sort_order = ?1 WHERE id = ?2",
            params![(i + 1) as i64, id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 删除一条 AI 超分任务。
pub fn delete_ai_task(id: &str) -> Result<()> {
    let conn = get().lock().unwrap();
    conn.execute("DELETE FROM ai_tasks WHERE id = ?1", params![id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn book_key_normalization_matches_dart_archive_aliases() {
        assert_eq!(
            book_key_of("local", "s1", "/books/a.zip"),
            "local|s1|/books/a"
        );
        assert_eq!(
            book_key_of("local", "s1", "/books/a.cbz"),
            "local|s1|/books/a"
        );
        assert_eq!(
            book_key_of("local", "s1", "/books/a.azw3"),
            "local|s1|/books/a.mobi"
        );
        assert_eq!(
            book_key_of("local", "s1", "/books/a.epub"),
            "local|s1|/books/a.epub"
        );
        assert_eq!(
            book_key_of("local", "s1", r"F:\books\a.zip"),
            "local|s1|f:/books/a"
        );
    }

    fn memory_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "
            CREATE TABLE tags (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                created_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE book_tags (
                book_key TEXT NOT NULL,
                tag_id TEXT NOT NULL,
                PRIMARY KEY (book_key, tag_id)
            );
            ",
        )
        .unwrap();
        init_tables(&conn).unwrap();
        conn
    }

    #[test]
    fn init_tables_creates_scrape_storage() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();

        for table in [
            "scrape_jobs",
            "scrape_proposals",
            "catalog_revisions",
            "scrape_queue",
            "scrape_materializations",
        ] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "missing {table} table");
        }
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(scrape_proposals)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .filter_map(|row| row.ok())
            .collect();
        assert!(columns.iter().any(|column| column == "semantic_json"));
        assert!(columns.iter().any(|column| column == "input_revision"));
        assert!(columns
            .iter()
            .any(|column| column == "materialization_status"));
        assert!(columns.iter().any(|column| column == "asset_key"));
        let asset_pk: i64 = conn
            .query_row(
                "SELECT pk FROM pragma_table_info('scrape_proposals') WHERE name = 'asset_key'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(asset_pk, 1);
        let job_columns: Vec<String> = conn
            .prepare("PRAGMA table_info(scrape_jobs)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .filter_map(|row| row.ok())
            .collect();
        for column in [
            "input_assets",
            "unique_assets",
            "proposals_written",
            "asset_collision_count",
            "book_group_collision_count",
            "accounting_status",
        ] {
            assert!(job_columns.iter().any(|candidate| candidate == column));
        }
    }

    #[test]
    fn init_tables_creates_cloud115_monitor_storage_without_library_migration_marker() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        init_tables(&conn).unwrap();

        for table in [
            "cloud115_bt_monitor_run",
            "cloud115_bt_task_monitor",
            "cloud115_bt_task_event",
        ] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "missing operational table {table}");
        }
        let library_migration_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(library_migration_rows, 0);
    }

    fn monitor_entry(state: &str) -> Cloud115BtMonitorLedgerEntry {
        Cloud115BtMonitorLedgerEntry {
            batch_id: "batch-1".into(),
            account_id: "account-1".into(),
            source_id: "source-1".into(),
            target_folder_id: "42".into(),
            info_hash: "0123456789012345678901234567890123456789".into(),
            relative_file: "test.torrent".into(),
            ledger_state: state.into(),
            updated_at: 10,
        }
    }

    #[test]
    fn cloud115_monitor_reconcile_is_idempotent_and_only_imports_write_stage_items() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        let eligible = monitor_entry("submitted");
        let ineligible = monitor_entry("upload_outcome_unknown");
        assert_eq!(
            reconcile_cloud115_bt_monitor_entries(&conn, &[eligible.clone(), ineligible], 100)
                .unwrap(),
            1
        );
        assert_eq!(
            reconcile_cloud115_bt_monitor_entries(&conn, &[eligible], 101).unwrap(),
            0
        );
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM cloud115_bt_task_monitor", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 1);
        let events: i64 = conn
            .query_row("SELECT COUNT(*) FROM cloud115_bt_task_event", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(events, 1);
    }

    #[test]
    fn cloud115_monitor_reconcile_prunes_rows_that_became_terminal() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        let submitted = monitor_entry("submitted");
        assert_eq!(
            reconcile_cloud115_bt_monitor_entries(&conn, &[submitted], 100).unwrap(),
            1
        );
        let archived = monitor_entry("duplicate_elsewhere");
        assert_eq!(
            reconcile_cloud115_bt_monitor_entries(&conn, &[archived], 101).unwrap(),
            0
        );
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM cloud115_bt_task_monitor", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0);
        let summary = cloud115_bt_monitor_summary(&conn, Some("source-1"), 102).unwrap();
        assert_eq!(summary.tracked_count, 0);
    }

    #[test]
    fn cloud115_monitor_lease_excludes_second_process_and_expiry_recovers() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        reconcile_cloud115_bt_monitor_entries(&conn, &[monitor_entry("submitted")], 100).unwrap();
        let first =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p1", 100, 200, 300)
                .unwrap()
                .unwrap();
        assert_eq!(first.tasks.len(), 1);
        assert!(
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p2", 150, 250, 300)
                .unwrap()
                .is_none()
        );
        let recovered =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p2", 201, 301, 300)
                .unwrap()
                .unwrap();
        assert_ne!(first.run_id, recovered.run_id);
        let interrupted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM cloud115_bt_monitor_run WHERE status='interrupted_unknown'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(interrupted, 1);
    }

    #[test]
    fn cloud115_monitor_events_only_record_meaningful_state_changes() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        reconcile_cloud115_bt_monitor_entries(&conn, &[monitor_entry("submitted")], 100).unwrap();
        let claim =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p1", 100, 200, 300)
                .unwrap()
                .unwrap();
        let observation = Cloud115BtMonitorObservation {
            account_id: "account-1".into(),
            info_hash: "0123456789012345678901234567890123456789".into(),
            target_folder_id: "42".into(),
            found_in_snapshot: Some(true),
            status_code: Some(12),
            percent_done: Some(0.5),
            error_class: None,
        };
        finish_cloud115_bt_monitor_poll(
            &conn,
            &claim.run_id,
            "account-1",
            "p1",
            std::slice::from_ref(&observation),
            None,
            200,
            120,
        )
        .unwrap();
        let event_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM cloud115_bt_task_event", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(event_count, 2);

        let claim =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p1", 200, 300, 300)
                .unwrap()
                .unwrap();
        finish_cloud115_bt_monitor_poll(
            &conn,
            &claim.run_id,
            "account-1",
            "p1",
            &[observation],
            None,
            300,
            220,
        )
        .unwrap();
        let event_count_after_repeat: i64 = conn
            .query_row("SELECT COUNT(*) FROM cloud115_bt_task_event", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(event_count_after_repeat, 2);
        let summary = cloud115_bt_monitor_summary(&conn, Some("source-1"), 220).unwrap();
        assert_eq!(summary.tracked_count, 1);
        assert_eq!(summary.found_count, 1);
        assert_eq!(summary.unknown_count, 0);
        assert_eq!(summary.due_count, 0);
    }

    #[test]
    fn cloud115_monitor_clears_old_found_evidence_when_destination_is_unverified() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        reconcile_cloud115_bt_monitor_entries(&conn, &[monitor_entry("submitted")], 100).unwrap();
        let found = Cloud115BtMonitorObservation {
            account_id: "account-1".into(),
            info_hash: "0123456789012345678901234567890123456789".into(),
            target_folder_id: "42".into(),
            found_in_snapshot: Some(true),
            status_code: Some(12),
            percent_done: Some(0.5),
            error_class: None,
        };
        let claim =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p1", 100, 200, 300)
                .unwrap()
                .unwrap();
        finish_cloud115_bt_monitor_poll(
            &conn,
            &claim.run_id,
            "account-1",
            "p1",
            &[found],
            None,
            200,
            120,
        )
        .unwrap();
        let unverified = Cloud115BtMonitorObservation {
            account_id: "account-1".into(),
            info_hash: "0123456789012345678901234567890123456789".into(),
            target_folder_id: "42".into(),
            found_in_snapshot: None,
            status_code: None,
            percent_done: None,
            error_class: Some("destination_unverified".into()),
        };
        let claim =
            claim_cloud115_bt_monitor_due(&conn, "account-1", "source-1", "p1", 200, 300, 300)
                .unwrap()
                .unwrap();
        finish_cloud115_bt_monitor_poll(
            &conn,
            &claim.run_id,
            "account-1",
            "p1",
            &[unverified],
            None,
            300,
            220,
        )
        .unwrap();
        let (state, found, status, percent, evidence): (String, Option<i64>, Option<i64>, Option<f64>, String) = conn.query_row(
            "SELECT remote_state, found_in_snapshot, remote_status_code, percent_done, target_folder_evidence FROM cloud115_bt_task_monitor", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).unwrap();
        assert_eq!(state, "unknown");
        assert_eq!((found, status, percent), (None, None, None));
        assert_eq!(evidence, "unknown");
        let summary = cloud115_bt_monitor_summary(&conn, Some("source-1"), 220).unwrap();
        assert_eq!(summary.found_count, 0);
        assert_eq!(summary.unknown_count, 1);
    }

    #[test]
    fn scrape_queue_deduplicates_and_supersedes_old_revision() {
        let conn = memory_conn();
        let now = now_ms();
        let make = |revision: &str| ScrapeQueueRow {
            id: 0,
            asset_key: "asset|local|s1|a".into(),
            book_key: "local|s1|/books/a".into(),
            source_id: "s1".into(),
            path: "/books/a.zip".into(),
            input_revision: revision.into(),
            rule_version: "catalog-rules-v3".into(),
            trigger: "test".into(),
            status: "queued".into(),
            attempt: 0,
            next_run_at: now,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        enqueue_scrape_queue_on(&conn, &make("r1")).unwrap();
        enqueue_scrape_queue_on(&conn, &make("r1")).unwrap();
        enqueue_scrape_queue_on(&conn, &make("r2")).unwrap();

        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM scrape_queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let old_status: String = conn
            .query_row(
                "SELECT status FROM scrape_queue WHERE input_revision = 'r1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_status, "superseded");
    }

    #[test]
    fn asset_key_keeps_same_logical_book_formats_distinct() {
        let book_zip = book_key_of("local", "s1", "/books/a.zip");
        let book_cbz = book_key_of("local", "s1", "/books/a.cbz");
        assert_eq!(book_zip, book_cbz);

        let zip_asset = asset_key_of("local", "s1", "library-row-zip");
        let cbz_asset = asset_key_of("local", "s1", "library-row-cbz");
        assert_ne!(zip_asset, cbz_asset);
        assert!(zip_asset.contains("library-row-zip"));
        assert!(cbz_asset.contains("library-row-cbz"));
    }

    #[test]
    fn legacy_scrape_identity_tables_migrate_book_key_to_asset_key() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE scrape_proposals (
                book_key TEXT PRIMARY KEY, source_id TEXT NOT NULL, path TEXT NOT NULL,
                filename TEXT NOT NULL, title TEXT, authors_json TEXT NOT NULL DEFAULT '[]',
                provider TEXT, volume TEXT, chapter TEXT, state TEXT NOT NULL,
                evidence_json TEXT NOT NULL DEFAULT '[]', conflicts_json TEXT NOT NULL DEFAULT '[]',
                semantic_json TEXT NOT NULL DEFAULT '{}', rule_version TEXT NOT NULL,
                input_revision TEXT NOT NULL DEFAULT '',
                materialization_status TEXT NOT NULL DEFAULT 'pending',
                materialization_error TEXT NOT NULL DEFAULT '', materialized_at INTEGER,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE scrape_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT, book_key TEXT NOT NULL,
                source_id TEXT NOT NULL, path TEXT NOT NULL, input_revision TEXT NOT NULL,
                rule_version TEXT NOT NULL, trigger TEXT NOT NULL, status TEXT NOT NULL,
                attempt INTEGER NOT NULL DEFAULT 0, next_run_at INTEGER NOT NULL,
                last_error TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                UNIQUE(book_key, input_revision, rule_version)
            );
            CREATE TABLE scrape_materializations (
                book_key TEXT NOT NULL, proposal_revision TEXT NOT NULL,
                rule_version TEXT NOT NULL, status TEXT NOT NULL,
                applied_fields_json TEXT NOT NULL DEFAULT '[]',
                added_tags_json TEXT NOT NULL DEFAULT '[]',
                skipped_fields_json TEXT NOT NULL DEFAULT '[]',
                error TEXT NOT NULL DEFAULT '', applied_at INTEGER,
                updated_at INTEGER NOT NULL, PRIMARY KEY(book_key, proposal_revision)
            );
            INSERT INTO scrape_proposals
                (book_key, source_id, path, filename, state, rule_version, updated_at)
            VALUES ('legacy|s|/a', 's', '/a.zip', 'a.zip', 'ready', 'v3', 1);",
        )
        .unwrap();
        init_tables(&conn).unwrap();
        let migrated: (String, String) = conn
            .query_row(
                "SELECT asset_key, book_key FROM scrape_proposals",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(migrated, ("legacy|s|/a".into(), "legacy|s|/a".into()));
        let proposal_pk: i64 = conn
            .query_row(
                "SELECT pk FROM pragma_table_info('scrape_proposals') WHERE name = 'asset_key'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(proposal_pk, 1);
    }

    #[test]
    fn normalize_legacy_tag_ids_migrates_hash_rows() {
        let conn = memory_conn();
        conn.execute(
            "INSERT INTO tags (id, name, created_at) VALUES ('2b6c5f54', '日漫', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO book_tags (book_key, tag_id) VALUES ('bk1', '2b6c5f54')",
            [],
        )
        .unwrap();

        normalize_legacy_tag_ids(&conn).unwrap();

        let id: String = conn
            .query_row("SELECT id FROM tags", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id, "日漫");
        let links: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_tags WHERE tag_id = '日漫'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(links, 1);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM tags", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );

        // 幂等：再次执行不报错、不变化
        normalize_legacy_tag_ids(&conn).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM tags", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn init_tables_creates_ai_tasks() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        conn.execute(
            "INSERT INTO ai_tasks (id, book_key, source_type, source_id, path, title, scale, total, done, status, created_at, updated_at)
             VALUES ('t1', 'bk', 'local', 's1', '/p', 'T', 2, 10, 3, 'queued', 1, 1)",
            [],
        )
        .unwrap();
        let row: (String, i64) = conn
            .query_row("SELECT id, done FROM ai_tasks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(row, ("t1".to_string(), 3));
    }

    #[test]
    fn init_tables_creates_rotations_column() {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        conn.execute("INSERT INTO book_metas (key) VALUES ('k1')", [])
            .unwrap();
        let rotations: String = conn
            .query_row(
                "SELECT rotations FROM book_metas WHERE key = 'k1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rotations, "{}");
    }

    #[test]
    fn ai_tasks_sort_order_migration_reorder_and_ordering() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut conn = Connection::open_in_memory().unwrap();
        // 模拟旧库：ai_tasks 无 sort_order 列
        conn.execute_batch(
            "CREATE TABLE ai_tasks (
                id TEXT PRIMARY KEY,
                book_key TEXT NOT NULL,
                source_type TEXT NOT NULL,
                source_id TEXT NOT NULL,
                path TEXT NOT NULL,
                title TEXT NOT NULL,
                scale INTEGER NOT NULL DEFAULT 2,
                total INTEGER NOT NULL DEFAULT 0,
                done INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'queued',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        init_tables(&conn).unwrap(); // 触发迁移补列
        let cols: Vec<String> = conn
            .prepare("PRAGMA table_info(ai_tasks)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(|c| c.ok())
            .collect();
        assert!(cols.contains(&"sort_order".to_string()));

        // 旧行默认 sort_order = 0
        conn.execute(
            "INSERT INTO ai_tasks (id, book_key, source_type, source_id, path, title, created_at, updated_at)
             VALUES ('a', 'k', 'local', 's', 'p', 't', 1, 1)",
            [],
        )
        .unwrap();
        let so: i64 = conn
            .query_row("SELECT sort_order FROM ai_tasks WHERE id = 'a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(so, 0);

        // reorder：只重排传入的排队任务
        for (id, status) in [("b", "queued"), ("c", "queued"), ("d", "running")] {
            conn.execute(
                "INSERT INTO ai_tasks (id, book_key, source_type, source_id, path, title, status, sort_order, created_at, updated_at)
                 VALUES (?1, 'k', 'local', 's', 'p', 't', ?2, 0, 1, 1)",
                rusqlite::params![id, status],
            )
            .unwrap();
        }
        reorder_ai_tasks_on(&mut conn, &["c".into(), "b".into()])?;
        let order: Vec<String> = conn
            .prepare("SELECT id FROM ai_tasks ORDER BY (status = 'running') DESC, sort_order, created_at")?
            .query_map([], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        // running 固定在顶部；排队任务按 sort_order 升序；旧数据（sort_order=0）按创建时间兜底排前
        assert_eq!(order, vec!["d", "a", "c", "b"]);
        Ok(())
    }

    fn schema_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_tables(&conn).unwrap();
        conn
    }

    #[test]
    fn atomic_delete_rolls_back_failed_tombstones_and_retries() {
        let conn = schema_conn();
        conn.execute_batch(
            "INSERT INTO read_records (key,source_id,source_type,path,title)
                VALUES ('a','s','local','a','A');
             INSERT INTO book_metas (key,title) VALUES ('a','A');
             INSERT INTO app_settings (key,value) VALUES ('a','x');
             INSERT INTO tags (id,name) VALUES ('fav','Fav');
             INSERT INTO book_tags (book_key,tag_id) VALUES ('a','fav'),('b','fav');
             CREATE TEMP TRIGGER reject_stone BEFORE INSERT ON sync_tombstones
             WHEN NEW.entity != 'book_tags' OR NEW.key = 'a|fav'
             BEGIN SELECT RAISE(ABORT, 'test tombstone failure'); END;",
        )
        .unwrap();
        let counts = || {
            conn.query_row(
                "SELECT (SELECT COUNT(*) FROM read_records),
                        (SELECT COUNT(*) FROM book_metas),
                        (SELECT COUNT(*) FROM app_settings WHERE key='a'),
                        (SELECT COUNT(*) FROM tags WHERE id='fav'),
                        (SELECT COUNT(*) FROM book_tags WHERE tag_id='fav'),
                        (SELECT COUNT(*) FROM sync_tombstones)",
                [],
                |r| Ok([r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?]),
            )
            .unwrap()
        };
        assert!(delete_record_on(&conn, "a").is_err());
        assert!(delete_meta_on(&conn, "a").is_err());
        assert!(delete_setting_on(&conn, "a").is_err());
        assert!(unlink_tag_on(&conn, "a", "Fav").is_err());
        assert_eq!(counts(), [1, 1, 1, 1, 2, 0]);

        // Allow the edge tombstone first, then fail on the parent tag.
        conn.execute("DROP TRIGGER reject_stone", []).unwrap();
        unlink_tag_on(&conn, "a", "Fav").unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER reject_tag BEFORE INSERT ON sync_tombstones
             WHEN NEW.entity = 'tags'
             BEGIN SELECT RAISE(ABORT, 'test tag failure'); END;",
        )
        .unwrap();
        assert!(delete_tag_on(&conn, "Fav").is_err());
        assert_eq!(counts(), [1, 1, 1, 1, 1, 1]);
        assert!(conn.is_autocommit());
        conn.execute("DROP TRIGGER reject_tag", []).unwrap();
        delete_record_on(&conn, "a").unwrap();
        delete_meta_on(&conn, "a").unwrap();
        delete_setting_on(&conn, "a").unwrap();
        delete_tag_on(&conn, "Fav").unwrap();
        delete_record_on(&conn, "a").unwrap();
        assert_eq!(counts(), [0, 0, 0, 0, 0, 6]);
    }

    fn meta_sequence(conn: &Connection, key: &str) -> (String, String) {
        conn.query_row(
            "SELECT volume, chapter FROM book_metas WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    /// 卷/话的同步/整包契约：
    /// ① 旧节点载荷或旧 `.rchpkg`（没有这两个键）必须仍能反序列化；
    /// ② 这类载荷写库时**不得清空**本机已物化的号码（空值不覆盖）；
    /// ③ 带号码的载荷照常写入。
    #[test]
    fn meta_sync_row_tolerates_legacy_payload_and_never_clears_sequence() {
        let legacy_json = r#"{"key":"local|s1|/books/a.cbz","stableId":null,"coverPage":0,
            "cropX":null,"cropY":null,"cropW":null,"cropH":null,"author":"","genre":"","series":"",
            "title":"A","chineseTitle":"","summary":"","comment":"","rotations":"{}",
            "updatedAt":200,"deleted":false}"#;
        let legacy: MetaSyncRow = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.volume, "");
        assert_eq!(legacy.chapter, "");

        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_metas (key, title, volume, chapter, updated_at)
             VALUES ('local|s1|/books/a.cbz', 'A', '1', '7', 100)",
            [],
        )
        .unwrap();
        // ② 旧载荷（updated_at 更新）不得覆盖本机号码
        apply_meta_sync_on(&conn, &legacy).unwrap();
        assert_eq!(
            meta_sequence(&conn, "local|s1|/books/a.cbz"),
            ("1".to_string(), "7".to_string())
        );
        // ③ 带号码的载荷照常写入
        let mut with_sequence = legacy.clone();
        with_sequence.volume = "2".into();
        with_sequence.chapter = "8".into();
        with_sequence.updated_at = 300;
        apply_meta_sync_on(&conn, &with_sequence).unwrap();
        assert_eq!(
            meta_sequence(&conn, "local|s1|/books/a.cbz"),
            ("2".to_string(), "8".to_string())
        );
    }

    fn meta_sync_row(key: &str, updated_at: i64, deleted: bool) -> MetaSyncRow {
        serde_json::from_str(&format!(
            r#"{{"key":"{key}","stableId":null,"coverPage":0,"cropX":null,"cropY":null,
            "cropW":null,"cropH":null,"author":"","genre":"","series":"","title":"A",
            "chineseTitle":"","summary":"","comment":"","rotations":"{{}}",
            "updatedAt":{updated_at},"deleted":{deleted}}}"#
        ))
        .unwrap()
    }

    /// 复审 Important 1：整包恢复走 `force=true`，但**删除行也不得越过时间判断**——
    /// 不能吃掉比它新的活行；而更新的删除仍然生效（删除必须能传播）。
    #[test]
    fn forced_deletion_row_cannot_remove_a_newer_live_row() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_metas (key, title, updated_at) VALUES ('k1', 'A', 300)",
            [],
        )
        .unwrap();
        let meta_count = |conn: &Connection| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM book_metas", [], |r| r.get(0))
                .unwrap()
        };

        // 包里的删除行比活行旧（200 < 300）⇒ 不得删除，即使 force=true
        let stale = meta_sync_row("k1", 200, true);
        assert!(!merge_meta_sync_on(&conn, &stale, true).unwrap());
        assert_eq!(meta_count(&conn), 1, "过期删除不得吃掉更新的活行");

        // 更新的删除行（400 > 300）⇒ 仍然删除
        let fresh = meta_sync_row("k1", 400, true);
        assert!(merge_meta_sync_on(&conn, &fresh, true).unwrap());
        assert_eq!(meta_count(&conn), 0, "更新的删除仍须生效");
    }

    /// 同刻边界（复审 Minor 3）：活行时间戳 == 墓碑时间戳 ⇒ 判为过期（保留活行）。
    #[test]
    fn tombstone_at_the_same_timestamp_keeps_the_live_row() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_metas (key, title, updated_at) VALUES ('k1', 'A', 500)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sync_tombstones (entity, key, updated_at) VALUES ('metas', 'k1', 500)",
            [],
        )
        .unwrap();

        assert!(tombstone_is_stale(&conn, "metas", "k1", 500));
        assert!(!merge_meta_sync_on(&conn, &meta_sync_row("k1", 500, true), true).unwrap());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM book_metas", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1,
            "同刻保留活行（不变量：墓碑只对更旧的行有效）"
        );
    }

    /// 墓碑随行复活而失效（第133轮，用户决策）：
    /// 活行比墓碑新 ⇒ 墓碑作废（清掉且不再导出）；墓碑更新 ⇒ 仍然删除旧行（删除语义不能失效）。
    #[test]
    fn tombstone_expires_when_the_row_comes_back() {
        let conn = schema_conn();
        let row_json = |updated_at: i64| {
            format!(
                r#"{{"key":"local|s1|/books/a.cbz","stableId":null,"coverPage":0,
                "cropX":null,"cropY":null,"cropW":null,"cropH":null,"author":"","genre":"","series":"",
                "title":"A","chineseTitle":"","summary":"","comment":"","rotations":"{{}}",
                "updatedAt":{updated_at},"deleted":false}}"#
            )
        };

        // ① 过期墓碑（100）遇上复活的行（200）⇒ 墓碑清掉、不再导出、行保留
        conn.execute(
            "INSERT INTO sync_tombstones (entity, key, updated_at)
             VALUES ('metas','local|s1|/books/a.cbz',100)",
            [],
        )
        .unwrap();
        let live: MetaSyncRow = serde_json::from_str(&row_json(200)).unwrap();
        assert!(merge_meta_sync_on(&conn, &live, false).unwrap());
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM sync_tombstones WHERE entity='metas'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
            0,
            "复活后旧墓碑必须被清掉"
        );
        assert!(load_tombstones_for_sync_on(&conn, 0).is_empty());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM book_metas", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );

        // ② 更新的墓碑（now）遇上旧行（500，标记删除）⇒ 仍须删除并保留墓碑
        let mut dead: MetaSyncRow = serde_json::from_str(&row_json(500)).unwrap();
        dead.deleted = true;
        assert!(merge_meta_sync_on(&conn, &dead, false).unwrap());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM book_metas", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "墓碑更新时仍须删除旧行"
        );
        assert_eq!(load_tombstones_for_sync_on(&conn, 0).len(), 1);
    }

    /// 导出侧契约：`load_metas_for_sync_on`（同步增量 + `.rchpkg` metas 分块的共同数据源）
    /// 必须把卷/话带出来，否则另一台设备/恢复后的库永远看不到号码。
    #[test]
    fn reader_page_split_overrides_are_book_page_scoped_and_excluded_from_sync_metas() {
        let conn = schema_conn();
        let first_book = "local|s1|/books/a.cbz";
        let second_book = "local|s1|/books/b.cbz";

        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 7).unwrap(),
            None
        );
        set_reader_page_split_override_on(&conn, first_book, 7, Some(true)).unwrap();
        set_reader_page_split_override_on(&conn, first_book, 8, Some(false)).unwrap();
        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 7).unwrap(),
            Some(true)
        );
        set_reader_page_split_override_on(&conn, first_book, 7, Some(false)).unwrap();
        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 7).unwrap(),
            Some(false)
        );
        set_reader_page_split_override_on(&conn, first_book, 7, Some(true)).unwrap();
        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 8).unwrap(),
            Some(false)
        );
        assert_eq!(
            get_reader_page_split_override_on(&conn, second_book, 7).unwrap(),
            None
        );

        conn.execute(
            "INSERT INTO book_metas (key, title, updated_at) VALUES (?1, 'A', 100)",
            params![first_book],
        )
        .unwrap();
        let synced = load_metas_for_sync_on(&conn, 0);
        assert_eq!(synced.len(), 1);
        let payload = serde_json::to_value(&synced[0]).unwrap();
        assert_eq!(payload["title"], "A");
        assert!(payload.get("readerPageSplitOverride").is_none());
        assert!(payload.get("reader_page_split_overrides").is_none());

        set_reader_page_split_override_on(&conn, first_book, 7, None).unwrap();
        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 7).unwrap(),
            None
        );
        assert_eq!(
            get_reader_page_split_override_on(&conn, first_book, 8).unwrap(),
            Some(false)
        );
    }

    #[test]
    fn metas_for_sync_export_carries_sequence() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_metas (key, title, volume, chapter, updated_at)
             VALUES ('local|s1|/books/a.cbz', 'A', '1', '7', 100)",
            [],
        )
        .unwrap();
        let rows = load_metas_for_sync_on(&conn, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].volume, "1");
        assert_eq!(rows[0].chapter, "7");
    }

    fn table_cols(conn: &Connection, table: &str) -> Vec<String> {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|c| c.ok())
            .collect()
    }

    #[test]
    fn fresh_schema_has_sync_columns_and_tables() {
        let conn = schema_conn();
        for t in [
            "book_sources",
            "read_records",
            "book_metas",
            "tags",
            "book_tags",
            "app_settings",
        ] {
            let c = table_cols(&conn, t);
            assert!(c.contains(&"updated_at".to_string()), "{t} 缺 updated_at");
            assert!(c.contains(&"deleted".to_string()), "{t} 缺 deleted");
        }
        let src = table_cols(&conn, "book_sources");
        for col in [
            "fingerprint",
            "remote_only",
            "origin_device_id",
            "host_key_fingerprint",
            "host_key_endpoint",
            "sftp_auth_method",
        ] {
            assert!(src.contains(&col.to_string()), "book_sources 缺 {col}");
        }
        for t in ["read_records", "book_metas"] {
            assert!(
                table_cols(&conn, t).contains(&"stable_id".to_string()),
                "{t} 缺 stable_id"
            );
        }
        for t in ["devices", "sync_state", "source_alias"] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![t],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "缺表 {t}");
        }
    }

    #[test]
    fn legacy_schema_migrates_sync_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE book_sources (
                id TEXT PRIMARY KEY, type TEXT NOT NULL, name TEXT NOT NULL,
                path TEXT NOT NULL DEFAULT '', url TEXT, username TEXT, password TEXT,
                port INTEGER, note TEXT NOT NULL DEFAULT '', capability_label TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO book_sources (id, type, name, path) VALUES ('s1', 'local', '书库', 'D:/Comics');",
        )
        .unwrap();
        init_tables(&conn).unwrap();
        let c = table_cols(&conn, "book_sources");
        for col in [
            "fingerprint",
            "remote_only",
            "origin_device_id",
            "updated_at",
            "deleted",
            "host_key_fingerprint",
            "host_key_endpoint",
            "sftp_auth_method",
        ] {
            assert!(c.contains(&col.to_string()), "缺列 {col}");
        }
        let name: String = conn
            .query_row("SELECT name FROM book_sources WHERE id='s1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(name, "书库");
    }

    #[test]
    fn load_source_credentials_requires_fingerprint_and_credential() {
        let conn = schema_conn();
        conn.execute_batch(
            "INSERT INTO book_sources (id, type, name, path, fingerprint, cookie, updated_at, deleted) VALUES
             ('a', 'web', 'A', '/', 'fp-a', 'cookie-a', 1, 0),
             ('b', 'web', 'B', '/', NULL, 'cookie-b', 1, 0),
             ('c', 'web', 'C', '/', 'fp-c', NULL, 1, 0),
             ('d', 'web', 'D', '/', '', 'cookie-d', 1, 0)",
        )
        .unwrap();
        // 只有 a 同时满足 fingerprint 非空且存在凭据；b（fingerprint 为 NULL）
        // 曾触发 "Invalid column type Null at index: 1, name: fingerprint"。
        let rows = load_source_credentials(&conn).unwrap();
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ids, vec!["a"]);
        assert_eq!(rows[0].fingerprint, "fp-a");
        assert_eq!(rows[0].cookie.as_deref(), Some("cookie-a"));
    }

    #[test]
    fn fingerprint_is_stable_and_account_independent() {
        // URL：host 大小写、尾斜杠不影响身份
        let fp1 = compute_source_fingerprint(
            "webdav",
            Some("https://Dav.Example.com/dav/"),
            "/books",
            None,
        );
        let fp2 = compute_source_fingerprint(
            "webdav",
            Some("https://dav.example.com/dav"),
            "/books",
            None,
        );
        assert_eq!(fp1, fp2);
        // URL 里带 userinfo 同样不影响（账号不参与身份）
        let fp3 = compute_source_fingerprint(
            "webdav",
            Some("https://alice:secret@dav.example.com/dav"),
            "/books",
            None,
        );
        assert_eq!(fp1, fp3);
        // 本地路径：分隔符/尾斜杠稳定
        let l1 = compute_source_fingerprint("local", None, "D:/Comics", None);
        let l2 = compute_source_fingerprint("local", None, "D:\\Comics/", None);
        assert_eq!(l1, l2);
        // 115 按 root_id
        let q1 = compute_source_fingerprint("115", None, "", Some("12345"));
        let q2 = compute_source_fingerprint("115", None, "", Some("12345 "));
        assert_eq!(q1, q2);
        assert_ne!(
            q1,
            compute_source_fingerprint("115", None, "", Some("99999"))
        );
        // 不同源不同 fp
        assert_ne!(fp1, l1);
    }

    #[test]
    fn smb_fingerprint_keeps_legacy_unc_identity_and_separates_custom_ports() {
        let legacy = compute_source_fingerprint("smb", None, r"\\nas\comics\Manga", None);
        let canonical = compute_source_fingerprint_with_port(
            "smb",
            Some("nas"),
            "comics/Manga",
            None,
            Some(445),
        );
        let custom_port = compute_source_fingerprint_with_port(
            "smb",
            Some("nas"),
            "comics/Manga",
            None,
            Some(1445),
        );

        // Preserve the fingerprint persisted by the original UNC-only model.
        // Comparing only the two new paths would miss an identity change to
        // every already-saved SMB source.
        assert_eq!(
            legacy,
            "211793818208e3ff14eeac9b1268c5e5cb1eace8fb85e95039ebc30b6da9aef0"
        );
        assert_eq!(legacy, canonical);
        assert_ne!(canonical, custom_port);
    }

    #[test]
    fn smb_extended_unc_normalization_preserves_the_existing_fingerprint() {
        let conn = schema_conn();
        let mut source = BookSourceRow {
            id: "extended-unc".into(),
            r#type: "smb".into(),
            name: "NAS".into(),
            path: r"\\?\UNC\NAS\comics\Manga".into(),
            url: None,
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "smb2/3".into(),
            remote_only: false,
            origin_device_id: None,
        };

        upsert_source_on(&conn, &source).unwrap();
        let legacy_fingerprint: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='extended-unc'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        // BookRepository normalizes this path to host + share-relative path.
        source.path = "comics/Manga".into();
        source.url = Some("NAS".into());
        source.port = Some(445);
        upsert_source_on(&conn, &source).unwrap();
        let normalized_fingerprint: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='extended-unc'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        assert_eq!(normalized_fingerprint, legacy_fingerprint);
    }

    #[test]
    fn fingerprint_normalization_matrix() {
        // URL query / fragment 与资源身份无关
        let plain = compute_source_fingerprint(
            "webdav",
            Some("https://dav.example.com/dav"),
            "/books",
            None,
        );
        let with_query = compute_source_fingerprint(
            "webdav",
            Some("https://dav.example.com/dav?token=abc"),
            "/books",
            None,
        );
        let with_fragment = compute_source_fingerprint(
            "webdav",
            Some("https://dav.example.com/dav#frag"),
            "/books",
            None,
        );
        assert_eq!(with_query, plain);
        assert_eq!(with_fragment, plain);
        // Windows 盘符大小写
        let d1 = compute_source_fingerprint("local", None, "D:/Comics", None);
        let d2 = compute_source_fingerprint("local", None, "d:/Comics", None);
        assert_eq!(d1, d2);
        // 斜杠/尾斜杠
        let b1 = compute_source_fingerprint("local", None, "D:\\Comics\\", None);
        assert_eq!(b1, d1);
        // 空身份字段：仍非空、稳定（不产生 NULL）
        let empty = compute_source_fingerprint("115", None, "", None);
        assert!(!empty.is_empty());
        assert_eq!(empty, compute_source_fingerprint("115", None, "", None));
    }

    #[test]
    fn upsert_source_writes_non_null_fingerprint() {
        let conn = schema_conn();
        let src = BookSourceRow {
            id: "w1".into(),
            r#type: "webdav".into(),
            name: "NAS".into(),
            path: "/books".into(),
            url: Some("https://dav.example.com/dav".into()),
            username: Some("alice".into()),
            password: Some("pw".into()),
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "webdav".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &src).unwrap();
        let fp: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='w1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let expect = compute_source_fingerprint(
            "webdav",
            Some("https://dav.example.com/dav"),
            "/books",
            None,
        );
        assert_eq!(fp, expect);
        assert!(!fp.is_empty());
        // 编辑后重新 upsert 身份不变
        upsert_source_on(&conn, &src).unwrap();
        let fp2: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='w1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fp, fp2);
    }

    #[test]
    fn sftp_host_key_pin_round_trips_and_null_sync_does_not_clear_local_trust() {
        let conn = schema_conn();
        let mut source = BookSourceRow {
            id: "sftp-pin".into(),
            r#type: "sftp".into(),
            name: "NAS".into(),
            path: "/".into(),
            url: Some("nas.local".into()),
            username: Some("reader".into()),
            password: None,
            port: Some(22),
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: Some("source:sftp-pin".into()),
            host_key_fingerprint: Some("SHA256:first".into()),
            host_key_endpoint: Some("nas.local:22".into()),
            sftp_auth_method: Some("password".into()),
            note: String::new(),
            capability_label: "sftp".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &source).unwrap();
        let pin: String = conn
            .query_row(
                "SELECT host_key_fingerprint FROM book_sources WHERE id='sftp-pin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pin, "SHA256:first");
        let endpoint: String = conn
            .query_row(
                "SELECT host_key_endpoint FROM book_sources WHERE id='sftp-pin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(endpoint, "nas.local:22");

        source.host_key_fingerprint = Some("SHA256:rotated".into());
        source.host_key_endpoint = Some("nas.local:2222".into());
        source.sftp_auth_method = Some("privateKey".into());
        upsert_source_on(&conn, &source).unwrap();
        source.host_key_fingerprint = None;
        source.host_key_endpoint = None;
        upsert_source_on(&conn, &source).unwrap();
        let pin: String = conn
            .query_row(
                "SELECT host_key_fingerprint FROM book_sources WHERE id='sftp-pin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pin, "SHA256:rotated");
        let endpoint: String = conn
            .query_row(
                "SELECT host_key_endpoint FROM book_sources WHERE id='sftp-pin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(endpoint, "nas.local:2222");
        let auth_method: String = conn
            .query_row(
                "SELECT sftp_auth_method FROM book_sources WHERE id='sftp-pin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(auth_method, "privateKey");
    }

    #[test]
    fn backfill_fills_null_fingerprints() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_sources (id, type, name, path, url, updated_at, deleted)
             VALUES ('s1', 'webdav', 'NAS', '/books', 'https://dav.example.com/dav', 1, 0)",
            [],
        )
        .unwrap();
        let null_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_sources WHERE fingerprint IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(null_count, 1);
        // 再次 init_tables（幂等）触发回填
        init_tables(&conn).unwrap();
        let fp: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            fp,
            compute_source_fingerprint(
                "webdav",
                Some("https://dav.example.com/dav"),
                "/books",
                None
            )
        );
    }

    #[test]
    fn source_connection_mutation_invalidates_bound_scan_proof() {
        let conn = schema_conn();
        let mut source = BookSourceRow {
            id: "epoch-source".into(),
            r#type: "webdav".into(),
            name: "NAS".into(),
            path: "/books".into(),
            url: Some("https://dav.example.com/dav".into()),
            username: Some("alice".into()),
            password: Some("old-secret".into()),
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "webdav".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &source).unwrap();
        crate::remote_scan::persistence::bind_scan_epoch(&conn, &source.id, 7, &source.path, 99)
            .unwrap();
        conn.execute(
            "INSERT INTO remote_scan_state(source_id,status,mode,generation) VALUES(?1,'Succeeded','Snapshot',7)",
            [&source.id],
        )
        .unwrap();

        // 凭据轮换（password/cookie/refresh_token 等）必须保留 baseline/epoch。
        source.password = Some("new-secret".into());
        source.cookie = Some("cookie-rotated".into());
        upsert_source_on(&conn, &source).unwrap();
        let epoch_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_scan_epoch WHERE source_id=?1",
                [&source.id],
                |row| row.get(0),
            )
            .unwrap();
        let state: (String, Option<String>) = conn
            .query_row(
                "SELECT status,error_code FROM remote_scan_state WHERE source_id=?1",
                [&source.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(epoch_count, 1, "credential rotation must keep scan epoch");
        assert_eq!(state, ("Succeeded".into(), None));

        // 来源身份/根路径变化才失效证明。
        source.url = Some("https://dav.example.com/other".into());
        upsert_source_on(&conn, &source).unwrap();
        let epoch_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM remote_scan_epoch WHERE source_id=?1",
                [&source.id],
                |row| row.get(0),
            )
            .unwrap();
        let state: (String, Option<String>) = conn
            .query_row(
                "SELECT status,error_code FROM remote_scan_state WHERE source_id=?1",
                [&source.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(epoch_count, 0);
        assert_eq!(state, ("Failed".into(), Some("sourceChanged".into())));
    }

    #[test]
    fn fingerprint_duplicates_detected() {
        let conn = schema_conn();
        let mk = |id: &str, name: &str| BookSourceRow {
            id: id.into(),
            r#type: "webdav".into(),
            name: name.into(),
            path: "/books".into(),
            url: Some("https://dav.example.com/dav".into()),
            username: Some("alice".into()),
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "webdav".into(),
            remote_only: false,
            origin_device_id: None,
        };
        // 同身份（url+path 相同）被重复添加 → 相同 fingerprint
        upsert_source_on(&conn, &mk("a", "A")).unwrap();
        upsert_source_on(&conn, &mk("b", "B")).unwrap();
        let dups = find_fingerprint_duplicates(&conn);
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].1.len(), 2);
        assert!(dups[0].1.contains(&"a".to_string()));
        assert!(dups[0].1.contains(&"b".to_string()));
    }

    #[test]
    fn library_index_round_trip_merge_and_source_delete_cascade() {
        let conn = schema_conn();
        let fp = compute_source_fingerprint("local", None, "D:/Comics", None);
        let row = LibraryIndexRow {
            id: library_index_id(&fp, "/D:/Comics/a.cbz"),
            source_id: "s1".into(),
            parent_id: Some(library_index_id(&fp, "/D:/Comics")),
            name: "a.cbz".into(),
            path: "/D:/Comics/a.cbz".into(),
            entry_type: "file".into(),
            asset_kind: None,
            size: Some(123),
            modified_at: Some(456),
            cover_path: None,
            hash: Some("h1".into()),
            updated_at: 10,
            deleted: false,
        };
        upsert_library_index_on(&conn, &row).unwrap();
        let sync_rows = load_library_index_for_sync_on(&conn, 0);
        assert_eq!(sync_rows.len(), 1);
        assert_eq!(sync_rows[0].name, "a.cbz");
        // LWW：旧时间戳不覆盖
        let old = LibraryIndexRow {
            updated_at: 5,
            ..row.clone()
        };
        assert!(!merge_library_index_sync_on(&conn, &old, false).unwrap());
        let newer = LibraryIndexRow {
            name: "a2.cbz".into(),
            updated_at: 20,
            ..row.clone()
        };
        assert!(merge_library_index_sync_on(&conn, &newer, false).unwrap());
        let after = load_library_index_for_source_on(&conn, "s1");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "a2.cbz");
        assert_eq!(after[0].hash.as_deref(), Some("h1"));
        // 删除书源级联清索引
        delete_source_on(&conn, "s1").unwrap();
        assert!(load_library_index_for_source_on(&conn, "s1").is_empty());
    }

    #[test]
    fn source_snapshot_round_trip() {
        let conn = schema_conn();
        assert!(get_source_snapshot_on(&conn, "s1").is_none());
        set_source_snapshot_on(&conn, "s1", 100, 42, Some("roothash")).unwrap();
        assert_eq!(
            get_source_snapshot_on(&conn, "s1"),
            Some((100, 42, Some("roothash".to_string())))
        );
        set_source_snapshot_on(&conn, "s1", 200, 43, Some("rh2")).unwrap();
        assert_eq!(
            get_source_snapshot_on(&conn, "s1"),
            Some((200, 43, Some("rh2".to_string())))
        );
    }

    #[test]
    fn legacy_library_index_migrates_hash_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE library_index (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL,
                parent_id TEXT,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                entry_type TEXT NOT NULL,
                size INTEGER,
                modified_at INTEGER,
                cover_path TEXT,
                deleted INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        init_tables(&conn).unwrap();
        let cols: Vec<String> = conn
            .prepare("PRAGMA table_info(library_index)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|c| c.ok())
            .collect();
        assert!(cols.contains(&"hash".to_string()));
    }

    #[test]
    fn library_index_id_normalizes_path_forms() {
        let fp = compute_source_fingerprint("local", None, "D:/Comics", None);
        // 分隔符不同、盘符大小写不同 → 同一 book_id（ADR-028 §12.4）
        let a = library_index_id(&fp, r"D:\Comics\a.cbz");
        let b = library_index_id(&fp, "D:/Comics/a.cbz");
        let c = library_index_id(&fp, "d:/Comics/a.cbz");
        assert_eq!(a, b);
        assert_eq!(b, c);
        // 路径中间段大小写保留（POSIX 路径大小写敏感，规范化只处理盘符/分隔符）
        assert_ne!(c, library_index_id(&fp, "d:/comics/a.cbz"));
        // 根路径保留（不被去尾斜杠清空）
        let root = library_index_id(&fp, "/");
        assert_ne!(root, library_index_id(&fp, ""));
        assert_eq!(root, library_index_id(&fp, "///"));
    }

    #[test]
    fn ensure_index_entry_creates_parent_chain_and_is_idempotent() {
        let conn = schema_conn();
        let fp = compute_source_fingerprint("local", None, "D:/Comics", None);
        conn.execute(
            "INSERT INTO book_sources (id, type, name, path, url, fingerprint, updated_at, deleted)
             VALUES ('s1', 'local', 'c', 'D:/Comics', NULL, ?1, 1, 0)",
            params![fp],
        )
        .unwrap();

        ensure_index_entry_on(
            &conn,
            "s1",
            r"D:\Comics\a\b\book.cbz",
            "file",
            "book.cbz",
            None,
            None,
            None,
        )
        .unwrap();

        // 文件 + 父目录 a/b + 父目录 a（根目录本身不入库）
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT path, entry_type, parent_id FROM library_index WHERE source_id='s1' ORDER BY path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(rows.len(), 3);
        let paths: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert!(paths.contains(&"d:/Comics/a"));
        assert!(paths.contains(&"d:/Comics/a/b"));
        assert!(paths.contains(&"d:/Comics/a/b/book.cbz"));
        // parent 链正确：book.cbz 的 parent = book_id(fp, a/b)
        let book = rows.iter().find(|r| r.0.ends_with("book.cbz")).unwrap();
        assert_eq!(book.2, library_index_id(&fp, "d:/Comics/a/b"));
        let dir_b = rows.iter().find(|r| r.0.ends_with("/a/b")).unwrap();
        assert_eq!(dir_b.2, library_index_id(&fp, "d:/Comics/a"));

        // 幂等：重复补写不产生新行
        ensure_index_entry_on(
            &conn,
            "s1",
            r"D:\Comics\a\b\book.cbz",
            "file",
            "book.cbz",
            None,
            None,
            None,
        )
        .unwrap();
        let cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_index WHERE source_id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 3);
    }

    #[test]
    fn ensure_index_entry_opaque_canonical_path_preserves_explicit_parent_and_dir_name() {
        let conn = schema_conn();
        let fp = compute_source_fingerprint("quark", None, "", Some("root-fid"));
        conn.execute(
            "INSERT INTO book_sources (id, type, name, path, url, fingerprint, updated_at, deleted)
             VALUES ('q1', 'quark', '夸克', 'root-fid', NULL, ?1, 1, 0)",
            params![fp],
        )
        .unwrap();
        let root_id = library_index_id(&fp, "root-fid");
        let parent_path = "/root-fid/汉化组";
        let parent_id = library_index_id(&fp, parent_path);

        // 规范扫描已发布的父目录（中文名/asset_kind 不能被浏览行覆盖）
        upsert_library_index_on(
            &conn,
            &LibraryIndexRow {
                id: parent_id.clone(),
                source_id: "q1".into(),
                parent_id: Some(root_id.clone()),
                name: "汉化组".into(),
                path: parent_path.into(),
                entry_type: "dir".into(),
                asset_kind: Some("ContainerDir".into()),
                size: None,
                modified_at: None,
                cover_path: None,
                hash: None,
                updated_at: 1,
                deleted: false,
            },
        )
        .unwrap();

        // 规范逻辑路径 + 显式父目录：落到规范 id，不按原始 provider id 建行
        let file_path = "/root-fid/汉化组/某漫画.zip";
        ensure_index_entry_on(
            &conn,
            "q1",
            file_path,
            "file",
            "某漫画",
            None,
            None,
            Some(parent_path),
        )
        .unwrap();
        let (pid, name, path): (String, String, String) = conn
            .query_row(
                "SELECT parent_id, name, path FROM library_index WHERE id=?1",
                params![library_index_id(&fp, file_path)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(pid, parent_id);
        assert_eq!(name, "某漫画");
        assert_eq!(path, file_path);

        let (dir_name, dir_kind): (String, Option<String>) = conn
            .query_row(
                "SELECT name, asset_kind FROM library_index WHERE id=?1",
                params![parent_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(dir_name, "汉化组");
        assert_eq!(dir_kind.as_deref(), Some("ContainerDir"));

        // 规范路径下未补过的父目录自动补链，且只使用规范路径命名空间
        let other_parent = "/root-fid/另一组";
        let other_file = "/root-fid/另一组/另一本.pdf";
        ensure_index_entry_on(
            &conn,
            "q1",
            other_file,
            "file",
            "另一本",
            None,
            None,
            Some(other_parent),
        )
        .unwrap();
        let (dir_path, dir_parent): (String, String) = conn
            .query_row(
                "SELECT path, parent_id FROM library_index WHERE id=?1",
                params![library_index_id(&fp, other_parent)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(dir_path, other_parent);
        assert_eq!(dir_parent, library_index_id(&fp, "/root-fid"));

        // 原始 provider id（115/夸克浏览快照的旧输入）即使带显式父目录也被拒绝
        ensure_index_entry_on(
            &conn,
            "q1",
            "file-fid",
            "file",
            "某漫画",
            None,
            None,
            Some("dir-fid"),
        )
        .unwrap();
        let shadow_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_index WHERE source_id='q1' AND path IN ('file-fid','dir-fid','dir-fid/file-fid')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(shadow_count, 0);
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_index WHERE source_id='q1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 5, "existing parent + file + other parent/file + canonical /root-fid row");
    }
    #[test]
    fn parent_chain_never_resets_existing_hierarchy_for_canonical_paths() {
        let conn = schema_conn();
        let fp = compute_source_fingerprint("quark", None, "", Some("root-fid"));
        conn.execute(
            "INSERT INTO book_sources (id, type, name, path, url, fingerprint, updated_at, deleted)
             VALUES ('q1', 'quark', '夸克', 'root-fid', NULL, ?1, 1, 0)",
            params![fp],
        )
        .unwrap();
        let root_row_id = library_index_id(&fp, "/root-fid");
        // 规范根行已由扫描/父链发布
        upsert_library_index_on(
            &conn,
            &LibraryIndexRow {
                id: root_row_id.clone(),
                source_id: "q1".into(),
                parent_id: Some(library_index_id(&fp, "root-fid")),
                name: "root-fid".into(),
                path: "/root-fid".into(),
                entry_type: "dir".into(),
                asset_kind: Some("PlainDir".into()),
                size: None,
                modified_at: None,
                cover_path: None,
                hash: None,
                updated_at: 1,
                deleted: false,
            },
        )
        .unwrap();

        let paths = [
            "/root-fid/A",
            "/root-fid/A/B",
            "/root-fid/A/B/C",
            "/root-fid/A/B/C/漫画.zip",
        ];
        for (idx, path) in paths.iter().enumerate() {
            let parent = if idx == 0 { "/root-fid" } else { paths[idx - 1] };
            let is_file = idx == paths.len() - 1;
            ensure_index_entry_on(
                &conn,
                "q1",
                path,
                if is_file { "file" } else { "dir" },
                if is_file { "漫画.zip" } else { path.rsplit('/').next().unwrap() },
                None,
                None,
                Some(parent),
            )
            .unwrap();
        }

        let parent_of = |id: &str| -> String {
            conn.query_row(
                "SELECT parent_id FROM library_index WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(parent_of(&library_index_id(&fp, paths[0])), root_row_id);
        assert_eq!(
            parent_of(&library_index_id(&fp, paths[1])),
            library_index_id(&fp, paths[0])
        );
        assert_eq!(
            parent_of(&library_index_id(&fp, paths[2])),
            library_index_id(&fp, paths[1])
        );
        assert_eq!(
            parent_of(&library_index_id(&fp, paths[3])),
            library_index_id(&fp, paths[2])
        );
        let root_kind: Option<String> = conn
            .query_row(
                "SELECT asset_kind FROM library_index WHERE id=?1",
                params![root_row_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(root_kind.as_deref(), Some("PlainDir"));
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_index WHERE source_id='q1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 5);
    }
    #[test]
    fn replace_library_index_soft_deletes_removed_entries() {
        let conn = schema_conn();
        conn.execute("INSERT INTO book_sources(id,type,name,path) VALUES('s1','local','Local','/')", []).unwrap();
        let fp = compute_source_fingerprint("local", None, "D:/Comics", None);
        let mk = |path: &str, name: &str| LibraryIndexRow {
            id: library_index_id(&fp, path),
            source_id: "s1".into(),
            parent_id: None,
            name: name.into(),
            path: path.into(),
            entry_type: "file".into(),
            asset_kind: None,
            size: None,
            modified_at: None,
            cover_path: None,
            hash: Some("h".into()),
            updated_at: 1,
            deleted: false,
        };
        replace_library_index_for_source_on(
            &conn,
            "s1",
            &[mk("/a.cbz", "a.cbz"), mk("/b.cbz", "b.cbz")],
        )
        .unwrap();
        // 第二次只含 a → b 软删（墓碑保留，供同步传播）
        replace_library_index_for_source_on(&conn, "s1", &[mk("/a.cbz", "a.cbz")]).unwrap();
        assert_eq!(load_library_index_for_source_on(&conn, "s1").len(), 1);
        let deleted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_index WHERE id=?1 AND deleted=1",
                params![library_index_id(&fp, "/b.cbz")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(deleted, 1);
        // 软删条目仍可被同步导出（增量含墓碑）
        let sync_rows = load_library_index_for_sync_on(&conn, 0);
        assert!(sync_rows
            .iter()
            .any(|r| r.id == library_index_id(&fp, "/b.cbz") && r.deleted));
    }

    #[test]
    fn legacy_replace_remote_matrix_is_atomic_and_never_infers_deletion() {
        let conn = schema_conn();
        let row = |source: &str, id: &str| LibraryIndexRow {
            id: id.into(), source_id: source.into(), parent_id: None, name: id.into(),
            path: format!("/{id}"), entry_type: "file".into(), asset_kind: None,
            size: None, modified_at: None, cover_path: None, hash: None,
            updated_at: 1, deleted: false,
        };
        for kind in ["webdav", "smb", "sftp", "ftp", "s3", "baidu", "115", "quark", "139"] {
            conn.execute("INSERT INTO book_sources(id,type,name,path) VALUES(?1,?1,?1,'/')", [kind]).unwrap();
            let a = row(kind, &format!("{kind}-a"));
            let b = row(kind, &format!("{kind}-b"));
            replace_library_index_for_source_on(&conn, kind, &[a.clone(), b.clone()]).unwrap();
            let book_key = book_key_of(kind, kind, &b.path);
            conn.execute("INSERT INTO read_records(key,source_id,source_type,path,title,updated_at) VALUES(?1,?2,?2,?3,'book',1)", params![book_key, kind, b.path]).unwrap();
            replace_library_index_for_source_on(&conn, kind, &[a.clone()]).unwrap();
            replace_library_index_for_source_on(&conn, kind, &[]).unwrap();
            let live: i64 = conn.query_row("SELECT COUNT(*) FROM library_index WHERE source_id=?1 AND deleted=0", [kind], |r| r.get(0)).unwrap();
            assert_eq!(live, 2, "{kind}");
            let retained: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM read_records WHERE key=?1)", [&book_key], |r| r.get(0)).unwrap();
            assert!(retained, "remote cleanup ran for {kind}");
            let mut tombstone = b.clone(); tombstone.deleted = true;
            let c = row(kind, &format!("{kind}-c"));
            assert!(replace_library_index_for_source_on(&conn, kind, &[c.clone(), tombstone]).is_err());
            let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM library_index WHERE id=?1)", [&c.id], |r| r.get(0)).unwrap();
            assert!(!exists);
        }
        conn.execute("INSERT INTO book_sources(id,type,name,path) VALUES('unknown','future','Unknown','/')", []).unwrap();
        conn.execute("INSERT INTO book_sources(id,type,name,path,deleted) VALUES('removed','local','Removed','/',1)", []).unwrap();
        for id in ["unknown", "missing", "removed"] {
            assert!(replace_library_index_for_source_on(&conn, id, &[row(id, "no-write")]).is_err());
        }
        let mut stolen = row("smb", "webdav-a"); stolen.name = "stolen".into();
        assert!(replace_library_index_for_source_on(&conn, "smb", &[stolen]).is_err());
        let owner: String = conn.query_row("SELECT source_id FROM library_index WHERE id='webdav-a'", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, "webdav");
        conn.execute_batch("CREATE TRIGGER fail_legacy_insert BEFORE INSERT ON library_index WHEN NEW.id='fault' BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(replace_library_index_for_source_on(&conn, "smb", &[row("smb", "rolled-back"), row("smb", "fault")]).is_err());
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM library_index WHERE id='rolled-back')", [], |r| r.get(0)).unwrap();
        assert!(!exists);
    }

    #[test]
    fn legacy_remote_index_replacement_does_not_create_unverified_tombstones() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO book_sources(id,type,name,path,fingerprint)\
             VALUES('remote','webdav','Remote','/','remote-fingerprint')",
            [],
        )
        .unwrap();
        let row = LibraryIndexRow {
            id: library_index_id("remote-fingerprint", "/book.cbz"),
            source_id: "remote".into(),
            parent_id: Some(library_index_id("remote-fingerprint", "/")),
            name: "book.cbz".into(),
            path: "/book.cbz".into(),
            entry_type: "file".into(),
            asset_kind: None,
            size: None,
            modified_at: None,
            cover_path: None,
            hash: None,
            updated_at: 1,
            deleted: false,
        };
        replace_library_index_for_source_on(&conn, "remote", std::slice::from_ref(&row)).unwrap();

        replace_library_index_for_source_on(&conn, "remote", &[]).unwrap();

        let deleted: i64 = conn
            .query_row(
                "SELECT deleted FROM library_index WHERE id=?1",
                [row.id],
                |result| result.get(0),
            )
            .unwrap();
        assert_eq!(deleted, 0);
    }

    #[test]
    fn deleted_last_asset_cleans_proposals_metadata_tags_and_ai_tasks() {
        let conn = schema_conn();
        let src = BookSourceRow {
            id: "s1".into(),
            r#type: "local".into(),
            name: "Library".into(),
            path: "D:/Comics".into(),
            url: None,
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "local".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &src).unwrap();
        let fp: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mk = |path: &str, name: &str| LibraryIndexRow {
            id: library_index_id(&fp, path),
            source_id: "s1".into(),
            parent_id: None,
            name: name.into(),
            path: path.into(),
            entry_type: "file".into(),
            asset_kind: None,
            size: None,
            modified_at: None,
            cover_path: None,
            hash: None,
            updated_at: 1,
            deleted: false,
        };
        let logical = book_key_of("local", "s1", "/books/a.zip");
        let zip = mk("/books/a.zip", "a.zip");
        let cbz = mk("/books/a.cbz", "a.cbz");
        replace_library_index_for_source_on(&conn, "s1", &[zip.clone(), cbz.clone()]).unwrap();

        upsert_meta_on(
            &conn,
            &BookMetaRow {
                key: logical.clone(),
                cover_page: 0,
                crop_x: None,
                crop_y: None,
                crop_w: None,
                crop_h: None,
                author: "Artist".into(),
                genre: String::new(),
                series: String::new(),
                title: "A".into(),
                chinese_title: String::new(),
                summary: String::new(),
                comment: String::new(),
                rotations: "{}".into(),
                volume: String::new(),
                chapter: String::new(),
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO read_records (key, source_id, source_type, path, title, updated_at)
             VALUES (?1, 's1', 'local', '/books/a.zip', 'A', 1)",
            params![logical],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tags (id, name, created_at) VALUES ('tag-a', '合集', 1)",
            [],
        )
        .unwrap();
        link_tag_on(&conn, &logical, "tag-a").unwrap();
        for (index_id, path) in [(&zip.id, zip.path.as_str()), (&cbz.id, cbz.path.as_str())] {
            let asset = asset_key_of("local", "s1", index_id);
            conn.execute(
                "INSERT INTO scrape_proposals (asset_key, book_key, source_id, path, filename, state, rule_version, updated_at)
                 VALUES (?1, ?2, 's1', ?3, ?3, 'ready', 'v3', 1)",
                params![asset, logical, path],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_queue (asset_key, book_key, source_id, path, input_revision, rule_version, trigger, status, next_run_at, created_at, updated_at)
                 VALUES (?1, ?2, 's1', ?3, 'r1', 'v3', 'test', 'succeeded', 1, 1, 1)",
                params![asset, logical, path],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_materializations
                 (asset_key, book_key, proposal_revision, rule_version, status, updated_at)
                 VALUES (?1, ?2, ?3, 'v3', 'applied', 1)",
                params![asset, logical, format!("revision-{path}")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO ai_tasks (id, book_key, source_type, source_id, path, title, created_at, updated_at)
             VALUES ('ai-a', ?1, 'local', 's1', '/books/a.zip', 'A', 1, 1)",
            params![logical],
        )
        .unwrap();

        // Removing only one archive alias must preserve logical metadata/tags.
        replace_library_index_for_source_on(&conn, "s1", &[cbz.clone()]).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM book_metas WHERE key=?1",
                params![logical],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM scrape_proposals", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM scrape_materializations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );

        // Removing the last alias clears the logical state and both physical
        // proposal/queue rows, while leaving only the index tombstones.
        replace_library_index_for_source_on(&conn, "s1", &[]).unwrap();
        for table in [
            "book_metas",
            "read_records",
            "book_tags",
            "ai_tasks",
            "scrape_proposals",
            "scrape_queue",
            "scrape_materializations",
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0,
                "{table} not cleaned",
            );
        }
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM tags WHERE id='tag-a'", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn deleting_source_cleans_catalog_and_all_scrape_state() {
        let conn = schema_conn();
        let src = BookSourceRow {
            id: "source-delete".into(),
            r#type: "quark".into(),
            name: "Quark".into(),
            path: "root".into(),
            url: Some("https://example.invalid".into()),
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: Some("root".into()),
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "quark".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &src).unwrap();
        let fp: String = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='source-delete'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let index = LibraryIndexRow {
            id: library_index_id(&fp, "asset-fid"),
            source_id: src.id.clone(),
            parent_id: None,
            name: "漫画.cbz".into(),
            path: "asset-fid".into(),
            entry_type: "file".into(),
            asset_kind: None,
            size: None,
            modified_at: None,
            cover_path: None,
            hash: None,
            updated_at: 1,
            deleted: false,
        };
        replace_library_index_for_source_on(&conn, &src.id, &[index.clone()]).unwrap();
        let logical = book_key_of(&src.r#type, &src.id, "asset-fid");
        let asset = asset_key_of(&src.r#type, &src.id, &index.id);
        upsert_meta_on(
            &conn,
            &BookMetaRow {
                key: logical.clone(),
                cover_page: 0,
                crop_x: None,
                crop_y: None,
                crop_w: None,
                crop_h: None,
                author: "Artist".into(),
                genre: String::new(),
                series: String::new(),
                title: "漫画".into(),
                chinese_title: String::new(),
                summary: String::new(),
                comment: String::new(),
                rotations: "{}".into(),
                volume: String::new(),
                chapter: String::new(),
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO read_records (key, source_id, source_type, path, title, updated_at)
             VALUES (?1, ?2, ?3, 'asset-fid', '漫画', 1)",
            params![logical, src.id, src.r#type],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tags (id, name, created_at) VALUES ('source-tag', '合集', 1)",
            [],
        )
        .unwrap();
        link_tag_on(&conn, &logical, "source-tag").unwrap();
        conn.execute(
            "INSERT INTO scrape_proposals
             (asset_key, book_key, source_id, path, filename, state, rule_version, updated_at)
             VALUES (?1, ?2, ?3, 'asset-fid', '漫画.cbz', 'ready', 'v3', 1)",
            params![asset, logical, src.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_queue
             (asset_key, book_key, source_id, path, input_revision, rule_version, trigger,
              status, next_run_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'asset-fid', 'r1', 'v3', 'test', 'succeeded', 1, 1, 1)",
            params![asset, logical, src.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_materializations
             (asset_key, book_key, proposal_revision, rule_version, status, updated_at)
             VALUES (?1, ?2, 'r1', 'v3', 'applied', 1)",
            params![asset, logical],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_tasks
             (id, book_key, source_type, source_id, path, title, created_at, updated_at)
             VALUES ('source-ai', ?1, ?2, ?3, 'asset-fid', '漫画', 1, 1)",
            params![logical, src.r#type, src.id],
        )
        .unwrap();

        delete_source_on(&conn, &src.id).unwrap();
        for table in [
            "book_sources",
            "library_index",
            "book_metas",
            "read_records",
            "book_tags",
            "tags",
            "scrape_proposals",
            "scrape_queue",
            "scrape_materializations",
            "ai_tasks",
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0,
                "{table} not cleaned",
            );
        }
        assert!(
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_tombstones WHERE entity='sources' AND key=?1)",
                params![src.id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                != 0
        );
    }

    #[test]
    fn gc_library_index_tombstones_only_old_soft_deleted() {
        let conn = schema_conn();
        let fp = compute_source_fingerprint("local", None, "D:/Comics", None);
        let now = now_ms();
        for (i, deleted, updated_at) in [
            (1, 0, now),
            (2, 1, now - 40 * 24 * 3600 * 1000),
            (3, 1, now),
        ] {
            let path = format!("/g{i}.cbz");
            conn.execute(
                "INSERT INTO library_index (id, source_id, name, path, entry_type, deleted, updated_at)
                 VALUES (?1, 's1', ?2, ?3, 'file', ?4, ?5)",
                params![
                    library_index_id(&fp, &path),
                    format!("g{i}.cbz"),
                    path,
                    deleted,
                    updated_at,
                ],
            )
            .unwrap();
        }
        let removed = gc_library_index_tombstones(&conn, now - 30 * 24 * 3600 * 1000);
        assert_eq!(removed, 1); // 只清 40 天前的软删行
        let remain: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_index", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remain, 2);
    }

    #[test]
    fn upsert_preserves_sync_columns_and_keeps_single_row() {
        let conn = schema_conn();
        let src = BookSourceRow {
            id: "s1".into(),
            r#type: "local".into(),
            name: "书库".into(),
            path: "D:/Comics".into(),
            url: None,
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "local".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &src).unwrap();
        conn.execute(
            "UPDATE book_sources SET fingerprint='fp1' WHERE id='s1'",
            [],
        )
        .unwrap();
        upsert_source_on(&conn, &src).unwrap();
        let fp: Option<String> = conn
            .query_row(
                "SELECT fingerprint FROM book_sources WHERE id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // ADR-020：fingerprint 由身份字段派生，重新 upsert 后仍是派生值（非 NULL、稳定）。
        let expect = compute_source_fingerprint("local", None, "D:/Comics", None);
        assert_eq!(fp.as_deref(), Some(expect.as_str()));
        let cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_sources WHERE id='s1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(cnt, 1);

        let meta = BookMetaRow {
            key: "local|s1|b.cbz".into(),
            cover_page: 0,
            crop_x: None,
            crop_y: None,
            crop_w: None,
            crop_h: None,
            author: String::new(),
            genre: String::new(),
            series: String::new(),
            title: "B".into(),
            chinese_title: String::new(),
            summary: String::new(),
            comment: String::new(),
            rotations: "{}".into(),
            volume: String::new(),
            chapter: String::new(),
        };
        upsert_meta_on(&conn, &meta).unwrap();
        conn.execute(
            "UPDATE book_metas SET stable_id='sid1' WHERE key=?1",
            params![meta.key],
        )
        .unwrap();
        upsert_meta_on(&conn, &meta).unwrap();
        let sid: Option<String> = conn
            .query_row(
                "SELECT stable_id FROM book_metas WHERE key=?1",
                params![meta.key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sid.as_deref(), Some("sid1"));
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_metas WHERE key=?1",
                params![meta.key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn sync_state_and_source_alias_crud() {
        let conn = schema_conn();
        set_sync_state_on(&conn, "cursor_x", "42").unwrap();
        assert_eq!(get_sync_state_on(&conn, "cursor_x").as_deref(), Some("42"));
        // source_alias 外键指向 book_sources，先建书源再建别名。
        let src = BookSourceRow {
            id: "s1".into(),
            r#type: "local".into(),
            name: "书库".into(),
            path: "D:/Comics".into(),
            url: None,
            username: None,
            password: None,
            port: None,
            refresh_token: None,
            client_id: None,
            client_secret: None,
            root_id: None,
            cookie: None,
            credential_ref: None,
            host_key_fingerprint: None,
            host_key_endpoint: None,
            sftp_auth_method: None,
            note: String::new(),
            capability_label: "local".into(),
            remote_only: false,
            origin_device_id: None,
        };
        upsert_source_on(&conn, &src).unwrap();
        set_source_alias_on(&conn, "s1", "fp1", "dev1").unwrap();
        let row = get_source_alias_on(&conn, "s1").unwrap();
        assert_eq!(row.fingerprint, "fp1");
        assert_eq!(row.device_id, "dev1");
    }

    #[test]
    fn book_tags_load_filters_deleted() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO tags (id, name, created_at, updated_at) VALUES ('t1', 'tag', 1, 1)",
            [],
        )
        .unwrap();
        link_tag_on(&conn, "k1", "t1").unwrap();
        conn.execute(
            "UPDATE book_tags SET deleted=1 WHERE book_key='k1' AND tag_id='t1'",
            [],
        )
        .unwrap();
        assert!(load_all_book_tags_on(&conn).is_empty());
    }

    #[test]
    fn reset_all_read_counts_zeroes_live_keeps_tombstones() {
        let conn = schema_conn();
        conn.execute(
            "INSERT INTO read_records (key, source_id, source_type, path, title, last_page, read_count, last_read_at, stable_id, updated_at, deleted) VALUES
             ('k1','s1','local','/a','A',3,7,1,0,1,0),
             ('k2','s1','local','/b','B',0,9,1,0,1,1)",
            [],
        )
        .unwrap();
        reset_all_read_counts_on(&conn).unwrap();
        // 存活记录次数归零
        let c1: i64 = conn
            .query_row(
                "SELECT read_count FROM read_records WHERE key='k1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c1, 0);
        // 软删记录不动（保留墓碑语义）
        let c2: i64 = conn
            .query_row(
                "SELECT read_count FROM read_records WHERE key='k2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c2, 9);
        // 行保留
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM read_records", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn cleanup_removes_only_opaque_shadow_rows_when_canonical_scan_exists() {
        let conn = schema_conn();
        conn.execute_batch(
            "INSERT INTO book_sources (id, type, name, path, url, fingerprint, updated_at, deleted) VALUES
             ('q115','115','115','3481445593719506553',NULL,'fp115',1,0),
             ('qquark','quark','漫画','39954038aa',NULL,'fpquark',1,0),
             ('qlegacy','115','旧115','oldroot',NULL,'fpold',1,0),
             ('qlocal','local','本地','D:/Comics',NULL,'fplocal',1,0);
             INSERT INTO library_index (id,source_id,parent_id,name,path,entry_type,asset_kind,scan_generation,deleted,updated_at) VALUES
             ('c1','q115',NULL,'C106.zip','/3481445593719506553/日漫/C106.zip','dir','ContainerDir',1,0,1),
             ('c2','q115',NULL,'C106.zip','/3481445593719506553/日漫/C106.zip/C106.zip','file','ArchiveFile',1,0,1),
             ('s1','q115',NULL,'C106.zip','3502050270244767738','dir',NULL,NULL,0,1),
             ('s2','q115',NULL,'C106.zip','e50m0byhn8o5jzhro','file',NULL,NULL,0,1),
             ('c3','qquark',NULL,'root','/39954038aa','dir','PlainDir',1,0,1),
             ('s3','qquark',NULL,'妖刀.pdf','91f050ab24994f33bc036f739a030b31','file',NULL,NULL,0,1),
             ('s4','qlegacy',NULL,'旧书.zip','1234567890','file',NULL,NULL,0,1),
             ('c4','qlocal',NULL,'a.cbz','D:/Comics/a.cbz','file',NULL,NULL,0,1);
             INSERT INTO read_records (key,source_id,source_type,path,title,last_page,read_count,last_read_at,stable_id,updated_at,deleted)
             VALUES ('rec1','q115','115','e50m0byhn8o5jzhro','C106',0,1,1,NULL,1,0);",
        )
        .unwrap();

        let removed = cleanup_opaque_provider_shadow_index_on(&conn).unwrap();
        assert_eq!(
            removed, 3,
            "only scanned opaque sources lose legacy provider-ID rows"
        );

        let remaining: Vec<String> = conn
            .prepare("SELECT id FROM library_index ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(remaining, vec!["c1", "c2", "c3", "c4", "s4"]);
        let rec: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM read_records WHERE key='rec1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rec, 1, "cleanup must not touch reading records");
    }
}
