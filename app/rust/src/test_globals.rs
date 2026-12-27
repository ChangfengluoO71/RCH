//! lib 单测的数据隔离契约（仅 `#[cfg(test)]` 构建）。
//!
//! 为什么需要这个模块：
//!
//! Rust 集成测试把 lib 当普通依赖链接，走 `cfg(not(test))` ⇒ `cache_root()` 落到
//! `<APPDATA>/RCH`。而 lib 单测虽然走 `cfg(test)` 的 `<TEMP>/RCH-test-*`，但
//! **同一进程内所有 lib 用例共享一个库**，所以任何一条用例写进去的行，都会成为
//! 下一条用例的输入。历史上因此出现过测试数据污染用户库的事故。
//!
//! 本模块提供四层保护：
//!
//! 1. **命名空间**（[`namespace`]）—— 每条用例写入的 id 都带自己的 ns，
//!    清扫时按 ns 模式匹配。
//! 2. **进入时清扫 + 校验**（[`sweep_and_verify`]）—— 每次取测试锁时先清、再
//!    校验所有目标表为零。清不掉就是硬失败（能抓列名写错这类静默错误）。
//! 3. **套件级基线不变量**（[`BASELINE`] / [`enforce_baseline`]）—— 直接观测
//!    "行数有没有回到干净起点"，不经过任何"声明层"。这是唯一能抓住
//!    "id 不含 ns 的残留"的机制。
//! 4. **库身份守卫**（[`assert_test_cache_root`]）—— 问"全局连接实际绑到哪个
//!    文件"（事实），而不是"想用哪个根"（意图）。
//!
//! 设计上有两条硬规则，改动前请先读：
//!
//! · **判据要问「有没有」，不要问「长得像」**。历史上有三个版本分别是
//!   `covered.contains()`（有规则吗）、`LIKE '%t-%'`（长得像吗）、
//!   `NOT LIKE '%t-%'`（长得不像吗），全都不成立。现在用的是 `COUNT(*) > 0`。
//! · **判据要问「事实」，不要问「意图」**。`cache_root()` 是意图，
//!   `conn.path()` 是事实。

use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

// ═══════════════════════════════════════════════════════════════════════════
// 1. 常量
// ═══════════════════════════════════════════════════════════════════════════

/// 全局清扫用的 ns 根。**不含尾部 `-`** —— [`like_param`] 会自己加。
///
/// Prefix   → `t-%`
/// Contains → `%t-%`
pub(crate) const GLOBAL_SWEEP_NS: &str = "t";

/// 取测试 DB 连接的预算。超预算即 fail-closed（不跳过）。
///
/// 依据：worker 的锁内没有网络/文件/睡眠（全是纯 SQL，微秒级）；
/// 若超过 5 s 仍未拿到，只可能是上一条用例泄漏了连接守卫或 worker 卡死。
pub(crate) const SWEEP_LOCK_BUDGET: Duration = Duration::from_secs(5);

/// 取锁重试的轮询间隔。
pub(crate) const SWEEP_LOCK_POLL: Duration = Duration::from_millis(20);

/// worker 退出预算：单次 sleep 上限 30 s + 一个 background 让路 2 s + 3 s 余量。
///
/// 依据（`src/api/remote_scan.rs`）：
/// * `:655` `sleep(min(next_retry_at - now, 30_000))` —— 单次最长 sleep 30 s
/// * `:596` `COVER_BACKGROUND_YIELD_SLEEP_MS = 2_000` —— 每个 background job 后让路 2 s
///
/// 这是**上限**不是固定等待：[`wait_until`] 每 10 ms 轮询一次，worker 一退出就返回。
pub(crate) const WORKER_EXIT_BUDGET: Duration = Duration::from_secs(35);

/// 允许增长的表的白名单。
///
/// 这两张表按设计会在正常用例中增长（设置项被写入、封面 blob 被缓存），
/// 所以不参与「不得增长」判定 —— 但 `app_settings` 另有一道指纹校验
/// （见 [`snapshot_scope`]），不会因为进了白名单就失去保护。
const ACCEPTABLE_GROWTH: &[&str] = &["app_settings", "remote_cover_blob"];

// ═══════════════════════════════════════════════════════════════════════════
// 2. 命名空间
// ═══════════════════════════════════════════════════════════════════════════

/// 为一条用例生成命名空间。
///
/// 形态：`t-<name>-<pid>-<seq>`。以 `t-` 开头是**契约** —— 清扫的 `LIKE 't-%'`
/// 靠它识别，[`scoped_helper_ids_look_namespaced`] 那条静态检查也靠它。
pub(crate) fn namespace(name: &str) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("t-{}-{}-{}", name, std::process::id(), seq)
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. 路径原语（比较、规范化）
// ═══════════════════════════════════════════════════════════════════════════

/// 路径组件类别。
///
/// **为什么必须按类别判定，不能按字符串值判定**：
/// `RootDir` 也产出字符串 `"root"`，若 `ParentDir` 分支按 `last == "root"`
/// 决定要不要弹，就会把名为 `root` 的普通目录也挡住：
///
/// ```text
/// C:\Temp\root\..\b
///   components = [drive:c, root, "root", ParentDir, b]
///   按字符串判定 ⇒ last == "root" ⇒ 不弹 ⇒ 键多一层 ⇒ is_under = false（假 panic）
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyPart {
    /// 盘符 / UNC / verbatim 等前缀段
    Prefix,
    /// 根分隔符
    Root,
    /// 普通目录名
    Normal,
}

