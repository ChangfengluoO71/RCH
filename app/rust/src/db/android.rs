//! Android admission runs before any normal DB call. Only this boundary may
//! use private bootstrap connections: never expose a partially upgraded file.
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags, MAIN_DB};
use std::{
    fs,
    path::{Path, PathBuf},
};

const READY: &str = ".database-ready-v1";
const STAGE: &str = ".database-import-v1";
const NAME: &str = "database.db";

#[cfg(target_os = "android")]
pub(crate) fn prepare(root: PathBuf, paths: Vec<String>, headless: bool) -> Result<()> {
    use std::sync::Mutex;
    static BOOT: Mutex<()> = Mutex::new(());
    let _guard = BOOT
        .lock()
        .map_err(|_| anyhow::anyhow!("资料库初始化失败"))?;
    if super::DB.get().is_some() {
        return Ok(());
    }
    let candidates: Vec<_> = paths.into_iter().map(PathBuf::from).collect();
    let conn = admit(&root, &candidates, headless)?;
    super::DB
        .set(Mutex::new(conn))
        .map_err(|_| anyhow::anyhow!("资料库正在使用"))?;
    Ok(())
}

fn checked_database(path: &Path, write: bool) -> Result<Connection> {
    ensure!(fs::metadata(path)?.len() > 0, "资料库为空，已停止打开");
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let conn = Connection::open_with_flags(path, flags)?;
    conn.query_row("SELECT count(*) FROM book_sources", [], |_| Ok(()))?;
    Ok(conn)
}

fn healthy(conn: &Connection) -> Result<()> {
    let result: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(result == "ok", "资料库完整性检查失败");
    Ok(())
}

fn counts(conn: &Connection) -> rusqlite::Result<[i64; 3]> {
    conn.query_row(
        "SELECT (SELECT count(*) FROM book_sources),
                            (SELECT count(*) FROM read_records),
                            (SELECT count(*) FROM book_metas)",
        [],
        |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
    )
}

