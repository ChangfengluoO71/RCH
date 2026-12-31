//! Android-only acceptance probe. Run via adb shell -T on disposable AVDs.
//! stdin: random 32-hex directory suffix, role, phase, then user:app-password.
use super::*;
use anyhow::ensure;

#[test]
#[ignore = "requires a fresh CFL/rch-check-* directory and explicit WebDAV authorization"]
fn avd_business_sync() -> Result<()> {
    let mut input = std::io::stdin().lines();
    let mut next = || input.next().transpose()?.context("missing input");
    let id = next()?;
    let role = next()?;
    let phase = next()?;
    let auth = next()?;
    ensure!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    ensure!(matches!(role.as_str(), "phone" | "tablet"));
    let (user, pass) = auth.split_once(':').context("missing authorization")?;
    let dir = format!("CFL/rch-check-{id}");
    let path = format!("/data/local/tmp/rch-{id}-{role}.db");
    if phase == "seed" {
        std::fs::File::create_new(&path)?;
    }
    let mut c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let client = WebDavClient::new("https://dav.jianguoyun.com/dav/", user, pass)?.0;
    if phase == "seed" {
        db::init_tables(&c)?;
        let fp = db::compute_source_fingerprint(
            "webdav",
            Some("https://example.invalid/dav"),
            "/books",
            None,
        );
        c.execute("INSERT INTO book_sources(id,type,name,path,url,fingerprint,updated_at,deleted) VALUES('s1','webdav','sample','/books','https://example.invalid/dav',?1,100,0)",[fp])?;
        c.execute(
            "INSERT INTO tags(id,name,created_at,updated_at,deleted) VALUES(?1,?1,1,100,0)",
            [&role],
        )?;
        c.execute("INSERT INTO read_records(key,source_id,source_type,path,title,last_page,last_read_at,updated_at) VALUES('webdav|s1|/books/'||?1,'s1','webdav','/books/'||?1,?1,7,100,100)",[&role])?;
        c.execute("INSERT INTO book_metas(key,title,rotations,updated_at,deleted) VALUES('webdav|s1|/books/'||?1,?1,'{}',100,0)",[&role])?;
        return Ok(());
    }
    let revision = |db: &Connection| base::get_meta_on(db, base::META_LAST_REVISION);
    if phase == "offline" {
        ensure!(role == "phone");
        let before = revision(&c).context("no baseline")?;
        ensure!(c.execute("DELETE FROM tags WHERE id='phone'", [])? == 1);
        db::upsert_tombstone_on(&c, "tags", "phone")?;
        ensure!(c.execute("UPDATE read_records SET last_page=23,last_read_at=900,updated_at=900 WHERE title='phone'",[])?==1);
        let previous = snapshot::load_base_snapshots(&c)?;
        let err = sync_with_webdav(&mut c, &client, &dir, "android")
            .err()
            .context("unexpected online success")?;
        ensure!(
            err.chain().any(|cause| cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.is_connect() || e.is_timeout())),
            "expected network failure"
        );
        ensure!(snapshot::load_base_snapshots(&c)? == previous);
        ensure!(revision(&c) == Some(before));
        println!("offline failure preserved baseline");
        return Ok(());
    }
    if phase == "edit" {
        ensure!(role == "tablet");
        ensure!(
            c.execute(
                "UPDATE book_metas SET title='edited',updated_at=800 WHERE title='tablet'",
                []
            )? == 1
        );
        return Ok(());
    }
    if matches!(phase.as_str(), "same-edit" | "same-check") {
        return same_book(&c, &role, phase == "same-edit");
    }
    if phase == "sync" {
        let r = sync_with_webdav(&mut c, &client, &dir, "android").map_err(|e| {
            let msg = format!("{e:#}").replace(&id, "");
            let kind = [
                "401",
                "403",
                "409",
                "412",
                "429",
                "503",
                "dns",
                "certificate",
                "timeout",
                "冲突",
                "缺少",
                "基线",
                "绑定",
                "令牌",
                "清单",
                "探针",
                "文件",
                "同步库",
            ]
            .into_iter()
            .find(|k| msg.contains(k))
            .unwrap_or("other");
            anyhow::anyhow!("sync failed: {kind}")
        })?;
        println!("revision={} retries={}", r.revision, r.conflict_retries);
        return Ok(());
    }
    let done = phase == "final";
    ensure!(done || phase == "check");
    let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0));
    ensure!(count("SELECT count(*) FROM tags WHERE id='tablet' AND deleted=0")? == 1);
    ensure!(count("SELECT count(*) FROM tags WHERE id='phone' AND deleted=0")? == i64::from(!done));
    ensure!(count("SELECT count(*) FROM read_records WHERE title='tablet' AND last_page=7")? == 1);
    ensure!(
        count("SELECT last_page FROM read_records WHERE title='phone'")?
            == if done { 23 } else { 7 }
    );
    ensure!(count("SELECT count(*) FROM book_metas WHERE title='phone'")? == 1);
    let title = if done { "edited" } else { "tablet" };
    ensure!(
        c.query_row(
            "SELECT count(*) FROM book_metas WHERE title=?1",
            [title],
            |r| r.get::<_, i64>(0)
        )? == 1
    );
    let baseline = snapshot::load_base_snapshots(&c)?;
    ensure!(baseline["tags"]["phone"].deleted == done);
    println!("verified tags, records, metadata and deletion flag");
    Ok(())
}

fn same_book(c: &Connection, role: &str, edit: bool) -> Result<()> {
    // 第一本测试回读，第二本测试完全相同时间戳。
    for (title, phone, tablet, expected) in [
        ("phone", (80, 200), (13, 300), (13, 300)),
        ("tablet", (51, 400), (37, 400), (51, 400)),
    ] {
        let (page, time) = if role == "phone" { phone } else { tablet };
        if edit {
            ensure!(c.execute("UPDATE read_records SET last_page=?1,last_read_at=?2,updated_at=?2 WHERE title=?3 AND last_page=7",rusqlite::params![page,time,title])?==1);
            continue;
        }
        let row = c.query_row(
            "SELECT last_page,updated_at FROM read_records WHERE title=?1 AND deleted=0 AND last_read_at=updated_at",
            [title],
            |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?)),
        )?;
        ensure!(row == expected, "unexpected progress {title} {row:?}");
        let base = snapshot::load_base_snapshots(c)?;
        let records = &base["records"];
        ensure!(records.len() == 2);
        ensure!(records.values().any(|r| !r.deleted
            && r.data["title"] == title
            && r.data["lastPage"] == expected.0
            && r.data["lastReadAt"] == expected.1
            && r.updated_at == i64::from(expected.1)));
        println!("{title} page={} updated={}", row.0, row.1);
    }
    Ok(())
}