/// 把路径归一成可比较的组件键。
///
/// **不得改取 `.1`（只比字符串值）**，否则 `X3` 的修复完全失效：
///
/// ```text
/// RootDir        -> (Root,   "root")
/// Normal("root") -> (Normal, "root")     ← 只比 .1 时两者相等
///
/// actual = C:\Temp\root\x\db ,  root = C:\root
///   只比值时 ⇒ 前缀比较相等 ⇒ is_under = TRUE
///   但 C:\Temp\root\x\db 显然不在 C:\root 之下   ← 假通过，安全断言失效
/// ```
fn compare_key(p: &Path) -> Vec<(KeyPart, String)> {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    // canonicalize 能消解 verbatim 前缀与大小写；失败时退回原路径
    // （`canonical_existing` 对必须存在的根走 fail-closed 版本）。
    let base = std::fs::canonicalize(&abs).unwrap_or(abs);

    let mut out: Vec<(KeyPart, String)> = Vec::new();
    for c in base.components() {
        match c {
            Component::Prefix(pre) => match pre.kind() {
                Prefix::Disk(l) | Prefix::VerbatimDisk(l) => out.push((
                    KeyPart::Prefix,
                    format!("drive:{}", (l as char).to_ascii_lowercase()),
                )),
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    // 不压成单个 "unc"：不同共享会塌缩成同一个键。
                    out.push((KeyPart::Prefix, "unc".to_string()));
                    out.push((
                        KeyPart::Prefix,
                        server.to_string_lossy().to_ascii_lowercase(),
                    ));
                    out.push((
                        KeyPart::Prefix,
                        share.to_string_lossy().to_ascii_lowercase(),
                    ));
                }
                _ => {
                    // 已知残余（Y2）：Verbatim / DeviceNS 等未知前缀塌缩成同一个键。
                    // 本机全部是 Disk ⇒ 当前不可达。若将来出现 DeviceNS 需重新展开。
                    out.push((KeyPart::Prefix, "prefix".to_string()));
                }
            },
            Component::RootDir => out.push((KeyPart::Root, "root".to_string())),
            Component::CurDir => {}
            Component::ParentDir => {
                // 只弹 Normal：前缀与根不可弹，且按**类别**判定，
                // 因此名为 "root" 的普通目录不受影响。
                if matches!(out.last(), Some((KeyPart::Normal, _))) {
                    out.pop();
                }
            }
            Component::Normal(s) => out.push((
                KeyPart::Normal,
                s.to_string_lossy().to_ascii_lowercase(),
            )),
        }
    }
    out
}

/// `child` 是否落在 `ancestor` 之下（含相等）。
///
/// 组件级比较 ⇒ 对分隔符方向、盘符大小写、verbatim 前缀全免疫，
/// 且 `RCH-test-123` 不会误配 `RCH-test-1234\database.db`。
pub(crate) fn is_under(child: &Path, ancestor: &Path) -> bool {
    let (c, a) = (compare_key(child), compare_key(ancestor));
    !a.is_empty() && c.len() >= a.len() && c[..a.len()] == a[..]
}

/// 两个路径是否指向同一位置。
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    compare_key(a) == compare_key(b)
}

/// 规范化一个**必须存在**的路径。
///
/// 降级为"回退未规范化路径"会造成 fail-open：一侧规范化、一侧没有 ⇒ 组件不符
/// ⇒ 后续 `is_under` 判定失效。所以这里 fail-closed。
fn canonical_existing(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|e| {
        panic!("路径 {:?} 无法规范化（它应刚被创建，失败说明根有问题）: {e}", p)
    })
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. 用户数据根禁止清单
// ═══════════════════════════════════════════════════════════════════════════

/// 四条禁止目标。
///
/// 返回两组：
/// * `prefix_ban` —— `is_under` 判定（"落在其下"即禁止）
/// * `exact_ban`  —— `same_path` 判定（"恰好等于"才禁止）
///
/// **D 必须走 `exact_ban`**：本机 `%TEMP%` 位于 `%APPDATA%` 之下，
/// 若把 `originalAppData` 本身放进 `prefix_ban`，**合规的隔离根也会被判死**。
fn forbidden_user_roots(
    marker_original_appdata: Option<&str>,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut prefix: Vec<PathBuf> = Vec::new();
    let mut exact: Vec<PathBuf> = Vec::new();

    if let Some(appdata) = marker_original_appdata {
        let appdata = appdata.trim();
        if !appdata.is_empty() {
            let appdata = PathBuf::from(appdata);
            // A. 默认根 = originalAppData/RCH
            prefix.push(appdata.join("RCH"));
            // D. originalAppData 本身 —— 只禁止"恰好等于"
            exact.push(appdata);
        }
    }

    // B / C：与 marker 解耦，由 USERPROFILE 独立推导（marker 异常时的兜底）
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        prefix.push(profile.join("AppData").join("Roaming").join("RCH"));
        prefix.push(profile.join("AppData").join("Local").join("RCH"));
    }

    (prefix, exact)
}