// Pin a consistent snapshot, including committed WAL pages. Do not rename,
// checkpoint or delete the user's source, even on a successful migration.
#[cfg(not(windows))]
fn sync_file(path: &Path) -> Result<()> {
    fs::File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn sync_file(_path: &Path) -> Result<()> {
    // Windows SQLite handles can reject fsync on a read-only handle; the
    // Android production path remains covered by the durable sync below.
    Ok(())
}

fn snapshot(source: &Path, backup: &Path, stage: &Path) -> Result<()> {
    let conn = checked_database(source, false)?;
    let tx = conn.unchecked_transaction()?;
    healthy(&tx)?;
    let expected = counts(&tx)?;
    tx.backup(MAIN_DB, backup, None).context("创建旧库备份失败")?;
    tx.commit()?;
    let copy = checked_database(backup, true)?;
    copy.pragma_update(None, "journal_mode", "DELETE").context("切换备份日志模式失败")?;
    healthy(&copy)?;
    ensure!(counts(&copy)? == expected, "备份校验失败");
    drop(copy);
    sync_file(backup).context("同步备份失败")?;
    fs::copy(backup, stage).context("复制备份到迁移暂存失败")?;
    let staged = checked_database(stage, false)?;
    ensure!(counts(&staged)? == expected, "导入校验失败");
    Ok(())
}

fn admit(root: &Path, candidates: &[PathBuf], headless: bool) -> Result<Connection> {
    let target = root.join(NAME);
    let ready = root.join(READY);
    let stage_dir = root.join(STAGE);
    let support = root
        .parent()
        .and_then(Path::parent)
        .context("无效的应用数据目录")?;
    let legacy_json = support.join("library.json");

    if ready.try_exists()? {
        // Old cache copies are never authoritative after the commit point.
        let conn =
            checked_database(&target, true).context("持久资料库缺失或无法读取，未恢复旧副本")?;
        healthy(&conn).context("持久资料库完整性检查失败，未恢复旧副本")?;
        super::init_tables(&conn)?;
        return Ok(conn);
    }
    ensure!(!headless, "请先打开应用完成资料库迁移");
    fs::create_dir_all(root)?;
    let mut found = Vec::new();
    for path in candidates.iter().chain([&target]) {
        if path.try_exists()? {
            let real = path.canonicalize()?;
            if !found.contains(&real) {
                found.push(real);
            }
        } else {
            for suffix in ["-wal", "-journal"] {
                ensure!(
                    !path
                        .with_file_name(format!("{NAME}{suffix}"))
                        .try_exists()?,
                    "发现缺少主库的 SQLite 日志，请先恢复资料库"
                );
            }
        }
    }
    // A crash after publication, before READY: the staged DB contains a
    // durable internal receipt. Never choose an unrelated file by mtime.
    if target.try_exists()? {
        let conn = checked_database(&target, true)?;
        let receipt: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='rch_android_admission_v1')",
            [], |r| r.get(0))?;
        ensure!(
            receipt,
            "目标资料库缺少迁移收据，无法确认发布是否完成，已保留全部原件"
        );
        healthy(&conn)?;
        super::init_tables(&conn)?;
        fs::File::create_new(ready)?.sync_all()?;
        return Ok(conn);
    }
    ensure!(
        found.len() <= 1,
        "发现多个旧资料库，已停止迁移并保留全部原件"
    );
    if stage_dir.try_exists()? {
        ensure!(
            found.len() == 1 || !stage_dir.join("legacy.db").try_exists()?,
            "上次迁移中断且原库已缺失，请先恢复备份"
        );
        // Keep the previous attempt intact, including any recovery copy.
        fs::rename(
            &stage_dir,
            root.join(format!("{STAGE}-{}", rand::random::<u64>())),
        )?;
    }
    fs::create_dir(&stage_dir)?;
    let stage = stage_dir.join(NAME);
    if let Some(source) = found.first() {
        snapshot(source, &stage_dir.join("legacy.db"), &stage)
            .context("旧资料库备份或校验失败，已停止迁移")?;
    }
    let conn = Connection::open(&stage)?;
    super::init_tables(&conn)?;
    let migrated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_version WHERE version=?1)",
        [super::CURRENT_SCHEMA_VERSION],
        |r| r.get(0),
    )?;
    if !migrated {
        let json = if legacy_json.try_exists()? {
            let backup = stage_dir.join("legacy.json");
            fs::copy(&legacy_json, &backup)?;
            let value: serde_json::Value = serde_json::from_slice(&fs::read(backup)?)?;
            ensure!(value.is_object(), "旧版 JSON 格式错误");
            value
        } else {
            serde_json::json!({})
        };
        super::import_json(&conn, &json)?;
    }
    conn.execute_batch("CREATE TABLE rch_android_admission_v1 (id INTEGER PRIMARY KEY);")?;
    healthy(&conn)?;
    drop(conn);
    sync_file(&stage).context("同步迁移暂存失败")?;
    ensure!(!target.try_exists()?, "目标资料库已存在");
    fs::rename(&stage, &target)?;
    let conn = checked_database(&target, true)?;
    healthy(&conn)?;
    fs::File::create_new(ready)?.sync_all()?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dirs() -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("rch-migrate-{}", rand::random::<u64>()));
        fs::create_dir_all(base.join("cache/RCH")).unwrap();
        (
            base.join("files/RCH/data"),
            base.join("cache/RCH/database.db"),
        )
    }

    fn legacy(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        super::super::init_tables(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO schema_version VALUES(2,1);
             INSERT INTO book_sources(id,type,name) VALUES('source','local','legacy');
             INSERT INTO read_records(key, source_id,source_type,path,title,last_page)
                VALUES ('a','source','local','/a','a',3);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn wal_snapshot_survives_cache_removal_and_resume() {
        let (root, source) = dirs();
        let conn = legacy(&source);
        conn.execute_batch("PRAGMA journal_mode=WAL; UPDATE read_records SET last_page=42;")
            .unwrap();
        let candidates = std::slice::from_ref(&source);
        assert!(admit(&root, candidates, true).is_err());
        assert!(!root.exists());
        drop(admit(&root, candidates, false).unwrap());
        drop(conn);
        assert!(source.exists());
        fs::remove_file(&source).unwrap();
        for db in [
            checked_database(&root.join(STAGE).join("legacy.db"), false).unwrap(),
            admit(&root, candidates, true).unwrap(),
        ] {
            let page: i64 = db
                .query_row(
                    "SELECT last_page FROM read_records WHERE key='a'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(page, 42);
        }
    }

    #[test]
    fn conflicts_corruption_and_lost_target_fail_closed() {
        let (root, source) = dirs();
        drop(legacy(&source));
        fs::create_dir_all(&root).unwrap();
        let second = root.parent().unwrap().join(NAME);
        drop(legacy(&second));
        let before = fs::read(&source).unwrap();
        assert!(admit(&root, &[source.clone(), second.clone()], false).is_err());
        assert_eq!(before, fs::read(&source).unwrap());
        assert!(!root.join(NAME).exists());
        fs::write(&second, b"not sqlite").unwrap();
        assert!(admit(&root, &[second], false).is_err());
        assert!(!root.join(NAME).exists());
        let candidates = std::slice::from_ref(&source);
        drop(admit(&root, candidates, false).unwrap());
        fs::remove_file(root.join(READY)).unwrap(); // crash between rename and receipt
        drop(admit(&root, candidates, false).unwrap());
        fs::remove_file(root.join(NAME)).unwrap();
        assert!(admit(&root, candidates, false).is_err());
        assert!(!root.join(NAME).exists());
    }

    #[test]
    fn interrupted_snapshot_without_source_preserves_recovery_copy() {
        let (root, source) = dirs();
        drop(legacy(&source));
        let dir = root.join(STAGE);
        fs::create_dir_all(&dir).unwrap();
        let backup = dir.join("legacy.db");
        snapshot(&source, &backup, &dir.join(NAME)).unwrap();
        let before = fs::read(&backup).unwrap();
        fs::remove_file(&source).unwrap();
        for headless in [true, false] {
            assert!(admit(&root, std::slice::from_ref(&source), headless).is_err());
            assert_eq!(fs::read(&backup).unwrap(), before);
            assert!(!root.join(NAME).exists() && !root.join(READY).exists());
        }
    }

    #[test]
    fn unreceipted_target_cannot_shadow_json() {
        let (root, _) = dirs();
        fs::create_dir_all(&root).unwrap();
        let target = root.join(NAME);
        drop(legacy(&target));
        let before = fs::read(&target).unwrap();
        let support = root.parent().unwrap().parent().unwrap();
        let json = support.join("library.json");
        let payload = br#"{"sources":[{"id":"s","type":"local","name":"old"}]}"#;
        fs::write(&json, payload).unwrap();
        assert!(admit(&root, &[], false).is_err());
        assert!(!root.join(READY).exists());
        assert_eq!(fs::read(target).unwrap(), before);
        assert_eq!(fs::read(json).unwrap(), payload);
    }

    #[test]
    fn json_only_upgrade_and_empty_install() {
        let (root, _) = dirs();
        fs::create_dir_all(root.parent().unwrap().parent().unwrap()).unwrap();
        let json = root
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("library.json");
        fs::write(&json, "{").unwrap();
        assert!(admit(&root, &[], false).is_err());
        assert!(!root.join(NAME).exists());
        fs::write(
            &json,
            r#"{"sources":[{"id":"s","type":"local","name":"old"}]}"#,
        )
        .unwrap();
        let conn = admit(&root, &[], false).unwrap();
        assert_eq!(counts(&conn).unwrap()[0], 1);
        let (fresh, _) = dirs();
        assert_eq!(
            counts(&admit(&fresh, &[], false).unwrap()).unwrap(),
            [0, 0, 0]
        );
    }
}