/// `root` 落在任一禁止目标 ⇒ panic（fail-closed）。
fn assert_not_under_user_rch(root: &Path, marker_original_appdata: Option<&str>) {
    let root_canon = canonical_existing(root);
    let (prefix_ban, exact_ban) = forbidden_user_roots(marker_original_appdata);

    for forbidden in &prefix_ban {
        if is_under(&root_canon, forbidden) {
            panic!(
                "隔离根 {:?} 落在用户数据根 {:?} 之下，拒绝继续",
                root_canon, forbidden
            );
        }
    }
    for forbidden in &exact_ban {
        if same_path(&root_canon, forbidden) {
            panic!(
                "隔离根 {:?} 恰好等于用户数据目录 {:?}，拒绝继续",
                root_canon, forbidden
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. 清扫目标发现
// ═══════════════════════════════════════════════════════════════════════════

/// 列名匹配方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum MatchKind {
    Prefix,
    Contains,
}

fn all_tables(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
    {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
    }
    out
}

fn columns_of(conn: &Connection, table: &str) -> Vec<String> {
    let mut out = Vec::new();
    let sql = format!("PRAGMA table_info({table})");
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
    }
    out
}

/// 需要清扫的 `(表, 列, 匹配方式)` 三元组。
///
/// 两部分：
/// 1. **动态发现** —— 所有含 `source_id` 列的普通表（新增表自动纳入）
/// 2. **显式补充** —— 列名不叫 `source_id` 但会写测试数据的表
///
/// 去重键是**三元组**而不是表名：`read_records` 会同时出现
/// `(source_id, Prefix)` 与 `(key, Contains)`，两条都要保留。
fn cleanup_targets(conn: &Connection) -> Vec<(String, String, MatchKind)> {
    let mut out: Vec<(String, String, MatchKind)> = Vec::new();

    for t in all_tables(conn) {
        if columns_of(conn, &t).iter().any(|c| c == "source_id") {
            out.push((t, "source_id".to_string(), MatchKind::Prefix));
        }
    }

    const EXTRA: &[(&str, &str, MatchKind)] = &[
        ("book_sources", "id", MatchKind::Prefix),
        ("book_metas", "key", MatchKind::Contains),
        ("book_tags", "book_key", MatchKind::Contains),
        ("reader_page_split_overrides", "book_key", MatchKind::Contains),
        ("remote_cover_dependency", "book_key", MatchKind::Contains),
        ("remote_cover_partial_cache", "book_key", MatchKind::Contains),
        ("scrape_materializations", "book_key", MatchKind::Contains),
    ];
    for (t, c, k) in EXTRA {
        out.push((t.to_string(), c.to_string(), *k));
    }

    let mut seen: HashSet<(String, String, MatchKind)> = HashSet::new();
    out.retain(|t| seen.insert(t.clone()));
    out
}

/// 构造 LIKE 参数（转义 `\`、`%`、`_`）。
fn like_param(ns: &str, kind: MatchKind) -> String {
    let esc: String = ns
        .chars()
        .map(|c| match c {
            '\\' | '%' | '_' => format!("\\{c}"),
            c => c.to_string(),
        })
        .collect();
    match kind {
        MatchKind::Prefix => format!("{esc}-%"),
        MatchKind::Contains => format!("%{esc}%"),
    }
}

/// 按 ns 清掉自己写入的行。失败静默 —— 由 [`sweep_and_verify`] 兜底。
fn cleanup_rows(conn: &Connection, ns: &str) {
    for (table, col, kind) in cleanup_targets(conn) {
        let pat = like_param(ns, kind);
        let sql = format!("DELETE FROM {table} WHERE {col} LIKE ?1 ESCAPE '\\'");
        let _ = conn.execute(&sql, [pat]);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. 库身份守卫（问事实，不问意图）
// ═══════════════════════════════════════════════════════════════════════════

/// `Connection::path()` 的三态。
#[derive(Debug, PartialEq, Eq)]
enum DbPathKind<'a> {
    /// `path()` 返回 `None`：① SQLite 返回 null 指针 ② 文件名非合法 UTF-8
    Unknown,
    /// `path()` 返回 `Some("")`：临时库 / 内存库
    Transient,
    /// `path()` 返回实际文件
    File(&'a str),
}

/// 把 `path()` 的结果分成三态。纯函数 ⇒ 可单测，不需要构造运行时场景。
fn classify_db_path(raw: Option<&str>) -> DbPathKind<'_> {
    match raw {
        None => DbPathKind::Unknown,
        Some(s) if s.is_empty() => DbPathKind::Transient,
        Some(s) => DbPathKind::File(s),
    }
}

/// 报告文件路径：`<cache_root>/test-report.txt`。
///
/// 路径安全性由 [`assert_test_cache_root`] 保证（cache_root 必须是 `RCH-test-*`），
/// 因此不可能落到用户目录。
fn report_path() -> PathBuf {
    crate::cache::cache_root().join("test-report.txt")
}

fn append_report_line(line: &str) {
    use std::io::Write;
    let p = report_path();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{line}");
    }
}

/// 只在首次进入时记录原始 `Option`。
///
/// 形参是 `&Option<String>` ⇒ 编译期拒绝传 `String`，防最常见的错
/// （把三态分类之后的 `actual` 传进来，那时 `None`/`Some("")` 已经不可能出现，
/// 于是这条采集永远采不到最需要它的两种形态）。
fn note_first_db_path(raw: &Option<String>, root: &Path) {
    static FIRST_ACTUAL: OnceLock<()> = OnceLock::new();
    if FIRST_ACTUAL.set(()).is_ok() {
        append_report_line(&format!(
            "[first-entry] db_path_raw={raw:?} cache_root={root:?}"
        ));
    }
}

/// 硬守卫：只有确认当前数据根是"测试库"才允许清扫。
///
/// 两问：
/// 1. **意图** —— `cache_root()` 的目录名是不是 `RCH-test-*`
/// 2. **事实** —— 全局连接实际绑到哪个文件（`conn.path()`）
///
/// 第 2 问不可省：`cache_root()` 是"想用哪个根"，而 `db::get()` 的 `OnceLock`
/// 在**首次调用那一刻**就绑定了文件，两者可以不一致。
fn assert_test_cache_root_with(conn: &Connection) {
    let root = crate::cache::cache_root();
    let name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    assert!(
        name.starts_with("RCH-test-"),
        "cache_root={:?} 的目录名不以 `RCH-test-` 开头 ⇒ 拒绝清扫。\n\
         按可能性排序：\n\
         ① 上一条用例改了 custom cache root 却没复位（B 类测试区有 23 处\n\
            set_custom_cache_root，目录名形如 rch_remote_folder_completion_<pid>，\n\
            断言失败后尾部复位语句执行不到）；\n\
         ② 当前进程不在 run-tests-isolated.ps1 下运行；\n\
         ③ 有人手工把测试根改成了别处。",
        root
    );

    // 连接由调用方持有（见 assert_test_cache_root 的注释）。
    let raw: Option<String> = conn.path().map(|s| s.to_string());

    // 采集点必须在三态分类**之前**，且记的是原始 Option：
    // 否则 None / Some("") 永远采不到，而那正是最需要实测的形态。
    note_first_db_path(&raw, &root);

    let actual = match classify_db_path(raw.as_deref()) {
        DbPathKind::Unknown => panic!(
            "无法取得全局 DB 的文件名（path() 返回 None）。\n\
             两种可能：① SQLite 返回 null 指针（连接异常）② 文件名非合法 UTF-8。\n\
             这不是「绑定到内存库」—— 内存库返回的是 Some(\"\")。"
        ),
        DbPathKind::Transient => panic!(
            "全局 DB 绑定到临时/内存库（path() 返回 Some(\"\")）⇒ 测试隔离失效。\n\
             生产路径不会是内存库。"
        ),
        DbPathKind::File(p) => p.to_string(),
    };

    if !is_under(Path::new(&actual), &root) {
        append_report_line(&format!(
            "db_path_mismatch actual={actual:?} cache_root={:?}",
            root
        ));
    }

    assert!(
        is_under(Path::new(&actual), &root),
        "全局 DB 实际绑定 {actual:?}，不在 cache_root={root:?} 之下 ——\n\
         db::get() 在 custom root 被改走期间被首次调用，OnceLock 已永久绑到别处。\n\
         这不是「根设错了」，是「连接开错了」，两者要分开修。"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 7. 取连接（有界重试，超预算 fail-closed）
// ═══════════════════════════════════════════════════════════════════════════

/// 取全局 DB 连接，带预算。
///
/// 超预算**不允许跳过**：跳过意味着"在未清扫的状态下继续跑测试"，
/// 那是双向失效 —— 上一条的残留会污染下一条，而下一条还不知道。
fn acquire_conn_with_retry() -> MutexGuard<'static, Connection> {
    let deadline = Instant::now() + SWEEP_LOCK_BUDGET;
    // 声明但不初始化：只有 WouldBlock 分支会赋值，其余分支直接 return，
    // 所以编译器能证明“用到它时一定已赋值”。
    let mut last_err: Option<&'static str>;
    loop {
        match crate::db::get().try_lock() {
            Ok(g) => return g,
            Err(std::sync::TryLockError::Poisoned(p)) => return p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                last_err = Some("WouldBlock");
            }
        }
        if Instant::now() >= deadline {
            let last = last_err.unwrap_or("未尝试");
            panic!(
                "获取测试 DB 连接超过 {SWEEP_LOCK_BUDGET:?} 仍未成功（{last}）：\
                 疑似上一条用例泄漏了连接守卫或 worker 卡死。\
                 这属于 fail-closed —— 不允许在未清扫的状态下继续跑测试。"
            );
        }
        std::thread::sleep(SWEEP_LOCK_POLL);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 8. 清扫 + 校验
// ═══════════════════════════════════════════════════════════════════════════

/// 先清扫，再校验所有目标表为零。
///
/// 校验在清扫**之后**：这样"清不掉"（列名错、表名错）会立刻暴露，
/// 而不是等下一次泄漏。同时它把 deferred 清理（`ScopedRows` Drop 时 DB 忙）
/// 也一并兜住。
fn sweep_and_verify(conn: &Connection) {
    assert_test_cache_root_with(conn);

    // 1) 清扫
    for (table, col, kind) in cleanup_targets(conn) {
        let pat = like_param(GLOBAL_SWEEP_NS, kind);
        let sql = format!("DELETE FROM {table} WHERE {col} LIKE ?1 ESCAPE '\\'");
        let _ = conn.execute(&sql, [pat]); // 失败留给第 2 步暴露
    }

    // 2) 校验
    let mut dirty: Vec<String> = Vec::new();
    for (table, col, kind) in cleanup_targets(conn) {
        let pat = like_param(GLOBAL_SWEEP_NS, kind);
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE {col} LIKE ?1 ESCAPE '\\'");
        match conn.query_row(&sql, [pat], |r| r.get::<_, i64>(0)) {
            Ok(0) => {}
            Ok(n) => dirty.push(format!("{table}.{col}={n}")),
            Err(e) => dirty.push(format!("{table}.{col}<err:{e}>")), // 列名错会走这里
        }
    }
    if !dirty.is_empty() {
        panic!(
            "测试隔离清扫失败，以下目标表仍有残留或无法查询：{dirty:?}\n\
             ⇒ 检查 cleanup_targets 的列名是否正确（列名写错会让 DELETE 静默失败）"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 9. 套件级基线不变量
// ═══════════════════════════════════════════════════════════════════════════

/// 行数快照。对普通表只数行；对 `app_settings` 另记全集指纹。
struct Baseline {
    counts: BTreeMap<String, i64>,
    /// `(key, value, deleted)` 排序拼接。只比 COUNT 会漏「DELETE A + INSERT B 净增 0」。
    settings_fingerprint: String,
}

/// 与基线的偏离。**双向**：增长和减少都算。
struct Deviation {
    increased: Vec<String>,
    decreased: Vec<String>,
    settings_changed: bool,
}

fn snapshot_scope(conn: &Connection) -> Baseline {
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();

    // 表集合由运行时算出（cleanup_targets 动态部分 + 白名单），不手写。
    let mut tables: Vec<String> = cleanup_targets(conn)
        .into_iter()
        .map(|(t, _, _)| t)
        .collect();
    for t in ACCEPTABLE_GROWTH {
        tables.push((*t).to_string());
    }
    tables.sort();
    tables.dedup();

    for t in tables {
        if let Ok(n) = conn.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| {
            r.get::<_, i64>(0)
        }) {
            counts.insert(t, n);
        }
    }

    Baseline {
        counts,
        settings_fingerprint: settings_fp(conn),
    }
}

fn settings_fp(conn: &Connection) -> String {
    let mut rows: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT key, COALESCE(value,''), COALESCE(deleted,0) FROM app_settings ORDER BY key",
    ) {
        if let Ok(it) = stmt.query_map([], |r| {
            Ok(format!(
                "{}={}|{}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?
            ))
        }) {
            for row in it.flatten() {
                rows.push(row);
            }
        }
    }
    rows.join("\n")
}

fn deviation(now: &Baseline, base: &Baseline) -> Deviation {
    let mut increased = Vec::new();
    let mut decreased = Vec::new();
    for (t, &n) in &now.counts {
        let b = base.counts.get(t).copied().unwrap_or(0);
        if n > b {
            increased.push(format!("{t} {b}→{n}"));
        } else if n < b {
            decreased.push(format!("{t} {b}→{n}"));
        }
    }
    Deviation {
        increased,
        decreased,
        settings_changed: now.settings_fingerprint != base.settings_fingerprint,
    }
}

/// 自愈记录：扫一次就回到基线的残留。
static SELF_HEALED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn record_self_healed(rows: &[String]) {
    if let Ok(mut v) = SELF_HEALED.lock() {
        v.extend_from_slice(rows);
    }
}

fn take_self_healed() -> Vec<String> {
    SELF_HEALED
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default()
}

/// 观测「现在是否偏离基线」，必要时自愈或失败。
fn enforce_baseline(conn: &Connection, base: &Baseline) {
    let now = snapshot_scope(conn);
    let dev = deviation(&now, base);

    // ── 判据 1：减少 ⇒ 立刻 panic（不尝试自愈）──
    //
    // 减少不可能是「清理没跑」，只可能是「有人删了别人的行」。
    // 不允许自愈 —— 自愈会把「谁删的」这条信息永久擦掉。
    //
    // **当前不可达，保留为防御**：`assert_baseline_clean` 要求首次进入时所有
    // 目标表全空 ⇒ `base.counts` 恒为 0 ⇒ `n < 0` 永假。
    //
    // 那 P1 说的「跨 source 删除掩盖泄漏」怎么堵的？靠前两道：
    //   ① 每次 entry 都 `enforce_baseline`，前一条用例的残留在**进入时就**被抓；
    //   ② 被抓后 `sweep_and_verify` 把它清掉 ⇒ reset 到时库已经是干净的，
    //      它也删不到「别人的行」。
    // 所以本条是第三道保险：若哪天基线不再是全 0（例如允许预置种子数据），
    // 它就会变成真正生效的判据。
    if !dev.decreased.is_empty() {
        panic!(
            "有测试删除了不属于自己的行（行数低于基线）：\n  {:?}\n\
             基线={:?}\n\
             ⇒ 最常见原因：调用了跨 source 的清理 API\n\
             （如 remote_cover_reset_to_current_profile 的\n\
             `DELETE ... WHERE profile <> ?1` 不按 source 过滤）。\n\
             这类删除既能掩盖其它用例的泄漏，也是对他人的真实写伤害。",
            dev.decreased, base.counts
        );
    }

    // ── 判据 2：settings 指纹变了 ⇒ panic ──
    if dev.settings_changed {
        panic!(
            "app_settings 内容与基线不一致（不只是行数）：\n\
             ⇒ 有测试改了设置但未完整恢复\n\
             （含 DELETE A + INSERT B 净增 0、deleted=1 代替恢复）。\n\
             用 ScopedSetting::capture(&conn, key) 包住所有设置写入。"
        );
    }

    // ── 判据 3：增长 ⇒ 先扫，扫不掉才 panic ──
    if dev.increased.is_empty() {
        return;
    }

    sweep_and_verify(conn);
    let after = snapshot_scope(conn);
    let still = deviation(&after, base).increased;

    if still.is_empty() {
        // 扫一次就回基线 ⇒ 是「清理没跑」，不是「规则缺失」。
        // 不 panic（避免掩盖用例本来就已经失败的信息），但必须留痕：
        // ScopedRows / ScopedSetting 没生效是缺陷，只是不致命。
        // 由 zz_final_baseline_gate 把它变成硬失败。
        record_self_healed(&dev.increased);
        return;
    }

    panic!(
        "套件基线不变量被破坏，且清扫无法修复 —— 存在「清理规则够不着」的残留：\n  {still:?}\n\
         基线={:?}\n\
         ⇒ 最常见原因：某条用例写入的 id 不含 `t-` 前缀，任何 ns 模式匹配都命中不了。\n\
         请让该用例用 namespace() 派生 id。",
        base.counts
    );
}

/// 取一张表的几行样本（只用于诊断消息）。
fn sample_rows(conn: &Connection, table: &str) -> String {
    let cols = columns_of(conn, table);
    let col = ["source_id", "key", "id", "blob_key"]
        .iter()
        .find(|c| cols.iter().any(|x| x == *c));
    let Some(col) = col else {
        return String::new();
    };
    let mut vals: Vec<String> = Vec::new();
    let sql = format!("SELECT DISTINCT {col} FROM {table} LIMIT 3");
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Option<String>>(0)) {
            for r in rows.flatten() {
                if let Some(v) = r {
                    vals.push(v);
                }
            }
        }
    }
    if vals.is_empty() {
        String::new()
    } else {
        format!(" [{col}: {vals:?}]")
    }
}

/// 取基线之前：需要清扫的表必须**全为空**。
///
/// 依据（已核对）：`init_tables` / `cover_store::migrate` / `persistence::migrate`
/// 三个函数内 `INSERT` 数均为 0 ⇒ 全新测试库必然全空。
///
/// 所以判据不问"长得像不像测试数据"（那会漏「带 `t-` 但没被清掉的残留」），
/// 只问"**有没有东西**"。
fn assert_baseline_clean(conn: &Connection) {
    let mut dirty: Vec<String> = Vec::new();
    let mut tables: Vec<String> = cleanup_targets(conn)
        .into_iter()
        .map(|(t, _, _)| t)
        .collect();
    tables.sort();
    tables.dedup();

    for t in &tables {
        if let Ok(n) = conn.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| {
            r.get::<_, i64>(0)
        }) {
            if n > 0 {
                // 附上样本值：没有它就只能知道“脏了”，没法知道是谁写的。
                dirty.push(format!("{t}={n}{}", sample_rows(conn, t)));
            }
        }
    }

    if dirty.is_empty() {
        return;
    }

    panic!(
        "测试库在取基线前就非空，拒绝把它当基线：\n  {dirty:?}\n\
         依据：三个建表/迁移函数（init_tables / cover_store::migrate /\n\
         persistence::migrate）内 INSERT 数均为 0 ⇒ 全新测试库必然全空。\n\
         所以非空只有三种来源（按可能性排序）：\n\
         ① 有人手工往测试库塞过数据（拷库调试）；\n\
         ② 上一次运行遗留的旧目录被复用；\n\
         ③ 某条 B 类用例在首个 A 类 entry 之前写了库 —— 若确认是这种，\n\
            把该用例移进 A 类（首行加 db_test_lock()），一次性判断。"
    );
}

/// 套件基线：第 1 次进入时（库已确认为空并清扫过）每张表的行数。
static BASELINE: OnceLock<Baseline> = OnceLock::new();

/// 已进入次数（供 gate 自证）。
static ENTRY_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn entry_count() -> u64 {
    ENTRY_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

// ═══════════════════════════════════════════════════════════════════════════
// 10. 测试串行锁
// ═══════════════════════════════════════════════════════════════════════════

/// 每条 A 类用例的第一行调用。返回的守卫覆盖整个用例体。
///
/// 两件事：
/// 1. 串行化所有需要 DB 的 lib 用例（lib 用例共享一个库）
/// 2. 每次进入都做「清扫 + 基线判定」
///
/// **不能嵌套**：本函数内部会短暂持 DB 连接，返回前一定释放。
pub(crate) fn db_test_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let guard = LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    ENTRY_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    // 连接守卫必须在本函数返回前 drop：调用方随后会自己 db::get().lock()，
    // 同线程二次获取会自死锁。
    {
        // B 段隔离根防护：测试根不得落在用户数据目录里。
        //
        // lib 单测没有 marker ⇒ `marker_original_appdata` 传 None ⇒
        // A/D 两条缺省，但 B/C 两条由 `USERPROFILE` 独立推导并生效。
        // 这一步不依赖数据库连接，先做（它自己会 canonicalize 根）。
        assert_not_under_user_rch(&crate::cache::cache_root(), None);

        let conn = acquire_conn_with_retry();
        assert_test_cache_root_with(&conn);

        match BASELINE.get() {
            None => {
                // 首次进入：先确认库是空的（不是"看起来像测试数据"），再清扫取基线。
                assert_baseline_clean(&conn);
                sweep_and_verify(&conn);
                let base = snapshot_scope(&conn);
                let _ = BASELINE.set(base);
            }
            Some(base) => {
                enforce_baseline(&conn, base);
            }
        }
    }

    guard
}

// ═══════════════════════════════════════════════════════════════════════════
// 11. RAII 作用域
// ═══════════════════════════════════════════════════════════════════════════

/// 按用例命名空间清理自己写入的行。
///
/// **完全不持锁**：只记 ns。Drop 时用 `try_lock` 尽力清一次；拿不到锁
/// （worker 还在跑）就跳过 —— 由下一次 [`db_test_lock`] 进入时的全局清扫兜底。
pub(crate) struct ScopedRows {
    ns: String,
}

impl ScopedRows {
    pub(crate) fn new(ns: &str) -> Self {
        Self {
            ns: ns.to_string(),
        }
    }
}

impl Drop for ScopedRows {
    fn drop(&mut self) {
        // Drop 内绝不 panic（unwind 中 panic ⇒ double panic ⇒ abort），也不打印
        // （cargo test 默认捕获 stderr）。失败一律交给下一次 sweep_and_verify。
        match crate::db::get().try_lock() {
            Ok(g) => cleanup_rows(&g, &self.ns),
            Err(std::sync::TryLockError::Poisoned(p)) => cleanup_rows(&p.into_inner(), &self.ns),
            Err(std::sync::TryLockError::WouldBlock) => {
                // 有意静默：worker 可能还在写。下一次 db_test_lock() 会扫描并清零。
            }
        }
    }
}

/// 单行设置改动的 RAII 作用域。
///
/// **不持有 DB 锁**：只借用 `&Connection`。调用方必须先持有一把连接守卫，
/// 且本 guard 必须声明在它**之后**（Rust 保证局部变量按逆声明序 drop
/// ⇒ 本 guard 先于连接守卫 drop ⇒ 不会重入）。
pub(crate) struct ScopedSetting<'a> {
    conn: &'a Connection,
    key: &'static str,
    original: Option<String>,
}

impl<'a> ScopedSetting<'a> {
    pub(crate) fn capture(conn: &'a Connection, key: &'static str) -> Self {
        let original: Option<String> = conn
            .query_row("SELECT value FROM app_settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None);
        Self {
            conn,
            key,
            original,
        }
    }

    pub(crate) fn set(&self, value: Option<&str>) {
        let _ = self
            .conn
            .execute("DELETE FROM app_settings WHERE key=?1", [self.key]);
        if let Some(v) = value {
            let _ = self.conn.execute(
                "INSERT INTO app_settings(key,value,updated_at) VALUES(?1,?2,0)",
                rusqlite::params![self.key, v],
            );
        }
    }
}

impl Drop for ScopedSetting<'_> {
    fn drop(&mut self) {
        // 不 lock()（连接由调用方持有）；断言失败时也执行
        let _ = self
            .conn
            .execute("DELETE FROM app_settings WHERE key=?1", [self.key]);
        if let Some(v) = &self.original {
            let _ = self.conn.execute(
                "INSERT INTO app_settings(key,value,updated_at) VALUES(?1,?2,0)",
                rusqlite::params![self.key, v],
            );
        }
    }
}

/// 静态判据：helper 收到的 id 必须带 ns。
///
/// 观测的是**实际传进来的字符串**，不受源码 grep 的假阴影响。
/// 用 `assert!` 而不是 `debug_assert!` —— `--release` 下后者会失效。
pub(crate) fn assert_namespaced_id(kind: &str, id: &str) {
    // 用 starts_with 而不是 contains：
    // `contains("t-")` 会误放行 "tes-t-source" / "reset-contract" 这类**恰好含** t- 的旧 id
    // —— 又是「长得像」而不是「就是」。ns 的形态是 `t-<name>-<pid>-<seq>`，
    // 一定以 `t-` 开头。
    assert!(
        id.starts_with("t-"),
        "seed/prepare helper 收到非 ns 的 {kind}：{id:?}\n\
         ⇒ 该 id 不以 `t-` 开头（`reset-contract` 这种恰好含 t- 的旧 id 也会被这里拦住），\n\
         任何 ns 模式匹配都命中不了，残留会跨用例泄漏。\n\
         请用 test_globals::namespace(...) 派生。"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 12. 套件末尾 gate
// ═══════════════════════════════════════════════════════════════════════════

/// 套件末尾基线检查。
///
/// 名字用 `zz_` 前缀，且源码位置放本模块最后 —— 两个都做，因为
/// libtest 的排序规则未经验证，单靠一个不保险。
///
/// **自证**：如果它先跑（`entry_count() == 0`），必须红着说"我没起作用"，
/// 而不是静默通过。
#[test]
fn zz_final_baseline_gate() {
    assert!(
        entry_count() > 0,
        "zz_final_baseline_gate 在没有任何 db_test_lock 进入的情况下运行 ⇒ 它没起作用。\n\
         把它的名字改为 zz_ 前缀并放到源码最后，或用 --test-threads=1 保证顺序。"
    );

    let Some(base) = BASELINE.get() else {
        panic!("BASELINE 未初始化 ⇒ 本 gate 无意义");
    };

    let conn = acquire_conn_with_retry();
    assert_test_cache_root_with(&conn);
    sweep_and_verify(&conn);
    let after = snapshot_scope(&conn);
    let dev = deviation(&after, base);

    // 顺序：减少（最严重）→ 设置指纹（归因最准）→ 增长。
    //
    // 为什么必须先看指纹：`app_settings` 在 ACCEPTABLE_GROWTH 里，但它的行数增长
    // **确实**应该失败 —— 只是用指纹报出来的归因更准（能区分
    // “删一个插一个”和“真的多写了一条”）。
    if !dev.decreased.is_empty() {
        panic!(
            "套件结束时行数低于基线（有人删了别人的行）：{:?}",
            dev.decreased
        );
    }
    if dev.settings_changed {
        panic!(
            "套件结束时 app_settings 内容与基线不一致：\n\
             ⇒ 有测试改了设置但未完整恢复（含 DELETE A + INSERT B 净增 0、\n\
             deleted=1 代替恢复）。用 ScopedSetting::capture(&conn, key) 包住写入。"
        );
    }
    if !dev.increased.is_empty() {
        panic!(
            "套件结束时仍有超出基线的残留：{:?}\n\
             注意：无法区分这两种情况 ——\n\
             a) 最后一条用例泄漏且从未被清扫；\n\
             b) 最后一条用例的清理没生效（本应记录为 self-healed，但它是最后一条，\n\
                没有下一次 entry 来记录）。\n\
             两者都需要人看具体是哪条用例。",
            dev.increased
        );
    }

    let healed = take_self_healed();
    if !healed.is_empty() {
        panic!(
            "以下残留是「扫一次就好」的，说明 ScopedRows / ScopedSetting 没生效：\n  {healed:?}\n\
             ⇒ 这不是致命错误，但这些用例的清理契约没有执行。请补上 RAII guard。"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 13. 前提断言
// ═══════════════════════════════════════════════════════════════════════════

/// 前提断言：检查**我们自己的设计所依赖的外部事实**。
///
/// 这里每一条红了，意思是「设计前提变了」，不是「有人违约」。
/// 判据的失败含义是「有人违约，去修那个人」；前提断言的失败含义是
/// 「需要重新设计这一层」。两者失败后的动作完全不同 —— 这就是分成
/// 独立模块的理由（代码布局上可见，不只靠命名）。
#[cfg(test)]
mod assumptions {
    use super::*;

    #[test]
    fn in_memory_connection_reports_empty_path() {
        // `DbPathKind::Transient` 的前提：内存库的 path() 返回 Some("")。
        // 若 rusqlite 改成返回 None，assert_test_cache_root 的三态分支会把
        // 所有内存库用例误判成「连接异常」—— 这条会先红。
        //
        // 这条不是冗余测试，不要删。
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(conn.path(), Some(""));
    }

    #[test]
    fn classify_db_path_three_states() {
        assert_eq!(classify_db_path(None), DbPathKind::Unknown);
        assert_eq!(classify_db_path(Some("")), DbPathKind::Transient);
        assert_eq!(
            classify_db_path(Some("C:\\a\\db")),
            DbPathKind::File("C:\\a\\db")
        );
    }

    #[test]
    fn path_comparison_covers_all_six_cases() {
        // ① 弹 Normal
        assert!(same_path(
            Path::new("C:\\a\\b\\..\\c"),
            Path::new("C:\\a\\c")
        ));
        // ② 不弹 root（`C:\..\b` 仍是 C:\b）
        assert!(same_path(Path::new("C:\\..\\b"), Path::new("C:\\b")));
        // ④ 弹名为 root 的普通目录（X3 的反例：按字符串判定会漏这条）
        assert!(same_path(
            Path::new("C:\\Temp\\root\\..\\b"),
            Path::new("C:\\Temp\\b")
        ));
        // ⑤ 盘符大小写
        assert!(same_path(Path::new("C:\\Temp"), Path::new("c:\\temp")));
        // ⑥ verbatim 前缀（compare_key 存在的原始理由）
        assert!(same_path(Path::new("\\\\?\\C:\\Temp"), Path::new("C:\\Temp")));
        // ③ UNC 的 server/share 不被弹：不同共享不得塌缩成同一个键
        assert!(!same_path(
            Path::new("\\\\server\\shareA\\x"),
            Path::new("\\\\server\\shareB\\x")
        ));
    }

    #[test]
    fn is_under_does_not_confuse_sibling_with_prefix() {
        // 后缀是前缀关系但完全不同 ⇒ 必须 false
        assert!(!is_under(
            Path::new("C:\\Temp\\RCH-test-1234\\database.db"),
            Path::new("C:\\Temp\\RCH-test-123")
        ));
        assert!(is_under(
            Path::new("C:\\Temp\\RCH-test-123\\database.db"),
            Path::new("C:\\Temp\\RCH-test-123")
        ));
    }
}
